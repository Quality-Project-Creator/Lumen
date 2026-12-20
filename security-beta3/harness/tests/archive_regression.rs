//! Lumen v0.1-beta 安全审计验证用例。
//!
//! 目的：用真实构造的恶意归档验证 `lumen-core::safety` 与
//! `lumen-archive::{extract, archive}` 的边界；不修改被测仓库。

use std::fs;
use std::io::{self, Cursor, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

use lumen_archive::{
    extract_archive, Archive, CancelToken, CreateZipOptions, ExtractOptions, NullProgress,
};
use lumen_core::{ErrorCode, LumenError, OverwritePolicy};

// ---------------------------------------------------------------------------
// 构造工具
// ---------------------------------------------------------------------------

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        writer.start_file(*name, options).expect("start_file");
        writer.write_all(data).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

fn write_zip_deflated(path: &Path, name: &str, data: &[u8]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file(name, options).expect("start_file");
    writer.write_all(data).expect("write entry");
    writer.finish().expect("finish zip");
}

fn write_zip_symlink(path: &Path, link: &str, target: &str) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    writer
        .add_symlink(link, target, zip::write::SimpleFileOptions::default())
        .expect("add_symlink");
    writer.finish().expect("finish zip");
}

fn tar_bytes(f: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    f(&mut builder);
    builder.into_inner().expect("tar into_inner")
}

fn tar_add_file(builder: &mut tar::Builder<Vec<u8>>, name: &str, data: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(0);
    builder
        .append_data(&mut header, name, Cursor::new(data))
        .expect("append file");
}

fn tar_add_symlink(builder: &mut tar::Builder<Vec<u8>>, name: &str, target: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    header.set_mtime(0);
    header.set_link_name(target).expect("link name");
    builder
        .append_data(&mut header, name, io::empty())
        .expect("append symlink");
}

fn tar_add_hardlink(builder: &mut tar::Builder<Vec<u8>>, name: &str, target: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Link);
    header.set_size(0);
    header.set_mode(0o644);
    header.set_mtime(0);
    header.set_link_name(target).expect("link name");
    builder
        .append_data(&mut header, name, io::empty())
        .expect("append hardlink");
}

fn tar_add_absolute_file(builder: &mut tar::Builder<Vec<u8>>, absolute: &str, data: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(0);
    // 绕过 Builder 的绝对路径校验，直接写 name 字段。
    {
        let bytes = header.as_mut_bytes();
        bytes[..absolute.len()].copy_from_slice(absolute.as_bytes());
    }
    header.set_cksum();
    builder.append(&header, data).expect("append absolute");
}

fn write_7z(path: &Path, entries: &[(&str, &[u8])]) {
    let mut writer = sevenz_rust2::ArchiveWriter::create(path).expect("7z create");
    for (name, data) in entries {
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file(name),
                Some(Cursor::new(data.to_vec())),
            )
            .expect("7z push");
    }
    writer.finish().expect("7z finish");
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("gz write");
    encoder.finish().expect("gz finish")
}

fn xz(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut input = Cursor::new(data);
    lzma_rs::xz_compress(&mut input, &mut out).expect("xz compress");
    out
}

fn extract(path: &Path, out: &Path, policy: OverwritePolicy) -> lumen_archive::ExtractOutcome {
    let mut archive = Archive::open(path).expect("open archive");
    extract_archive(
        &mut archive,
        &ExtractOptions::new(out).overwrite(policy),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract")
}

fn codes(outcome: &lumen_archive::ExtractOutcome) -> Vec<ErrorCode> {
    outcome.failed.iter().map(|f| f.error.code()).collect()
}

// ---------------------------------------------------------------------------
// 1. 路径穿越（ZIP）
// ---------------------------------------------------------------------------

#[test]
fn t01_zip_slip_variants_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("slip.zip");
    let abs = temp.path().join("abs_escape.txt");
    let abs_str = abs.to_string_lossy().into_owned();
    let entries: Vec<(&str, &[u8])> = vec![
        ("../outside1.txt", b"p1"),
        ("..\\outside2.txt", b"p2"),
        ("a/../../outside3.txt", b"p3"),
        (&abs_str, b"p4"),
        ("C:\\Windows\\outside5.txt", b"p5"),
        ("\\\\server\\share\\outside6.txt", b"p6"),
        ("./../outside7.txt", b"p7"),
        ("a/b/../../../outside8.txt", b"p8"),
    ];
    write_zip(&zip_path, &entries);

    let out = temp.path().join("out");
    let outcome = extract(&zip_path, &out, OverwritePolicy::Replace);

    // 所有条目都应被 EX-03 拦截。
    assert!(
        outcome.failed.len() >= 8,
        "expected >=8 blocked entries, got {:?}",
        outcome.failed
    );
    assert!(codes(&outcome).iter().all(|c| *c == ErrorCode::ExtractPathUnsafe));
    assert_eq!(outcome.written, 0);

    for escaped in [
        temp.path().join("outside1.txt"),
        temp.path().join("outside2.txt"),
        temp.path().join("outside3.txt"),
        temp.path().join("outside7.txt"),
        temp.path().join("outside8.txt"),
        abs.clone(),
    ] {
        assert!(!escaped.exists(), "escaped path must not exist: {escaped:?}");
    }
    // 目标目录内也不应出现这些名字。
    assert!(!out.join("outside1.txt").exists());
}

