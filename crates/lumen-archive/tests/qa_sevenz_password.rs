//! 回归：头部加密的 7Z 必须能用正确密码打开（Win11 真机报告 §3.4）。
//!
//! 样本在测试里现场生成（`sevenz-rust2` 的 AES-256 写入器），不依赖外部 7z 程序：
//! 头部也加密（`-mhe=on` 等价），因此目录都读不出来，只有密码正确才能列出条目。

use std::io::Cursor;
use std::path::PathBuf;

use lumen_archive::{Archive, OpenOptions};
use lumen_core::ErrorCode;
use sevenz_rust2::encoder_options::AesEncoderOptions;
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, Password};

const PASSWORD: &str = "secret123";
const CONTENT: &str = "头部加密的 7Z 内容";

fn encrypted_fixture(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("encrypted-header.7z");
    let mut writer = ArchiveWriter::create(&path).expect("create writer");
    // 开启 AES-256：头部随之加密（writer 默认 `encrypt_header = true`）。
    writer.set_content_methods(vec![AesEncoderOptions::new(Password::from(PASSWORD)).into()]);
    writer
        .push_archive_entry(
            ArchiveEntry::new_file("说明.txt"),
            Some(Cursor::new(CONTENT.as_bytes().to_vec())),
        )
        .expect("push entry");
    writer.finish().expect("finish");
    path
}

#[test]
fn header_encrypted_sevenz_needs_a_password() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = encrypted_fixture(temp.path());

    let error = Archive::open(&path).expect_err("没有密码时不应打开");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);
}

#[test]
fn header_encrypted_sevenz_opens_with_correct_password() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = encrypted_fixture(temp.path());

    let mut archive =
        Archive::open_with(&path, OpenOptions::with_password(PASSWORD)).expect("正确密码应能打开");
    let entry = archive.entry("说明.txt").expect("条目");
    assert_eq!(entry.size, CONTENT.len() as u64);

    let mut buffer = Vec::new();
    archive.read_entry("说明.txt", &mut buffer).expect("读取");
    assert_eq!(String::from_utf8_lossy(&buffer), CONTENT);
}

#[test]
fn header_encrypted_sevenz_rejects_wrong_password() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = encrypted_fixture(temp.path());

    let error = Archive::open_with(&path, OpenOptions::with_password("wrong")).expect_err("应拒绝");
    assert_eq!(error.code(), ErrorCode::OpenPasswordRequired);
}
