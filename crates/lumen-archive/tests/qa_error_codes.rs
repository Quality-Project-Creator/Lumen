//! QA 回归：错误码契约（规格 10.1）。
//!
//! 错误码是日志、测试断言与用户反馈的分类键，因此这里断言「码」而不是文案。
//! 覆盖打开失败的常见分支：文件不存在、损坏、格式暂不支持。

use std::fs;
use std::path::Path;

use lumen_archive::Archive;
use lumen_core::ErrorCode;

fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, bytes).expect("write");
}

#[test]
fn missing_file_reports_open01() {
    let temp = tempfile::tempdir().expect("tempdir");
    let error = Archive::open(temp.path().join("不存在.zip")).expect_err("文件不存在应失败");
    assert_eq!(error.code(), ErrorCode::OpenNotFound);
}

#[test]
fn garbage_with_zip_extension_reports_open02() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("假.zip");
    write(&path, b"this is definitely not a zip file");
    let error = Archive::open(&path).expect_err("损坏压缩包应失败");
    assert_eq!(error.code(), ErrorCode::OpenCorrupted);
}

#[test]
fn truncated_zip_reports_open02() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("截断.zip");
    // 只有本地文件头，没有中央目录。
    write(
        &path,
        b"PK\x03\x04rest-of-a-header-without-central-directory",
    );
    let error = Archive::open(&path).expect_err("截断压缩包应失败");
    assert_eq!(error.code(), ErrorCode::OpenCorrupted);
}

#[test]
fn rar_reports_open03_with_actionable_detail() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("旧包.rar");
    write(&path, b"Rar!\x1a\x07\x00some-rar-payload");
    let error = Archive::open(&path).expect_err("RAR 暂不支持");
    assert_eq!(error.code(), ErrorCode::OpenUnsupportedFormat);
}

#[test]
fn iso_reports_open03() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("镜像.iso");
    write(&path, b"not really an iso");
    let error = Archive::open(&path).expect_err("ISO 暂不支持");
    assert_eq!(error.code(), ErrorCode::OpenUnsupportedFormat);
}

#[test]
fn unknown_extension_and_content_reports_open03() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("note.txt");
    write(&path, b"plain text");
    let error = Archive::open(&path).expect_err("非压缩包应失败");
    assert_eq!(error.code(), ErrorCode::OpenUnsupportedFormat);
}

#[test]
fn corrupt_sevenz_reports_corrupted_not_password() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("坏.7z");
    write(&path, b"7z\xbc\xaf\x27\x1cgarbage-payload");
    let error = Archive::open(&path).expect_err("损坏 7Z 应失败");
    assert!(
        matches!(
            error.code(),
            ErrorCode::OpenCorrupted | ErrorCode::OpenUnsupportedFormat
        ),
        "损坏的 7Z 不应被当成「需要密码」，实际：{:?}",
        error.code()
    );
}

#[test]
fn every_error_code_has_title_and_recovery() {
    let codes = [
        ErrorCode::OpenNotFound,
        ErrorCode::OpenCorrupted,
        ErrorCode::OpenUnsupportedFormat,
        ErrorCode::OpenPasswordRequired,
        ErrorCode::OpenVolumeMissing,
        ErrorCode::ExtractDiskFull,
        ErrorCode::ExtractPermissionDenied,
        ErrorCode::ExtractPathUnsafe,
        ErrorCode::ExtractEntryCorrupted,
        ErrorCode::ExtractConflict,
        ErrorCode::ExtractSourceMissing,
        ErrorCode::ExtractPathTooLong,
        ErrorCode::CreateInvalidName,
        ErrorCode::CreateTargetExists,
        ErrorCode::CreateNotEnoughSpace,
        ErrorCode::TaskCancelled,
        ErrorCode::AppInternal,
    ];
    for code in codes {
        assert!(!code.as_str().is_empty(), "{code:?} 缺少稳定编码");
        assert!(!code.title().is_empty(), "{code:?} 缺少标题");
        assert!(!code.recovery_zh().is_empty(), "{code:?} 缺少恢复动作");
    }
}

#[test]
fn diagnostics_redact_home_directory() {
    let error = lumen_core::LumenError::new(ErrorCode::ExtractPermissionDenied, "写入失败")
        .with_source(std::io::Error::other("open failed: /home/alice/下载/a.txt"));
    let diagnostic = error.diagnostic();
    assert!(!diagnostic.contains("alice"), "{diagnostic}");
    assert!(diagnostic.contains("~/下载"), "{diagnostic}");
    assert!(diagnostic.starts_with("EX-02"), "{diagnostic}");
}