// ---------------------------------------------------------------------------
// 2. 符号链接（ZIP）
// ---------------------------------------------------------------------------

#[test]
fn t02_zip_symlink_entry_is_not_materialized() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("link.zip");
    write_zip_symlink(&zip_path, "link", "/etc/passwd");

    let mut archive = Archive::open(&zip_path).expect("open");
    let entry = archive.entry("link").expect("entry");
    assert_eq!(entry.kind, lumen_core::EntryKind::Symlink);

    let out = temp.path().join("out");
    let outcome = extract(&zip_path, &out, OverwritePolicy::Replace);
    assert_eq!(codes(&outcome), vec![ErrorCode::ExtractPathUnsafe]);
    assert!(fs::symlink_metadata(out.join("link")).is_err(), "不应创建链接");
}

#[test]
fn t03_symlink_parent_followed_by_file_does_not_escape() {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).expect("outside");

    let zip_path = temp.path().join("linkdir.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        // 先声明一个指向外部的目录符号链接，再在它下面写文件。
        writer
            .add_symlink(
                "sub",
                outside.to_string_lossy().as_ref(),
                zip::write::SimpleFileOptions::default(),
            )
            .expect("symlink");
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("sub/pwn.txt", options).expect("file");
        writer.write_all(b"pwn").expect("write");
        writer.finish().expect("finish");
    }

    let out = temp.path().join("out");
    let outcome = extract(&zip_path, &out, OverwritePolicy::Replace);
    // 链接条目被拦截；普通文件仍应安全落在目标根内。
    assert!(codes(&outcome).contains(&ErrorCode::ExtractPathUnsafe));
    assert!(!outside.join("pwn.txt").exists(), "绝不应写到符号链接目标");
    assert_eq!(fs::read(out.join("sub/pwn.txt")).expect("inside file"), b"pwn");
}

// ---------------------------------------------------------------------------
// 3. TAR 符号链接 / 硬链接 / 绝对路径
// ---------------------------------------------------------------------------

#[test]
fn t04_tar_symlink_and_hardlink_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let tar_path = temp.path().join("links.tar");
    let bytes = tar_bytes(|b| {
        tar_add_file(b, "target.txt", b"real");
        tar_add_symlink(b, "sym", "/etc/passwd");
        tar_add_symlink(b, "dir", "/tmp");
        tar_add_hardlink(b, "hard", "target.txt");
    });
    fs::write(&tar_path, bytes).expect("write tar");

    let out = temp.path().join("out");
    let outcome = extract(&tar_path, &out, OverwritePolicy::Replace);
    assert_eq!(
        codes(&outcome).iter().filter(|c| **c == ErrorCode::ExtractPathUnsafe).count(),
        3,
        "symlink/dir/hardlink 都应被拦截: {:?}",
        outcome.failed
    );
    assert!(fs::symlink_metadata(out.join("sym")).is_err());
    assert!(fs::symlink_metadata(out.join("dir")).is_err());
    assert!(fs::symlink_metadata(out.join("hard")).is_err());
    assert_eq!(fs::read(out.join("target.txt")).expect("target"), b"real");
}

#[test]
fn t05_tar_absolute_path_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let victim = temp.path().join("tar_abs_escape.txt");
    let tar_path = temp.path().join("abs.tar");
    let bytes = tar_bytes(|b| {
        tar_add_absolute_file(b, victim.to_string_lossy().as_ref(), b"pwn");
    });
    fs::write(&tar_path, bytes).expect("write tar");

    let out = temp.path().join("out");
    let outcome = extract(&tar_path, &out, OverwritePolicy::Replace);
    assert_eq!(codes(&outcome), vec![ErrorCode::ExtractPathUnsafe]);
    assert!(!victim.exists(), "绝对路径不得写出目标根");
}

