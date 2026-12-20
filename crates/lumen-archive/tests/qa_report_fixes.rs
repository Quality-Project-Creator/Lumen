//! Win11 真机报告的数据正确性回归：ZIP 时间戳、GZ 大小、逐项冲突策略。
//!
//! 这些用例直接对应报告 §4.1 / §4.2 / §3.6，避免同类问题再次出现。

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;
use lumen_archive::{
    create_archive, extract_archive, find_conflicts, Archive, CancelToken, CreateOptions,
    ExtractOptions, NullProgress,
};
use lumen_core::OverwritePolicy;

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, bytes).expect("write");
}

#[test]
fn created_zip_keeps_source_timestamp() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("报告.txt");
    write_file(&source, b"hello");

    // 2023-11-14T22:13:20Z，避开 1980 默认值。
    let stamp = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .expect("open source")
        .set_modified(stamp)
        .expect("set mtime");

    let destination = temp.path().join("out.zip");
    create_archive(
        &CreateOptions::new(destination.clone(), vec![source.clone()]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");

    let archive = Archive::open(&destination).expect("open zip");
    let entry = archive.entry("报告.txt").expect("entry");
    let modified = entry.modified_unix.expect("zip 条目应带时间戳");
    // DOS 时间精度 2 秒。
    assert!(
        (modified - 1_700_000_000).abs() <= 2,
        "时间戳应保留源文件 mtime，实际 {modified}"
    );
}

#[test]
fn gzip_single_member_reports_uncompressed_size() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("README.txt.gz");
    let payload = b"Lumen \xe6\xb5\x8b\xe8\xaf\x95\xe5\x8c\x85\n"; // 含中文
    {
        let file = fs::File::create(&path).expect("create gz");
        let mut encoder = GzEncoder::new(file, Compression::default());
        encoder.write_all(payload).expect("write gz");
        encoder.finish().expect("finish gz");
    }

    let archive = Archive::open(&path).expect("open gz");
    let entry = archive.entries().first().expect("single entry");
    assert_eq!(entry.path, "README.txt");
    assert_eq!(entry.size, payload.len() as u64);
}

#[test]
fn ask_policy_reports_conflicts_and_uses_per_item_choice() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("a.txt");
    write_file(&source, b"new");
    let zip = temp.path().join("conflict.zip");
    create_archive(
        &CreateOptions::new(zip.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");

    let destination = temp.path().join("out");
    write_file(&destination.join("a.txt"), b"old");

    let mut archive = Archive::open(&zip).expect("open");
    let options = ExtractOptions::new(&destination);
    let conflicts = find_conflicts(&archive, &options);
    assert_eq!(conflicts, vec!["a.txt".to_string()]);

    // 逐项选择「跳过」：目标文件保持不变。
    let mut policies = std::collections::HashMap::new();
    policies.insert("a.txt".to_string(), OverwritePolicy::Skip);
    let options = ExtractOptions::new(&destination).with_conflict_policies(policies);
    let outcome = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("extract");
    assert_eq!(outcome.written, 0, "跳过时不应写出任何条目");
    assert_eq!(fs::read(destination.join("a.txt")).expect("read"), b"old");

    // 逐项选择「保留两者」：原文件保留，新文件另起名字。
    let mut archive = Archive::open(&zip).expect("reopen");
    let mut policies = std::collections::HashMap::new();
    policies.insert("a.txt".to_string(), OverwritePolicy::KeepBoth);
    let options = ExtractOptions::new(&destination).with_conflict_policies(policies);
    let outcome = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("extract keep both");
    assert_eq!(outcome.written, 1);
    assert_eq!(fs::read(destination.join("a.txt")).expect("read"), b"old");
    assert!(
        destination.join("a (1).txt").exists() || destination.join("a_1.txt").exists(),
        "保留两者应生成一个新名字"
    );
}
