//! QA 回归：加密 ZIP（规格 3.2 EX-05：ZipCrypto / AES-256 识别与输入）。
//!
//! 样本 `tests/fixtures/aes256.zip` 由 pyzipper 生成：
//! 单条目 `aes/说明.txt`，内容「AES-256 内容」，密码 `lumen-qa`，AES-256（WinZip AE-2）。

use std::fs;
use std::path::PathBuf;

use lumen_archive::{
    extract_archive, Archive, CancelToken, ExtractOptions, NullProgress, OpenOptions,
};
use lumen_core::ErrorCode;

const PASSWORD: &str = "lumen-qa";

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aes256.zip")
}

#[test]
fn aes_entry_is_listed_and_flagged_encrypted() {
    let archive = Archive::open(fixture()).expect("open");
    assert!(archive.info().summary.encrypted, "检查器「加密」应为是");
    let entry = archive.entry("aes/说明.txt").expect("entry");
    assert!(entry.encrypted);
    assert_eq!(entry.size, "AES-256 内容".len() as u64);
}

#[test]
fn extracting_encrypted_entry_without_password_asks_for_password() {
    let mut archive = Archive::open(fixture()).expect("open");
    let temp = tempfile::tempdir().expect("tempdir");
    let out_dir = temp.path().join("out");

    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("流程应返回汇总而不是直接失败");

    assert!(outcome.has_failures());
    assert_eq!(
        outcome.failed[0].error.code(),
        ErrorCode::OpenPasswordRequired,
        "未提供密码时应提示输入密码"
    );
    assert!(!out_dir.join("aes").join("说明.txt").exists());
}

#[test]
fn wrong_password_fails_without_leaving_files() {
    let mut archive = Archive::open_with(fixture(), OpenOptions::with_password("错误密码"))
        .expect("带密码打开应完成目录读取");
    let temp = tempfile::tempdir().expect("tempdir");
    let out_dir = temp.path().join("out");

    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("流程应返回汇总");

    assert!(outcome.has_failures(), "错误密码必须失败");
    assert!(!out_dir.join("aes").join("说明.txt").exists());
}

/// 已知缺陷 LUMEN-QA-002：`zip` 依赖未开启 `aes-crypto` feature，
/// AES-256 条目会被当成 `Unsupported(99)`，正确密码也无法解出。
/// 修复（给 `zip` 增加 `aes-crypto`）后请去掉 `#[ignore]`。
#[test]
fn correct_password_can_decrypt_aes256_entry() {
    let mut archive =
        Archive::open_with(fixture(), OpenOptions::with_password(PASSWORD)).expect("open");
    let mut buffer = Vec::new();
    archive
        .read_entry("aes/说明.txt", &mut buffer)
        .expect("正确密码应能读出内容");
    assert_eq!(
        String::from_utf8_lossy(&buffer).trim(),
        "AES-256 内容",
        "解密后的内容应与原始文本一致"
    );
}

#[test]
fn extracting_into_a_read_only_target_reports_a_clear_error() {
    // 与密码无关的兜底：目标不可写时不能让用户看到「密码错误」。
    let mut archive =
        Archive::open_with(fixture(), OpenOptions::with_password(PASSWORD)).expect("open");
    let temp = tempfile::tempdir().expect("tempdir");
    let blocker = temp.path().join("blocker");
    fs::write(&blocker, b"file").expect("write blocker");

    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(blocker.join("out")),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("父路径是文件时应报错");
    assert_ne!(error.code(), ErrorCode::OpenPasswordRequired);
}