// ---------------------------------------------------------------------------
// 4. 覆盖策略与预置链接
// ---------------------------------------------------------------------------

#[test]
fn t06_preexisting_target_symlink_is_not_followed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, b"ORIGINAL").expect("outside");

    let out = temp.path().join("out");
    fs::create_dir_all(&out).expect("out");
    let link = out.join("file.txt");
    std::os::unix::fs::symlink(&outside, &link).expect("symlink");

    let zip_path = temp.path().join("file.zip");
    write_zip(&zip_path, &[("file.txt", b"PWNED")]);

    let outcome = extract(&zip_path, &out, OverwritePolicy::Replace);
    assert!(!outcome.has_failures());
    // 替换的是目录项本身，符号链接目标不应被写入。
    assert_eq!(fs::read(&outside).expect("outside"), b"ORIGINAL");
    assert_eq!(fs::read(&link).expect("file"), b"PWNED");
    assert!(fs::symlink_metadata(&link).expect("meta").is_file());
}

#[test]
fn t07_preexisting_parent_symlink_cannot_escape() {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside = temp.path().join("outside_dir");
    fs::create_dir_all(&outside).expect("outside");

    let out = temp.path().join("out");
    fs::create_dir_all(&out).expect("out");
    std::os::unix::fs::symlink(&outside, out.join("sub")).expect("symlink");

    let zip_path = temp.path().join("sub.zip");
    write_zip(&zip_path, &[("sub/pwn.txt", b"pwn")]);

    let mut archive = Archive::open(&zip_path).expect("open");
    let result = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out).overwrite(OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    );
    // 提交阶段基于 canonicalize 复核，应整体拒绝；关键是不写出目标根。
    assert!(result.is_err(), "预置父级符号链接应被拒绝");
    assert_eq!(result.unwrap_err().code(), ErrorCode::ExtractPathUnsafe);
    assert!(!outside.join("pwn.txt").exists(), "绝不应写到目标根之外");
}

// ---------------------------------------------------------------------------
// 5. 压缩炸弹 / 资源耗尽
// ---------------------------------------------------------------------------

#[test]
fn t08_zip_bomb_is_rejected_by_total_and_ratio_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("bomb.zip");
    // 300 MiB 零字节，deflate 后约数百 KB；超出「压缩包 × 200，下限 1 MiB」的预算。
    let total = 300usize * 1024 * 1024;
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("zeros.bin", options).expect("start");
        let chunk = vec![0u8; 1 << 20];
        for _ in 0..300 {
            writer.write_all(&chunk).expect("write");
        }
        writer.finish().expect("finish");
    }
    let compressed = fs::metadata(&zip_path).expect("meta").len();

    let mut archive = Archive::open(&zip_path).expect("open");
    let entry = archive.entry("zeros.bin").expect("entry");
    assert_eq!(entry.size, total as u64);

    let out = temp.path().join("out");
    let options = ExtractOptions::new(&out);
    let budget = options.total_limit(compressed);
    let start = Instant::now();
    let error = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect_err("超出预算的炸弹必须被拒绝");
    let elapsed = start.elapsed();

    assert_eq!(error.code(), ErrorCode::ExtractSizeLimit);
    assert!(budget < total as u64, "预算应小于炸弹声明体积");
    assert!(!out.join("zeros.bin").exists(), "拒绝后不应写出任何文件");
    eprintln!(
        "[EVIDENCE] zip bomb rejected: compressed={compressed} B, declared={} B, ratio={:.1}:1, budget={} B, elapsed={:?}, code={:?}",
        total,
        total as f64 / compressed as f64,
        budget,
        elapsed,
        error.code()
    );
}

