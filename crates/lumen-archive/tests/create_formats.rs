//! v0.2.0 创建能力集成测试：7Z、ZIP AES-256、7Z AES-256、时间戳、空目录与 0 B。
//!
//! 只依赖纯 Rust 后端读取结果；7-Zip CLI 作为 oracle 的交叉验证放在 E2E（`create_7z*`）。

use std::fs;
use std::path::{Path, PathBuf};

use lumen_archive::{
    create_archive, verify_archive, Archive, CancelToken, CreateOptions, EncryptionOptions,
    NullProgress, ProgressSink, SecretPassword, VerifyOptions,
};
use lumen_core::{ArchiveFormat, CompressionLevel, ErrorCode};

fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, data).expect("write");
}

/// 覆盖中文、空格、emoji、0 B、空目录、深层目录的样本。
fn sample_tree(root: &Path) -> (PathBuf, Vec<(String, Vec<u8>)>) {
    let src = root.join("年度 报告 📦");
    let files: Vec<(String, Vec<u8>)> = vec![
        ("说明.txt".to_string(), "中文内容\n".as_bytes().to_vec()),
        ("empty.txt".to_string(), Vec::new()),
        ("空格 名称.txt".to_string(), b"spaces\n".to_vec()),
        ("emoji-📦.bin".to_string(), vec![7u8; 4096]),
        ("deep/a/b/c/深层.txt".to_string(), b"deep\n".to_vec()),
    ];
    for (name, data) in &files {
        write_file(&src.join(name), data);
    }
    fs::create_dir_all(src.join("空目录")).expect("empty dir");
    (src, files)
}

fn read_all(archive: &mut Archive, name: &str) -> Vec<u8> {
    let mut buffer = Vec::new();
    archive.read_entry(name, &mut buffer).expect("read entry");
    buffer
}

#[test]
fn create_7z_round_trip_covers_names_sizes_and_content() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (src, files) = sample_tree(temp.path());
    let target = temp.path().join("包 7z 📦.7z");
    let options =
        CreateOptions::new(target.clone(), vec![src.clone()]).with_format(ArchiveFormat::SevenZ);
    let outcome = create_archive(&options, &NullProgress, &CancelToken::new()).expect("create 7z");
    assert_eq!(outcome.format, ArchiveFormat::SevenZ);
    assert!(outcome.verified, "创建后自检必须通过");
    assert!(!outcome.encrypted);
    assert_eq!(target.extension().unwrap(), "7z");

    let mut archive = Archive::open(&target).expect("open 7z");
    assert_eq!(archive.format(), ArchiveFormat::SevenZ);
    let root = src.file_name().unwrap().to_string_lossy().into_owned();
    for (name, data) in &files {
        let full = format!("{root}/{name}");
        let entry = archive
            .entry(&full)
            .unwrap_or_else(|| panic!("缺少条目 {full}"));
        assert_eq!(entry.size, data.len() as u64, "{full} 大小");
        assert_eq!(&read_all(&mut archive, &full), data, "{full} 内容");
    }
    assert!(
        archive.entry(&format!("{root}/空目录")).is_some(),
        "空目录必须作为独立条目存在"
    );
    // 时间戳：7Z 写 NTTime（UTC），读回来应接近源文件时间而不是 1980/1970。
    let entry = archive.entry(&format!("{root}/说明.txt")).expect("entry");
    let modified = entry.modified_unix.expect("7z 条目应带时间戳");
    assert!(modified > 1_600_000_000, "时间戳异常：{modified}");
}

#[test]
fn create_7z_respects_compression_levels() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("文本");
    write_file(
        &src.join("big.txt"),
        "Lumen 压缩测试 ".repeat(20_000).as_bytes(),
    );

    let mut sizes = Vec::new();
    for level in [
        CompressionLevel::Fast,
        CompressionLevel::Balanced,
        CompressionLevel::Smallest,
    ] {
        let target = temp.path().join(format!("{}.7z", level.label_zh()));
        let options = CreateOptions::new(target.clone(), vec![src.clone()])
            .with_format(ArchiveFormat::SevenZ)
            .with_level(level);
        create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
        sizes.push((level, fs::metadata(&target).expect("meta").len()));
        // 每一档产物都必须能正常打开（文件头 + 目录表 + CRC 都能读）。
        assert!(!Archive::open(&target).expect("open").entries().is_empty());
    }
    // 三档都必须能创出可读的包；「更小」不应比「更快」还大。
    let fast = sizes[0].1;
    let smallest = sizes[2].1;
    assert!(fast > 0 && smallest > 0);
    assert!(smallest <= fast, "更小的包不应大于更快的包：{sizes:?}");
}

