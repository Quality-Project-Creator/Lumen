//! QA 回归：创建 ZIP 的规则（规格 3.2 CP-01..CP-04 / 6.6）。
//!
//! 侧重「名称与来源校验」「多来源根目录」「中文/emoji 文件名」「macOS 元数据清理」。

use std::fs;
use std::path::{Path, PathBuf};

use lumen_archive::{create_archive, Archive, CancelToken, CreateOptions, NullProgress};
use lumen_core::{ErrorCode, OverwritePolicy, PurposePreset};

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, contents).expect("write");
}

fn create(
    destination: &Path,
    sources: Vec<PathBuf>,
) -> lumen_core::Result<lumen_archive::CreateOutcome> {
    create_archive(
        &CreateOptions::new(destination, sources),
        &NullProgress,
        &CancelToken::new(),
    )
}

#[test]
fn empty_sources_is_rejected_with_cp01() {
    let temp = tempfile::tempdir().expect("tempdir");
    let error = create(&temp.path().join("空.zip"), Vec::new()).expect_err("空来源应失败");
    assert_eq!(error.code(), ErrorCode::CreateInvalidName);
    assert!(!temp.path().join("空.zip").exists());
}

#[test]
fn destination_without_legal_file_name_is_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("内容");
    write_file(&source.join("a.txt"), b"a");

    // 以空格结尾的名称：Windows 不允许，Lumen 三端一致拒绝。
    let destination = temp.path().join("备份 .zip ");
    let error = create(&destination, vec![source]).expect_err("非法名称应失败");
    assert_eq!(error.code(), ErrorCode::CreateInvalidName);
}

#[test]
fn missing_source_reports_ex06() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("不存在的目录");
    let error = create(&temp.path().join("x.zip"), vec![missing]).expect_err("来源缺失应失败");
    assert_eq!(error.code(), ErrorCode::ExtractSourceMissing);
}

#[test]
fn unicode_and_emoji_names_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("年度 报告 🗂");
    write_file(&source.join("说明 文档 📄.txt"), "内容".as_bytes());
    write_file(&source.join("子 文件夹").join("é.txt"), b"accent");

    let zip_path = temp.path().join("年度 报告 🗂.zip");
    create(&zip_path, vec![source]).expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    assert!(archive.entry("年度 报告 🗂/说明 文档 📄.txt").is_some());
    assert!(archive.entry("年度 报告 🗂/子 文件夹/é.txt").is_some());

    let mut buffer = Vec::new();
    archive
        .read_entry("年度 报告 🗂/说明 文档 📄.txt", &mut buffer)
        .expect("read");
    assert_eq!(String::from_utf8_lossy(&buffer), "内容");
}

#[test]
fn multiple_sources_each_keep_their_own_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let left = temp.path().join("甲");
    let right = temp.path().join("乙");
    write_file(&left.join("a.txt"), b"a");
    write_file(&right.join("b.txt"), b"b");

    let zip_path = temp.path().join("两处.zip");
    create(&zip_path, vec![left, right]).expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    let paths: Vec<&str> = archive.entries().iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"甲/a.txt"), "{paths:?}");
    assert!(paths.contains(&"乙/b.txt"), "{paths:?}");
    assert!(
        !paths.iter().any(|path| path.starts_with("a.txt")),
        "多来源不应散落成根级文件：{paths:?}"
    );
}

#[test]
fn macos_metadata_cleaning_follows_option() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("资料");
    write_file(&source.join(".DS_Store"), b"junk");
    write_file(&source.join("Thumbs.db"), b"junk");
    write_file(&source.join("desktop.ini"), b"junk");
    write_file(&source.join("说明.txt"), b"keep");

    let cleaned = temp.path().join("cleaned.zip");
    create_archive(
        &CreateOptions::new(cleaned.clone(), vec![source.clone()]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create cleaned");
    let archive = Archive::open(&cleaned).expect("open cleaned");
    assert!(archive.entry("资料/说明.txt").is_some());
    assert!(archive.entry("资料/.DS_Store").is_none());
    assert!(archive.entry("资料/Thumbs.db").is_none());
    assert!(archive.entry("资料/desktop.ini").is_none());

    let kept = temp.path().join("kept.zip");
    create_archive(
        &CreateOptions::new(kept.clone(), vec![source]).with_preset(PurposePreset::Smallest),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create kept");
    let archive = Archive::open(&kept).expect("open kept");
    assert!(
        archive.entry("资料/.DS_Store").is_some(),
        "「尽可能小」预设不清理辅助文件"
    );
}

/// 根级 `__MACOSX/` 目录应被整体清理（macOS 打出的 ZIP 就是这种结构）。
#[test]
fn root_level_macosx_folder_is_cleaned() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("__MACOSX");
    write_file(&source.join("._说明.txt"), b"resource fork");

    let zip_path = temp.path().join("macos.zip");
    create(&zip_path, vec![source]).expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    assert!(
        !archive
            .entries()
            .iter()
            .any(|entry| entry.path.starts_with("__MACOSX")),
        "根级 __MACOSX 应被清理：{:?}",
        archive.entries()
    );
}

#[test]
fn compression_levels_change_output_size() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("文本");
    let body = "Lumen ".repeat(20_000);
    write_file(&source.join("big.txt"), body.as_bytes());

    let fast = temp.path().join("fast.zip");
    create_archive(
        &CreateOptions::new(fast.clone(), vec![source.clone()])
            .with_level(lumen_core::CompressionLevel::Fast),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("fast");
    let small = temp.path().join("small.zip");
    create_archive(
        &CreateOptions::new(small.clone(), vec![source])
            .with_level(lumen_core::CompressionLevel::Smallest),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("small");

    let fast_len = fs::metadata(&fast).expect("meta").len();
    let small_len = fs::metadata(&small).expect("meta").len();
    assert!(
        small_len <= fast_len,
        "最高压缩档不应比最快档更大：{small_len} vs {fast_len}"
    );
    assert!(small_len < body.len() as u64, "重复文本必须被压缩");
}

#[test]
fn create_result_reports_entry_and_byte_counts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("计数");
    write_file(&source.join("a.txt"), b"12345");
    write_file(&source.join("b.txt"), b"abc");

    let outcome = create(&temp.path().join("计数.zip"), vec![source]).expect("create");
    assert!(outcome.entries >= 2);
    assert_eq!(outcome.bytes_in, 8);
    assert!(outcome.bytes_out > 0);
    assert_eq!(outcome.path, temp.path().join("计数.zip"));
}

#[test]
fn keep_both_does_not_touch_original_on_disk() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("原");
    write_file(&source.join("a.txt"), b"a");
    let destination = temp.path().join("原.zip");
    create(&destination, vec![source.clone()]).expect("first");
    let original = fs::read(&destination).expect("read original");

    create_archive(
        &CreateOptions::new(destination.clone(), vec![source])
            .with_overwrite(OverwritePolicy::KeepBoth),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("second");

    assert_eq!(
        fs::read(&destination).expect("read"),
        original,
        "「保留两者」不得改动原压缩包"
    );
}