#[test]
fn t09_tar_xz_materialization_is_bounded_and_uses_system_temp() {
    let temp = tempfile::tempdir().expect("tempdir");
    let temp_dir = std::env::temp_dir();

    // 1) 审计样本形态：9,968 B → 67 MB（xz CLI 生成的固定样本）。
    //    物化上限是 16 MiB 底噪，必须在打开阶段拒绝。
    let bomb = fs::read(format!(
        "{}/pocs/tar-xz-bomb.tar.xz",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("读取 tar.xz 炸弹样本");
    let xz_path = temp.path().join("bomb.tar.xz");
    fs::write(&xz_path, &bomb).expect("xz");
    eprintln!(
        "[EVIDENCE] tar.xz bomb: compressed={} B, uncompressed=67 MiB, ratio={:.1}:1",
        bomb.len(),
        67.0 * 1024.0 * 1024.0 / bomb.len() as f64
    );

    let start = Instant::now();
    let error = Archive::open(&xz_path).expect_err("超出 16 MiB 底噪的 .tar.xz 必须拒绝打开");
    let elapsed = start.elapsed();
    assert_eq!(error.code(), ErrorCode::OpenTooComplex);
    eprintln!("[EVIDENCE] tar.xz bomb rejected: elapsed={elapsed:?} code={:?}", error.code());

    // 2) 临时文件不再落在压缩包旁边（只读目录也能打开），且失败后不留残留。
    let beside: Vec<_> = fs::read_dir(temp.path())
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("lumen-tarxz") || name.starts_with(".lumen-"))
        .collect();
    assert!(beside.is_empty(), "压缩包目录不应出现物化临时文件: {beside:?}");

    // 3) 合法的小 .tar.xz 能正常打开；物化文件位于系统临时目录，关闭后清理。
    let ok_tar = tar_bytes(|b| tar_add_file(b, "ok.txt", b"hello"));
    let ok_path = temp.path().join("ok.tar.xz");
    fs::write(&ok_path, xz(&ok_tar)).expect("xz ok");
    let archive = Archive::open(&ok_path).expect("open valid tar.xz");
    let materialized: Vec<_> = fs::read_dir(&temp_dir)
        .expect("read system temp")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lumen-tarxz-"))
        .collect();
    eprintln!("[EVIDENCE] materialized temp files in system temp: {materialized:?}");
    assert!(
        !materialized.is_empty(),
        "合法 .tar.xz 的物化文件应放在系统临时目录"
    );
    drop(archive);
    let leftover: Vec<_> = fs::read_dir(&temp_dir)
        .expect("read system temp")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lumen-tarxz-"))
        .collect();
    assert!(leftover.is_empty(), "关闭后应清理系统临时目录里的物化文件");
}

#[test]
fn t10_deep_path_is_rejected_in_constant_time() {
    let temp = tempfile::tempdir().expect("tempdir");
    // 64 层上限：63 个目录 + 1 个文件 = 64 层，照常打开。
    let allowed = format!("{}f.txt", "a/".repeat(63));
    let allowed_path = temp.path().join("deep-64.zip");
    write_zip(&allowed_path, &[(&allowed, b"x")]);
    let start = Instant::now();
    let archive = Archive::open(&allowed_path).expect("64 层应允许打开");
    let allowed_elapsed = start.elapsed();
    assert_eq!(archive.entries().len(), 64);
    drop(archive);

    for depth in [2048usize, 4096, 8192] {
        let name = format!("{}f.txt", "a/".repeat(depth));
        assert!(name.len() < 65535, "zip 条目名超长");
        let zip_path = temp.path().join(format!("deep-{depth}.zip"));
        write_zip(&zip_path, &[(&name, b"x")]);
        let start = Instant::now();
        let error = Archive::open(&zip_path).expect_err("超过 64 层必须拒绝");
        let elapsed = start.elapsed();
        eprintln!(
            "[EVIDENCE] depth={depth} name_len={} rejected={:?} elapsed={elapsed:?}",
            name.len(),
            error.code()
        );
        assert_eq!(error.code(), ErrorCode::OpenTooComplex);
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "超过 64 层应在 100ms 内拒绝，实际 {elapsed:?}"
        );
    }
    eprintln!("[EVIDENCE] depth=64 allowed, elapsed={allowed_elapsed:?}");
    assert!(
        allowed_elapsed < std::time::Duration::from_millis(100),
        "64 层打开应远低于 100ms，实际 {allowed_elapsed:?}"
    );
}

#[test]
fn t11_many_entries_open_is_unbounded() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("many.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..50_000 {
            writer
                .start_file(format!("f{i:06}.txt"), options)
                .expect("start");
        }
        writer.finish().expect("finish");
    }
    let compressed = fs::metadata(&zip_path).expect("meta").len();
    let start = Instant::now();
    let archive = Archive::open(&zip_path).expect("open many");
    let elapsed = start.elapsed();
    eprintln!(
        "[EVIDENCE] many entries: file={} B, entries={}, open={:?}",
        compressed,
        archive.entries().len(),
        elapsed
    );
    assert_eq!(archive.entries().len(), 50_000);
}