#[test]
fn create_zip_aes_requires_password_and_round_trips() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("机密");
    write_file(&src.join("secret.txt"), b"top secret\n");
    let target = temp.path().join("机密.zip");
    let mut options = CreateOptions::new(target.clone(), vec![src]);
    options.encryption = Some(EncryptionOptions::zip("correct-horse"));

    let outcome = create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
    assert!(outcome.encrypted);
    assert!(outcome.verified);

    // 无密码：条目读取必须要求密码（OPEN-04）。
    let mut plain = Archive::open(&target).expect("header 可读");
    assert!(
        plain.entries().iter().any(|entry| entry.encrypted),
        "ZIP AES 条目应标记为加密"
    );
    let error = plain
        .read_entry("机密/secret.txt", &mut Vec::new())
        .expect_err("无密码读取应失败");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);

    // 正确密码：内容一致。
    let mut opened = Archive::open_with(
        &target,
        lumen_archive::OpenOptions::with_password("correct-horse"),
    )
    .expect("open with password");
    assert_eq!(read_all(&mut opened, "机密/secret.txt"), b"top secret\n");

    // 错误密码：仍是 OPEN-04，而不是「损坏」。
    let mut wrong = Archive::open_with(
        &target,
        lumen_archive::OpenOptions::with_password("wrong-password"),
    )
    .expect("open header");
    let error = wrong
        .read_entry("机密/secret.txt", &mut Vec::new())
        .expect_err("错误密码应失败");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);
}

#[test]
fn create_zip_without_encryption_stays_readable() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("普通");
    write_file(&src.join("a.txt"), b"a");
    let target = temp.path().join("普通.zip");
    let outcome = create_archive(
        &CreateOptions::new(target.clone(), vec![src]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");
    assert!(!outcome.encrypted);
    assert!(outcome.verified);
    let mut archive = Archive::open(&target).expect("open");
    assert!(!archive.entries().iter().any(|entry| entry.encrypted));
    assert_eq!(read_all(&mut archive, "普通/a.txt"), b"a");
}

#[test]
fn create_7z_aes_with_header_encryption_hides_names() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("机密资料");
    write_file(&src.join("secret.txt"), b"top secret\n");
    let target = temp.path().join("机密.7z");
    let mut options =
        CreateOptions::new(target.clone(), vec![src]).with_format(ArchiveFormat::SevenZ);
    options.encryption = Some(EncryptionOptions::sevenz("correct-horse", true));

    let outcome = create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
    assert!(outcome.encrypted);
    assert!(outcome.verified);

    // 不要密码：头部都解不开 → OPEN-04（而不是损坏）。
    let error = Archive::open(&target).expect_err("头部加密应拒绝无密码打开");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);

    let mut opened = Archive::open_with(
        &target,
        lumen_archive::OpenOptions::with_password("correct-horse"),
    )
    .expect("open with password");
    assert_eq!(
        read_all(&mut opened, "机密资料/secret.txt"),
        b"top secret\n"
    );

    let error = Archive::open_with(&target, lumen_archive::OpenOptions::with_password("nope"))
        .expect_err("错误密码应失败");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);
}

#[test]
fn create_7z_aes_without_header_encryption_still_lists_names() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("可列名");
    write_file(&src.join("secret.txt"), b"payload\n");
    let target = temp.path().join("可列名.7z");
    let mut options =
        CreateOptions::new(target.clone(), vec![src]).with_format(ArchiveFormat::SevenZ);
    options.encryption = Some(EncryptionOptions::sevenz("correct-horse", false));

    create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
    let archive = Archive::open(&target).expect("未加密头部应可列名");
    assert!(archive.entry("可列名/secret.txt").is_some());
    assert!(
        archive.entries().iter().any(|entry| entry.encrypted),
        "内容仍应加密"
    );
}

#[test]
fn create_7z_cancel_leaves_no_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("大文件");
    write_file(&src.join("a.bin"), &vec![9u8; 3 * 1024 * 1024]);
    let target = temp.path().join("取消.7z");

    let cancel = CancelToken::new();
    cancel.cancel();
    let error = create_archive(
        &CreateOptions::new(target.clone(), vec![src]).with_format(ArchiveFormat::SevenZ),
        &NullProgress,
        &cancel,
    )
    .expect_err("取消应失败");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!target.exists(), "取消后不得留下成品");
    let residue: Vec<_> = fs::read_dir(temp.path())
        .expect("read_dir")
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".lumen-create-")
        })
        .collect();
    assert!(residue.is_empty(), "取消后不得留下临时文件：{residue:?}");
}

