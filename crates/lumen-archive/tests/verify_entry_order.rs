//! 回归：ZIP 补齐「隐式目录」后，按序号校验不能错位（v0.2.0）。
//!
//! 曾经的问题：`ensure_implicit_dirs` 会插入目录并**对全部条目排序**，而校验按
//! 「可见序号」读取；序号映射没有跟着排序走，读到的是别的条目，正常压缩包被判 `VF-01`。

use std::fs;
use std::io::Write;

use lumen_archive::{verify_archive, CancelToken, NullProgress, VerifyOptions};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn write_zip_without_dir_entries(path: &std::path::Path, files: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in files {
        writer.start_file(*name, options).expect("start file");
        writer.write_all(data).expect("write");
    }
    writer.finish().expect("finish");
}

#[test]
fn verify_reads_every_entry_when_zip_has_no_directory_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("隐式目录.zip");
    let payload = vec![b'x'; 64 * 1024];
    write_zip_without_dir_entries(
        &path,
        &[
            ("照片集/a.txt", b"a"),
            ("照片集/深层/c.txt", payload.as_slice()),
            ("z-last.txt", b"last"),
        ],
    );

    let outcome = verify_archive(
        &path,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("verify");
    assert!(
        outcome.is_ok(),
        "正常包不应有失败条目：{:?}",
        outcome.failures
    );
    assert_eq!(outcome.entries, 3, "三个文件都要读到");
    assert!(outcome.bytes >= payload.len() as u64);

    // 逐条目读回内容也必须正确（位置映射右移会读到别的条目或报越界）。
    let mut archive = lumen_archive::Archive::open(&path).expect("open");
    let mut buffer = Vec::new();
    archive
        .read_entry("照片集/深层/c.txt", &mut buffer)
        .expect("read");
    assert_eq!(buffer, payload);
}