// ---------------------------------------------------------------------------
// 6. 7Z 路径与重复条目
// ---------------------------------------------------------------------------

#[test]
fn t12_7z_path_traversal_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let abs = temp.path().join("7z_abs_escape.txt");
    let abs_str = abs.to_string_lossy().into_owned();
    let archive_path = temp.path().join("evil.7z");
    write_7z(
        &archive_path,
        &[
            ("../7z_escape.txt", b"p1"),
            ("..\\7z_escape2.txt", b"p2"),
            (&abs_str, b"p3"),
            ("ok.txt", b"ok"),
        ],
    );

    let out = temp.path().join("out");
    let outcome = extract(&archive_path, &out, OverwritePolicy::Replace);
    assert!(
        codes(&outcome).iter().all(|c| *c == ErrorCode::ExtractPathUnsafe),
        "{:?}",
        outcome.failed
    );
    assert_eq!(outcome.failed.len(), 3);
    assert!(!temp.path().join("7z_escape.txt").exists());
    assert!(!abs.exists());
    assert_eq!(fs::read(out.join("ok.txt")).expect("ok"), b"ok");
}

#[test]
fn t13_duplicate_entry_names_content_confusion() {
    let temp = tempfile::tempdir().expect("tempdir");
    let raw_path = temp.path().join("raw.zip");
    write_zip(&raw_path, &[("a.txt", b"A"), ("b.txt", b"B")]);

    // zip 写入端会拒绝重名，这里直接在字节层把第二个条目改名成 a.txt，
    // 模拟现实中由其它工具/攻击者构造的重复条目归档。
    let mut bytes = fs::read(&raw_path).expect("read raw zip");
    let mut patched = 0;
    for i in 0..bytes.len().saturating_sub(5) {
        if &bytes[i..i + 5] == b"b.txt" {
            bytes[i..i + 5].copy_from_slice(b"a.txt");
            patched += 1;
        }
    }
    assert!(patched >= 2, "应同时改到本地头与中央目录，实际 {patched}");
    let zip_path = temp.path().join("dup.zip");
    fs::write(&zip_path, &bytes).expect("write dup zip");

    let mut archive = Archive::open(&zip_path).expect("open");
    let listed: Vec<_> = archive
        .entries()
        .iter()
        .filter(|e| e.path == "a.txt")
        .map(|e| (e.path.clone(), e.size))
        .collect();
    eprintln!("[EVIDENCE] duplicate entries listed: {listed:?}");

    let mut first = Vec::new();
    archive.read_entry("a.txt", &mut first).expect("read");
    eprintln!(
        "[EVIDENCE] read_entry(a.txt) -> {:?}",
        String::from_utf8_lossy(&first)
    );

    let out = temp.path().join("out");
    let outcome = extract(&zip_path, &out, OverwritePolicy::Replace);
    let final_bytes = fs::read(out.join("a.txt")).expect("final");
    eprintln!(
        "[EVIDENCE] duplicate extract: written={}, final={:?}",
        outcome.written,
        String::from_utf8_lossy(&final_bytes)
    );
    assert_eq!(outcome.written, 1);
    assert_eq!(final_bytes, b"B");
}

#[test]
fn t18_preexisting_parent_symlink_has_no_outside_dir_side_effect() {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside = temp.path().join("outside_dir");
    fs::create_dir_all(&outside).expect("outside");

    let out = temp.path().join("out");
    fs::create_dir_all(&out).expect("out");
    std::os::unix::fs::symlink(&outside, out.join("sub")).expect("symlink");

    let zip_path = temp.path().join("deep.zip");
    write_zip(&zip_path, &[("sub/deep/pwn.txt", b"pwn")]);

    let mut archive = Archive::open(&zip_path).expect("open");
    let result = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out)
            .overwrite(OverwritePolicy::Replace)
            // 只解压文件时不会先处理隐式目录条目，create_dir_all 在 canonicalize 之前执行。
            .only(vec!["sub/deep/pwn.txt".to_string()]),
        &NullProgress,
        &CancelToken::new(),
    );
    assert!(result.is_err());
    assert!(!outside.join("deep/pwn.txt").exists(), "文件不应写出目标根");
    // ensure_safe_parent 先 create_dir_all 再 canonicalize；目录遍历阶段会先
    // 校验上级目录，因此本路径下不会在目标根之外留下目录。
    eprintln!(
        "[EVIDENCE] outside/deep created={}",
        outside.join("deep").is_dir()
    );
    assert!(!outside.join("deep").is_dir(), "不应在目标根之外创建目录");
}