#[test]
fn create_reports_progress_and_can_disable_verify() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("进度");
    write_file(&src.join("a.txt"), &vec![1u8; 256 * 1024]);

    struct Collect(std::sync::Mutex<Vec<u64>>);
    impl ProgressSink for Collect {
        fn report(&self, progress: lumen_core::TaskProgress) {
            self.0.lock().unwrap().push(progress.processed_bytes);
        }
    }
    let sink = Collect(std::sync::Mutex::new(Vec::new()));
    let target = temp.path().join("进度.zip");
    let outcome = create_archive(
        &CreateOptions::new(target.clone(), vec![src]).with_verify(false),
        &sink,
        &CancelToken::new(),
    )
    .expect("create");
    assert!(!outcome.verified, "关闭自检时不应声称已校验");
    assert!(outcome.entries >= 2);
    let reports = sink.0.lock().unwrap();
    assert!(!reports.is_empty(), "创建过程应上报进度");
    assert_eq!(
        reports.last().copied(),
        Some(outcome.bytes_in),
        "最后一条进度应等于总输入字节"
    );
}

#[test]
fn verify_accepts_freshly_created_archives() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (src, files) = sample_tree(temp.path());
    for format in [ArchiveFormat::Zip, ArchiveFormat::SevenZ] {
        let target = temp.path().join(format!("校验.{}", format.extension()));
        create_archive(
            &CreateOptions::new(target.clone(), vec![src.clone()]).with_format(format),
            &NullProgress,
            &CancelToken::new(),
        )
        .expect("create");
        let outcome = verify_archive(
            &target,
            &VerifyOptions::default(),
            &NullProgress,
            &CancelToken::new(),
        )
        .expect("verify");
        assert!(outcome.is_ok(), "{format:?} 校验不应失败");
        // 目录不计入，但文件条目数必须与样本一致。
        assert_eq!(outcome.entries, files.len(), "{format:?} 文件条目数");
        let expected: u64 = files.iter().map(|(_, data)| data.len() as u64).sum();
        assert!(
            outcome.bytes >= expected,
            "{format:?} 校验字节数 {} < 期望 {expected}",
            outcome.bytes
        );
    }
}

