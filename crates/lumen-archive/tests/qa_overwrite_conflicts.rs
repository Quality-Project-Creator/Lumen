//! QA 回归：覆盖策略与同名冲突（规格 3.2 CP-04 / 8.8，ADR-0005）。
//!
//! 关键断言是「询问时零写入」：预检必须发生在任何落盘之前，
//! 否则用户会看到一半新、一半旧的目录。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_archive::{
    create_archive, extract_archive, Archive, CancelToken, CreateOptions, ExtractOptions,
    NullProgress,
};
use lumen_core::{ErrorCode, OverwritePolicy};

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, contents).expect("write");
}

fn sample_zip(root: &Path) -> PathBuf {
    let source = root.join("资料");
    write_file(&source.join("说明.txt"), b"v1");
    write_file(&source.join("子目录").join("b.txt"), b"b1");
    let zip_path = root.join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");
    zip_path
}

fn extract_with(
    zip_path: &Path,
    out_dir: &Path,
    policy: OverwritePolicy,
) -> lumen_archive::ExtractOutcome {
    let mut archive = Archive::open(zip_path).expect("open");
    let options = ExtractOptions::new(out_dir).overwrite(policy);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new()).expect("extract")
}

#[test]
fn ask_policy_writes_nothing_when_any_conflict_exists() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("out");
    write_file(&out_dir.join("资料").join("说明.txt"), b"keep-me");

    let mut archive = Archive::open(&zip_path).expect("open");
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("询问策略必须先报冲突");

    assert_eq!(error.code(), ErrorCode::ExtractConflict);
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明.txt")).expect("read"),
        b"keep-me",
        "已有文件不得被改动"
    );
    assert!(
        !out_dir.join("资料").join("子目录").join("b.txt").exists(),
        "预检发生后不应写入任何新文件"
    );
}

#[test]
fn replace_policy_updates_existing_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("out");
    write_file(&out_dir.join("资料").join("说明.txt"), b"stale");

    let outcome = extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    assert!(!outcome.has_failures());
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明.txt")).expect("read"),
        b"v1",
        "替换后应为压缩包内的内容"
    );
}

#[test]
fn replace_policy_handles_existing_directory_with_same_name() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    // 目标里已有同名目录，且目录内既有过期文件也有压缩包外的无关文件。
    let out_dir = temp.path().join("out");
    write_file(&out_dir.join("资料").join("说明.txt"), b"stale");
    write_file(&out_dir.join("资料").join("多余.txt"), b"keep");

    let outcome = extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    assert!(
        !outcome.has_failures(),
        "同名目录应合并写入而不是失败：{:?}",
        outcome.failed
    );
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明.txt")).expect("read"),
        b"v1",
        "冲突文件应被替换"
    );
    assert_eq!(
        fs::read(out_dir.join("资料").join("多余.txt")).expect("read"),
        b"keep",
        "替换同名目录不应删除目录内的无关文件"
    );
    assert_eq!(
        fs::read(out_dir.join("资料").join("子目录").join("b.txt")).expect("read"),
        b"b1",
        "嵌套新文件应正常落盘"
    );
}

#[test]
fn skip_policy_keeps_existing_file_and_counts_it() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("out");
    write_file(&out_dir.join("资料").join("说明.txt"), b"stale");

    let outcome = extract_with(&zip_path, &out_dir, OverwritePolicy::Skip);
    assert!(!outcome.has_failures());
    assert_eq!(outcome.skipped, 1, "同名文件应计入已跳过");
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明.txt")).expect("read"),
        b"stale"
    );
    assert!(
        out_dir.join("资料").join("子目录").join("b.txt").exists(),
        "未冲突的文件仍应解压"
    );
}

#[test]
fn keep_both_policy_numbers_nested_files_without_clobbering() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("out");
    extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    let outcome = extract_with(&zip_path, &out_dir, OverwritePolicy::KeepBoth);

    assert!(!outcome.has_failures());
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明.txt")).expect("original"),
        b"v1"
    );
    assert_eq!(
        fs::read(out_dir.join("资料").join("说明 (1).txt")).expect("copy"),
        b"v1"
    );
    assert!(out_dir
        .join("资料")
        .join("子目录")
        .join("b (1).txt")
        .exists());
}

#[test]
fn keep_both_uses_incrementing_suffix_for_repeated_runs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("out");
    extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    extract_with(&zip_path, &out_dir, OverwritePolicy::KeepBoth);
    extract_with(&zip_path, &out_dir, OverwritePolicy::KeepBoth);

    assert!(out_dir.join("资料").join("说明 (1).txt").exists());
    assert!(out_dir.join("资料").join("说明 (2).txt").exists());
}