#[test]
fn t17_archive_named_dotdot_zip_stays_inside_selected_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    // `...zip` 的 file_stem 是 `..`；修复后不得用它生成子文件夹。
    let zip_path = temp.path().join("...zip");
    write_zip(
        &zip_path,
        &[
            ("inside.txt", b"safe"),
            (".config/autostart/poc.desktop", b"[Desktop Entry]"),
        ],
    );
    assert_eq!(
        zip_path.file_stem().and_then(|s| s.to_str()),
        Some(".."),
        "前提：file_stem(...zip) == .."
    );

    let out = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out).create_subfolder(true),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract");

    eprintln!(
        "[EVIDENCE] resolved destination={:?}, out={:?}",
        outcome.destination, out
    );
    // 修复后：不可用名字回退为「不建子文件夹」，一切都在所选目录内。
    assert_eq!(outcome.destination, out);
    assert_eq!(fs::read(out.join("inside.txt")).expect("inside"), b"safe");
    assert!(!temp.path().join("inside.txt").exists(), "不得写到目标目录上一级");
    assert!(!temp.path().join(".config").exists(), "不得写到目标目录上一级");
}

// ---------------------------------------------------------------------------
// 7. 畸形输入 panic 扫描
// ---------------------------------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() as usize) % n }
    }
}

fn mutate(base: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut data = base.to_vec();
    match rng.next() % 4 {
        0 => {
            for _ in 0..=rng.below(8) {
                if data.is_empty() {
                    break;
                }
                let i = rng.below(data.len());
                let delta = (rng.next() as u8) | 1;
                data[i] ^= delta;
            }
        }
        1 => {
            let n = rng.below(data.len() + 1);
            data.truncate(n);
        }
        2 => {
            let i = rng.below(data.len() + 1);
            let mut extra = vec![0u8; 1 + rng.below(16)];
            for b in &mut extra {
                *b = rng.next() as u8;
            }
            data.splice(i..i, extra);
        }
        _ => {
            if !data.is_empty() {
                let i = rng.below(data.len());
                let len = (1 + rng.below(8)).min(data.len() - i);
                for b in &mut data[i..i + len] {
                    *b = 0xff;
                }
            }
        }
    }
    data
}

struct CappedWriter {
    written: u64,
    cap: u64,
}
impl Write for CappedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written + buf.len() as u64 > self.cap {
            return Err(io::Error::other("audit output cap reached"));
        }
        self.written += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn exercise_archive(bytes: &[u8], extension: &str, temp: &Path) -> Result<(), String> {
    let path = temp.join(format!("fuzz.{extension}"));
    fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let opened = catch_unwind(AssertUnwindSafe(|| {
        let mut archive = match Archive::open(&path) {
            Ok(a) => a,
            Err(_) => return,
        };
        let entries: Vec<String> = archive
            .entries()
            .iter()
            .take(32)
            .map(|e| e.path.clone())
            .collect();
        for p in entries {
            let mut sink = CappedWriter {
                written: 0,
                cap: 1024 * 1024,
            };
            let _ = archive.read_entry(&p, &mut sink);
        }
    }));
    opened.map_err(|payload| {
        let msg = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "<non-string panic>".to_string());
        format!("{extension}: panic: {msg}")
    })
}

#[test]
fn t14_malformed_archives_do_not_panic() {
    let temp = tempfile::tempdir().expect("tempdir");

    // 基础样本
    let zip_path = temp.path().join("base.zip");
    write_zip(
        &zip_path,
        &[("a.txt", b"hello"), ("dir/b.txt", b"world"), ("dir/c.txt", b"!")],
    );
    let base_zip = fs::read(&zip_path).expect("read zip");

    let tar = tar_bytes(|b| {
        tar_add_file(b, "a.txt", b"hello");
        b.add_dir_placeholder();
        tar_add_file(b, "dir/b.txt", b"world");
    });
    let base_targz = gzip(&tar);
    // 小样本 tar.xz
    let base_tarxz = xz(&tar);
    let base_gz = gzip(b"hello gzip");

    let base_7z = temp.path().join("base.7z");
    write_7z(&base_7z, &[("a.txt", b"hello"), ("dir/b.txt", b"world")]);
    let base_7z = fs::read(&base_7z).expect("read 7z");

    let cases: Vec<(&str, &[u8])> = vec![
        ("zip", &base_zip),
        ("tar.gz", &base_targz),
        ("tar.xz", &base_tarxz),
        ("gz", &base_gz),
        ("7z", &base_7z),
    ];

    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut panics = Vec::new();
    let mut runs = 0usize;
    for (extension, base) in cases {
        for _ in 0..120 {
            let mutated = mutate(base, &mut rng);
            if mutated.is_empty() {
                continue;
            }
            runs += 1;
            if let Err(p) = exercise_archive(&mutated, extension, temp.path()) {
                panics.push(p);
            }
        }
    }

    std::panic::set_hook(previous_hook);
    eprintln!("[EVIDENCE] fuzz runs={runs}, panics={}", panics.len());
    assert!(panics.is_empty(), "解析畸形输入发生 panic: {panics:?}");
}

