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

#[test]
fn verify_reads_duplicate_names_positionally() {
    // 重复名（ZIP 允许；`zip` 的写入端会拒绝，所以这里手工拼一个 stored 包）。
    // 读取端按名称建索引，重名只保留一条——校验必须照常通过，不能因为重名而误报损坏。
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("重复名.zip");
    write_stored_zip(&path, &[("dup.txt", b"first"), ("dup.txt", b"second")]);

    let archive = lumen_archive::Archive::open(&path).expect("open");
    assert_eq!(archive.entries().len(), 1, "重名条目按名索引，只保留一条");
    drop(archive);

    let outcome = verify_archive(
        &path,
        &VerifyOptions::default(),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("verify");
    assert!(
        outcome.is_ok(),
        "重名不应被判成损坏：{:?}",
        outcome.failures
    );
    assert_eq!(outcome.entries, 1);
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// 手工写一个只含 stored 条目的 ZIP：`zip` 的 `ZipWriter` 不允许同名条目。
fn write_stored_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in files {
        let crc = crc32(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;
        let name_len = name.len() as u16;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // stored
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // this disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    fs::write(path, out).expect("write raw zip");
}