#[test]
fn create_ask_reports_conflict_and_keeps_original_archive() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("照片");
    write_file(&source.join("a.txt"), b"a");
    let destination = temp.path().join("照片.zip");
    write_file(&destination, b"sentinel");

    let error = create_archive(
        &CreateOptions::new(destination.clone(), vec![source.clone()]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("同名时应返回 CP-02");
    assert_eq!(error.code(), ErrorCode::CreateTargetExists);
    assert_eq!(fs::read(&destination).expect("read"), b"sentinel");

    let outcome = create_archive(
        &CreateOptions::new(destination.clone(), vec![source])
            .with_overwrite(OverwritePolicy::KeepBoth),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("保留两者应成功");
    assert_eq!(
        outcome.path.file_name().unwrap().to_string_lossy(),
        "照片 (1).zip"
    );
    assert!(destination.exists(), "原压缩包必须保留");
}

#[test]
fn create_replace_overwrites_existing_archive() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("照片");
    write_file(&source.join("a.txt"), b"a");
    let destination = temp.path().join("照片.zip");
    write_file(&destination, b"not a zip");

    let outcome = create_archive(
        &CreateOptions::new(destination.clone(), vec![source])
            .with_overwrite(OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("替换应成功");

    assert_eq!(
        &fs::read(&outcome.path).expect("read")[..4],
        b"PK\x03\x04",
        "替换后应是新的 ZIP"
    );
}

#[test]
fn create_skip_reports_existing_target() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("照片");
    write_file(&source.join("a.txt"), b"a");
    let destination = temp.path().join("照片.zip");
    write_file(&destination, b"sentinel");

    let error = create_archive(
        &CreateOptions::new(destination.clone(), vec![source])
            .with_overwrite(OverwritePolicy::Skip),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("跳过策略应报告未创建");
    assert_eq!(error.code(), ErrorCode::CreateTargetExists);
    assert_eq!(fs::read(&destination).expect("read"), b"sentinel");
}

#[test]
fn destination_that_is_a_file_cannot_be_used_as_folder() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let blocker = temp.path().join("blocker");
    write_file(&blocker, b"i am a file");

    let mut archive = Archive::open(&zip_path).expect("open");
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(blocker.join("out")),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("父路径是文件时不应成功");
    assert!(
        matches!(
            error.code(),
            ErrorCode::ExtractPermissionDenied | ErrorCode::AppInternal
        ),
        "应给出可读错误，实际：{:?}",
        error.code()
    );
}

/// 让编译器确认「ZIP 尾部结构」在替换后仍然有效：能被标准库重新打开。
#[test]
fn replaced_archive_is_still_a_valid_zip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("a");
    write_file(&source.join("x.txt"), b"x");
    let destination = temp.path().join("a.zip");
    write_file(&destination, b"junk");

    create_archive(
        &CreateOptions::new(destination.clone(), vec![source])
            .with_overwrite(OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&destination).expect("reopen");
    let mut buffer = Vec::new();
    archive.read_entry("a/x.txt", &mut buffer).expect("read");
    assert_eq!(buffer, b"x");

    // 直接验证 ZIP 末尾的 EOCD 签名，防止「写完没落盘」类回归。
    let bytes = fs::read(&destination).expect("read");
    assert!(
        bytes.windows(4).any(|window| window == b"PK\x05\x06"),
        "缺少 EOCD 记录"
    );
}

/// 空 ZIP（0 条目）应正常打开与解压，不产生错误或残留。
#[test]
fn empty_archive_extracts_without_errors() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("empty.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let writer = zip::ZipWriter::new(file);
        writer.finish().expect("finish");
    }

    let archive = Archive::open(&zip_path).expect("open");
    assert!(archive.entries().is_empty());

    let out_dir = temp.path().join("out");
    let outcome = extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    assert_eq!(outcome.written, 0);
    assert!(!outcome.has_failures());
}

/// 压缩包内的空文件夹必须被保留（ZIP 目录条目）。
#[test]
fn empty_directories_survive_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("相册");
    fs::create_dir_all(source.join("空文件夹")).expect("mkdir");
    write_file(&source.join("a.txt"), b"a");

    let zip_path = temp.path().join("albums.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let out_dir = temp.path().join("out");
    extract_with(&zip_path, &out_dir, OverwritePolicy::Replace);
    assert!(
        out_dir.join("相册").join("空文件夹").is_dir(),
        "空文件夹应被保留"
    );
}

/// 已知缺陷 LUMEN-QA-003：同一来源重复传入（或来源互相包含）时，
/// `plan_entries` 会生成重复条目，底层 `zip` 返回 `InvalidArchive("Duplicate filename")`，
/// 最终以 `APP-01 出了点问题` 失败。用户从面板粘贴两条相同路径即可触发。
/// 修复（按 zip_name 去重）后请去掉 `#[ignore]`。
#[test]
fn duplicate_sources_are_deduplicated() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("重复");
    write_file(&source.join("a.txt"), b"a");
    let zip_path = temp.path().join("重复.zip");

    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source.clone(), source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("重复来源应被去重而不是失败");

    let archive = Archive::open(&zip_path).expect("open");
    let paths: Vec<&str> = archive.entries().iter().map(|e| e.path.as_str()).collect();
    let mut unique = paths.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), paths.len(), "不应出现重复条目：{paths:?}");
}

/// 解压时写入一个已存在的「文件夹同名文件」：应给出错误而不是 panic。
#[test]
fn file_directory_collision_is_reported() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("collide.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("same", options).expect("start");
        writer.write_all(b"file").expect("write");
        writer.finish().expect("finish");
    }

    let out_dir = temp.path().join("out");
    fs::create_dir_all(out_dir.join("same")).expect("mkdir conflict");

    let mut archive = Archive::open(&zip_path).expect("open");
    let result = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir).overwrite(OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    );
    // 无论是报错还是跳过，都不能 panic，也不能破坏已有目录。
    assert!(out_dir.join("same").is_dir());
    if let Ok(outcome) = result {
        assert!(outcome.has_failures() || outcome.written == 0);
    }
}