// 放在最后避免影响上面的可读性
trait TarBuilderExt {
    fn add_dir_placeholder(&mut self);
}
impl TarBuilderExt for tar::Builder<Vec<u8>> {
    fn add_dir_placeholder(&mut self) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        header.set_mtime(0);
        self.append_data(&mut header, "dir/", io::empty())
            .expect("append dir");
    }
}

// ---------------------------------------------------------------------------
// 8. 错误诊断路径脱敏
// ---------------------------------------------------------------------------

#[test]
fn t15_diagnostic_redacts_absolute_home_path() {
    let error = LumenError::new(
        ErrorCode::ExtractPermissionDenied,
        "无法写入目标文件夹“/home/alice/私人/照片集”",
    );
    let diag = error.diagnostic();
    eprintln!("[EVIDENCE] diagnostic = {diag}");
    assert!(!diag.contains("/home/alice"), "detail 中的家目录路径必须脱敏");
    assert!(diag.contains("~/私人/照片集"), "应压成 ~/… 形式");

    let error = LumenError::new(
        ErrorCode::ExtractPermissionDenied,
        "无法写入“/Users/bob/Downloads/照片.zip”",
    )
    .with_source(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "open /Users/bob/Downloads/照片.zip failed",
    ));
    let diag = error.diagnostic();
    eprintln!("[EVIDENCE] macos diagnostic = {diag}");
    assert!(!diag.contains("/Users/bob"));
}

// ---------------------------------------------------------------------------
// 9. 创建 ZIP 的路径安全（对照）
// ---------------------------------------------------------------------------

#[test]
fn t16_create_zip_with_hostile_file_names_stays_safe() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("src");
    fs::create_dir_all(&source).expect("src");
    // Linux 允许文件名包含反斜杠；写进 zip 后其它工具可能解释为路径分隔符。
    fs::write(source.join("..\\evil.txt"), b"x").expect("write hostile");
    fs::write(source.join("normal.txt"), b"y").expect("write normal");

    let zip_path = temp.path().join("created.zip");
    lumen_archive::create_zip(
        &CreateZipOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    for entry in archive.entries() {
        assert!(
            lumen_core::sanitize_entry_path(&entry.path).is_ok(),
            "创建出的条目必须是安全路径: {}",
            entry.path
        );
    }
}

// ---------------------------------------------------------------------------
// 10. LS-04 输出预算
// ---------------------------------------------------------------------------

#[test]
fn t19_entry_and_total_size_limits_are_enforced() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("limits.zip");
    write_zip(
        &zip_path,
        &[("big.bin", &[0u8; 4096]), ("b.txt", b"b"), ("c.txt", b"c")],
    );

    // 单条上限：4 KiB 条目在 1 KiB 预算下必须整体中止且不落盘。
    let out = temp.path().join("out-entry");
    let mut archive = Archive::open(&zip_path).expect("open");
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out).max_entry_bytes(1024),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("单条超过预算必须中止");
    assert_eq!(error.code(), ErrorCode::ExtractSizeLimit);
    assert!(!out.join("big.bin").exists(), "超限时不应留下半成品");

    // 总量上限：声明总量超限时在写入前拒绝。
    let out = temp.path().join("out-total");
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out).max_total_bytes(1024),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("总量超过预算必须拒绝");
    assert_eq!(error.code(), ErrorCode::ExtractSizeLimit);
    assert!(
        !fs::read_dir(&out)
            .map(|entries| entries.filter_map(Result::ok).next().is_some())
            .unwrap_or(false),
        "预检拒绝时不应写入任何文件"
    );
}