#[test]
fn verify_detects_corrupted_zip_entry() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("内容");
    write_file(&src.join("a.txt"), &vec![b'a'; 64 * 1024]);
    write_file(&src.join("b.txt"), b"b");
    let target = temp.path().join("损坏.zip");
    create_archive(
        &CreateOptions::new(target.clone(), vec![src]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    // 直接改坏第一个条目的数据区（保留可读的目录表），模拟「坏 CRC 而非坏头」。
    let mut bytes = fs::read(&target).expect("read zip");
    let position = bytes
        .windows(5)
        .position(|window| window == b"a.txt")
        .expect("条目名");
    // 本地文件头：签名(4) + 版本(2) + 标志(2) + 方法(2) + 时间(2) + 日期(2) + CRC(4)
    // + 压缩大小(4) + 原始大小(4) + 名称长度(2) + 扩展长度(2) + 名称 → 数据紧跟名称。
    let data_at = position + b"a.txt".len();
    for offset in data_at..(data_at + 32).min(bytes.len()) {
        bytes[offset] ^= 0xFF;
    }
    fs::write(&target, &bytes).expect("write corrupt");

    let outcome = verify_archive(
        &target,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    );
    match outcome {
        Ok(outcome) => {
            assert!(!outcome.is_ok(), "坏 CRC 必须被校验发现");
            let first = outcome.first_failure().expect("首个失败条目");
            assert_eq!(first.code, ErrorCode::VerifyCorrupted);
        }
        // 改坏后连目录都解析不了时，也必须是 VF-01（而不是 APP-01）。
        Err(error) => assert_eq!(error.code(), ErrorCode::VerifyCorrupted),
    }
}

#[test]
fn verify_requires_password_for_encrypted_archives() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("加密");
    write_file(&src.join("a.txt"), b"a");
    let target = temp.path().join("加密.7z");
    let mut options =
        CreateOptions::new(target.clone(), vec![src]).with_format(ArchiveFormat::SevenZ);
    options.encryption = Some(EncryptionOptions::sevenz("correct-horse", true));
    create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");

    let error = verify_archive(
        &target,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("无密码校验应返回 OPEN-04");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);

    let outcome = verify_archive(
        &target,
        &VerifyOptions::new(Some(SecretPassword::new("correct-horse"))),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("verify with password");
    assert!(outcome.is_ok());
    assert_eq!(outcome.entries, 1);

    let error = verify_archive(
        &target,
        &VerifyOptions::new(Some(SecretPassword::new("wrong-password"))),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("错误密码应返回 OPEN-04");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);
}

#[test]
fn verify_cancel_returns_task_cancelled_without_writing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("内容");
    write_file(&src.join("a.bin"), &vec![3u8; 128 * 1024]);
    let target = temp.path().join("内容.zip");
    create_archive(
        &CreateOptions::new(target.clone(), vec![src]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");
    let before = fs::metadata(&target).expect("meta").len();

    let cancel = CancelToken::new();
    cancel.cancel();
    let error = verify_archive(&target, &VerifyOptions::default(), &NullProgress, &cancel)
        .expect_err("取消应失败");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert_eq!(
        fs::metadata(&target).expect("meta").len(),
        before,
        "校验不得修改源文件"
    );
}

#[test]
fn short_password_is_rejected_before_writing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("内容");
    write_file(&src.join("a.txt"), b"a");
    let target = temp.path().join("x.zip");
    let mut options = CreateOptions::new(target.clone(), vec![src]);
    options.encryption = Some(EncryptionOptions::zip("1234567"));
    let error =
        create_archive(&options, &NullProgress, &CancelToken::new()).expect_err("短密码应失败");
    assert_eq!(error.code(), ErrorCode::CreateInvalidPassword);
    assert!(!target.exists());
}

/// P1 回归：1500 个小文件同处一个固实块时不得耗尽 fd（macOS GUI 上限 256）。
#[test]
fn create_7z_with_1500_small_files_and_verify() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("多文件");
    fs::create_dir_all(&src).expect("mkdir");
    for index in 0..1500 {
        fs::write(src.join(format!("f{index:04}.txt")), format!("内容{index}")).expect("write");
    }
    let target = temp.path().join("多文件.7z");
    let options = CreateOptions::new(target.clone(), vec![src]).with_format(ArchiveFormat::SevenZ);
    let outcome = create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
    assert!(outcome.verified, "默认自检应通过");
    assert_eq!(outcome.entries, 1501, "1500 个文件 + 1 个根目录");

    let verified = verify_archive(
        &target,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("verify");
    assert!(verified.is_ok());
    assert_eq!(verified.entries, 1500);

    let mut archive = Archive::open(&target).expect("open");
    assert_eq!(
        read_all(&mut archive, "多文件/f1024.txt"),
        "内容1024".as_bytes()
    );
}

/// P2 回归：目标文件就是唯一来源时，绝不能产出空包覆盖原文件。
#[test]
fn destination_that_is_its_only_source_is_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let target = temp.path().join("唯一来源.zip");
    write_file(&target, "原始内容不能丢".as_bytes());
    let options = CreateOptions::new(target.clone(), vec![target.clone()])
        .with_overwrite(lumen_core::OverwritePolicy::Replace);
    let error =
        create_archive(&options, &NullProgress, &CancelToken::new()).expect_err("应拒绝自覆盖");
    assert_eq!(error.code(), ErrorCode::CreateInvalidName);
    assert_eq!(
        fs::read(&target).expect("原文件必须还在"),
        "原始内容不能丢".as_bytes()
    );
}

/// 7Z 也走单遍校验：损坏必须落成 `VF-01` 而不是「打不开」或静默通过。
#[test]
fn verify_sevenz_flags_corruption() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("数据");
    write_file(&src.join("big.bin"), &vec![9u8; 256 * 1024]);
    write_file(&src.join("small.txt"), b"small");
    let target = temp.path().join("数据.7z");
    create_archive(
        &CreateOptions::new(target.clone(), vec![src])
            .with_format(ArchiveFormat::SevenZ)
            .with_verify(false),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut bytes = fs::read(&target).expect("read");
    let middle = bytes.len() / 2;
    for offset in middle..(middle + 32).min(bytes.len()) {
        bytes[offset] ^= 0xFF;
    }
    fs::write(&target, &bytes).expect("write corrupt");

    let result = verify_archive(
        &target,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    );
    match result {
        Ok(outcome) => assert!(
            !outcome.is_ok(),
            "损坏的 7Z 不应校验通过：{:?}",
            outcome.failures
        ),
        Err(error) => assert_eq!(error.code(), ErrorCode::VerifyCorrupted),
    }
}
