//! QA 回归：路径安全（规格 3.2 QA-01 / 10.2，ADR-0005）。
//!
//! 覆盖开发方既有用例之外的攻击面：绝对路径、盘符、UNC、反斜杠归一化、
//! 控制字符、符号链接条目、以及「目标目录内预置符号链接」的逃逸尝试。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_archive::{extract_archive, Archive, CancelToken, ExtractOptions, NullProgress};
use lumen_core::ErrorCode;
// 只有 Unix 的符号链接用例会断言条目类型；Windows 上按条件导入，
// 否则 `-D warnings` 会把未使用的 import 判成错误（CI clippy/windows）。
#[cfg(unix)]
use lumen_core::EntryKind;

/// 构造只含指定条目的 ZIP，用于注入恶意/畸形路径。
fn poisoned_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        writer.start_file(*name, options).expect("start entry");
        writer.write_all(body).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

fn extract_all(zip_path: &Path, out_dir: &Path) -> lumen_archive::ExtractOutcome {
    let mut archive = Archive::open(zip_path).expect("open archive");
    extract_archive(
        &mut archive,
        &ExtractOptions::new(out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract")
}

#[test]
fn absolute_and_drive_letter_entries_never_escape() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("absolute.zip");
    poisoned_zip(
        &zip_path,
        &[
            ("/etc/lumen-qa-absolute.txt", b"abs"),
            ("C:\\Windows\\lumen-qa-drive.txt", b"drive"),
            ("\\\\server\\share\\lumen-qa-unc.txt", b"unc"),
        ],
    );

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);

    assert_eq!(outcome.failed.len(), 3, "三条不安全路径都应被拦截");
    for failure in &outcome.failed {
        assert_eq!(failure.error.code(), ErrorCode::ExtractPathUnsafe);
    }
    assert!(!Path::new("/etc/lumen-qa-absolute.txt").exists());
    assert!(!out_dir.join("etc/lumen-qa-absolute.txt").exists());
}

#[test]
fn backslash_entry_names_are_normalized_into_real_folders() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("backslash.zip");
    poisoned_zip(&zip_path, &[("照片\\城市\\a.txt", b"city")]);

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);

    assert!(!outcome.has_failures(), "反斜杠应被归一化为目录分隔符");
    assert_eq!(
        fs::read(out_dir.join("照片").join("城市").join("a.txt")).expect("read"),
        b"city"
    );
}

#[test]
fn control_characters_are_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("control.zip");
    poisoned_zip(&zip_path, &[("bad\u{7}name.txt", b"x")]);

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);

    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].error.code(), ErrorCode::ExtractPathUnsafe);
    assert!(!out_dir.join("bad\u{7}name.txt").exists());
}

#[test]
fn parent_traversal_is_blocked_at_every_depth() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("deep.zip");
    poisoned_zip(
        &zip_path,
        &[("a/b/../../escape.txt", b"x"), ("..\\escape2.txt", b"y")],
    );

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);

    assert_eq!(outcome.failed.len(), 2);
    assert!(!out_dir.join("escape.txt").exists());
    assert!(!temp.path().join("escape.txt").exists());
    assert!(!temp.path().join("escape2.txt").exists());
}

#[cfg(unix)]
#[test]
fn symlink_entries_are_reported_not_written() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("symlink.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        // ZIP 的高 16 位是 UNIX 模式；0o120777 = 符号链接 + 0777
        let options =
            zip::write::SimpleFileOptions::default().external_attributes(0o120777u32 << 16);
        writer.start_file("link", options).expect("start");
        writer.write_all(b"../../etc/passwd").expect("write");
        writer.finish().expect("finish");
    }

    let archive = Archive::open(&zip_path).expect("open");
    let link = archive.entry("link").expect("entry");
    assert_eq!(link.kind, EntryKind::Symlink, "应识别为符号链接");

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].error.code(), ErrorCode::ExtractPathUnsafe);
    assert!(
        fs::symlink_metadata(out_dir.join("link")).is_err(),
        "符号链接条目不应落盘"
    );
}

#[cfg(unix)]
#[test]
fn preset_symlink_directory_inside_destination_cannot_escape() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("escape-dir.zip");
    poisoned_zip(&zip_path, &[("evil/pwn.txt", b"pwn")]);

    let out_dir = temp.path().join("out");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&out_dir).expect("out");
    fs::create_dir_all(&outside).expect("outside");
    // 攻击者在目标目录里预置一个指向外部的目录符号链接。
    symlink(&outside, out_dir.join("evil")).expect("symlink");

    let mut archive = Archive::open(&zip_path).expect("open");
    // 用「替换」跳过同名预检，直接验证提交阶段的安全复核。
    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir).overwrite(lumen_core::OverwritePolicy::Replace),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect_err("必须阻止通过预置符号链接目录逃逸");

    assert_eq!(error.code(), ErrorCode::ExtractPathUnsafe);
    assert!(
        !outside.join("pwn.txt").exists(),
        "不得写入目标目录之外的位置"
    );
}

#[test]
fn extraction_does_not_leave_staging_directories() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("ok.zip");
    poisoned_zip(&zip_path, &[("a.txt", b"a"), ("d/b.txt", b"b")]);

    let out_dir = temp.path().join("out");
    extract_all(&zip_path, &out_dir);

    let staging: Vec<PathBuf> = fs::read_dir(&out_dir)
        .expect("read out")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with(".lumen-stage-"))
                .unwrap_or(false)
        })
        .collect();
    assert!(staging.is_empty(), "暂存目录应被清理：{staging:?}");
}