#[test]
fn t20_cancellation_stops_and_cleans_staging() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("cancel.zip");
    write_zip(&zip_path, &[("a.txt", b"a"), ("b.txt", b"b"), ("c.txt", b"c")]);
    let out = temp.path().join("out");

    let mut archive = Archive::open(&zip_path).expect("open");

    // 已取消：一进入执行就停止。
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out),
        &NullProgress,
        &cancelled,
    )
    .expect_err("取消后必须中止");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!out.join("a.txt").exists());

    // 处理完第一个条目后取消：后续条目不再解压，暂存区整体丢弃。
    let token = CancelToken::new();
    let cancel_on_first = {
        let token = token.clone();
        move |progress: lumen_core::TaskProgress| {
            if progress.processed_items >= 1 {
                token.cancel();
            }
        }
    };
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out),
        &cancel_on_first,
        &token,
    )
    .expect_err("中途取消必须中止");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!out.join("a.txt").exists(), "取消后不得提交任何文件");
    assert!(
        !fs::read_dir(&out)
            .expect("out")
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with(".lumen-stage-")),
        "暂存目录必须清理"
    );
}

// ---------------------------------------------------------------------------
// 11. LS-07 覆盖策略
// ---------------------------------------------------------------------------

#[test]
fn t21_replace_overwrites_atomically_and_keeps_directory() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("replace.zip");
    write_zip(&zip_path, &[("a.txt", b"new"), ("dir.txt", b"x")]);
    let out = temp.path().join("out");
    fs::create_dir_all(&out).expect("out");
    fs::write(out.join("a.txt"), b"old-content").expect("old");
    fs::create_dir_all(out.join("dir.txt")).expect("dir conflict");

    let mut archive = Archive::open(&zip_path).expect("open");
    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out).overwrite(OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract");
    assert_eq!(fs::read(out.join("a.txt")).expect("new"), b"new");
    let backups: Vec<_> = fs::read_dir(&out)
        .expect("out")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("(1)"))
        .collect();
    assert!(backups.is_empty(), "原子替换不应留下备份文件: {backups:?}");
    assert!(out.join("dir.txt").is_dir(), "同名目录不能被替换删除");
    assert!(outcome
        .failed
        .iter()
        .any(|f| f.error.code() == ErrorCode::ExtractConflict));
}

// ---------------------------------------------------------------------------
// 12. LS-09 密码清零
// ---------------------------------------------------------------------------

#[test]
fn t22_password_is_wiped_and_debug_is_redacted() {
    let mut secret = String::from("hunter2-very-secret");
    lumen_core::wipe_secret(&mut secret);
    assert!(secret.is_empty());

    let options = lumen_archive::OpenOptions::with_password("hunter2");
    let debug = format!("{options:?}");
    eprintln!("[EVIDENCE] OpenOptions debug = {debug}");
    assert!(!debug.contains("hunter2"), "Debug 不应输出密码明文");
    assert!(debug.contains("***"));
}

// ---------------------------------------------------------------------------
// 13. LS-10 崩溃残留清理
// ---------------------------------------------------------------------------

#[test]
fn t23_stale_artifacts_are_cleaned_after_24h() {
    use std::time::{Duration, SystemTime};

    let temp = tempfile::tempdir().expect("tempdir");
    let stale_dir = temp.path().join(".lumen-stage-old");
    fs::create_dir_all(&stale_dir).expect("stale dir");
    let stale_file = temp.path().join(".lumen-create-old.zip");
    fs::write(&stale_file, b"x").expect("stale file");
    let when = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    for path in [&stale_dir, &stale_file] {
        let file = if path.is_dir() {
            fs::File::open(path).expect("open dir")
        } else {
            fs::File::options().write(true).open(path).expect("open file")
        };
        file.set_times(fs::FileTimes::new().set_modified(when))
            .expect("backdate");
    }
    let fresh = temp.path().join(".lumen-stage-fresh");
    fs::create_dir_all(&fresh).expect("fresh");
    let unrelated = temp.path().join("keep.txt");
    fs::write(&unrelated, b"x").expect("keep");

    let removed = lumen_archive::cleanup_stale_artifacts(temp.path());
    eprintln!("[EVIDENCE] removed stale artifacts = {removed}");
    assert_eq!(removed, 2);
    assert!(!stale_dir.exists() && !stale_file.exists());
    assert!(fresh.exists(), "24 小时内的残留不能被误删");
    assert!(unrelated.exists(), "非本应用文件不能被删除");
}

// 让 PathBuf 导入在 Windows 下也不报警
#[allow(dead_code)]
fn _pathbuf_marker() -> PathBuf {
    PathBuf::new()
}
