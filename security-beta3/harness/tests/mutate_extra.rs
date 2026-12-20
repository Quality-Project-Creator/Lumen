//! 第二轮变异测试：在真实归档字节上做确定性变异，验证 `Archive::open` /
//! 目录读取 / 条目读取在畸形输入下不 panic。
//!
//! 与 `archive_regression.rs::t14` 互补：这里偏向**中央目录 / 头字段**区域，
//! 变异密度更高，并单独统计 panic 次数。

use std::fs;
use std::io::{Cursor, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use lumen_archive::Archive;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

fn valid_zip() -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("a.txt", options).expect("start");
        writer.write_all(b"hello lumen").expect("write");
        writer.start_file("dir/b.txt", options).expect("start");
        writer.write_all(b"second").expect("write");
        writer.finish().expect("finish");
    }
    buffer.into_inner()
}

fn valid_tar() -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(5);
    header.set_mode(0o644);
    header.set_mtime(0);
    header.set_cksum();
    builder
        .append_data(&mut header, "a.txt", Cursor::new(b"hello".to_vec()))
        .expect("tar append");
    builder.into_inner().expect("tar finish")
}

fn valid_7z() -> Vec<u8> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.7z");
    let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("7z create");
    writer
        .push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("a.txt"),
            Some(Cursor::new(b"hello".to_vec())),
        )
        .expect("7z push");
    writer.finish().expect("7z finish");
    fs::read(&path).expect("read 7z")
}

fn valid_gz() -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"hello lumen gz").expect("gz write");
    encoder.finish().expect("gz finish")
}

fn valid_xz_tar() -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::xz_compress(&mut Cursor::new(valid_tar()), &mut out).expect("xz");
    out
}

fn mutate(base: &[u8], rng: &mut Rng, focus_tail: bool) -> Vec<u8> {
    let mut bytes = base.to_vec();
    if bytes.is_empty() {
        return bytes;
    }
    // 一半样本只打尾部（ZIP 中央目录 / TAR 尾部 / 7z 头在尾部），提高命中率。
    let region_start = if focus_tail {
        bytes.len().saturating_sub(bytes.len() / 3 + 16)
    } else {
        0
    };
    let span = bytes.len() - region_start;
    let edits = 1 + rng.below(6);
    for _ in 0..edits {
        let index = region_start + rng.below(span);
        match rng.below(4) {
            0 => bytes[index] ^= 1 << rng.below(8),
            1 => bytes[index] = 0xFF,
            2 => bytes[index] = 0x00,
            _ => bytes[index] = rng.below(256) as u8,
        }
    }
    match rng.below(6) {
        0 => bytes.truncate(rng.below(bytes.len())),
        1 => {
            let extra = 1 + rng.below(64);
            bytes.extend(std::iter::repeat(0xFFu8).take(extra));
        }
        _ => {}
    }
    bytes
}

fn exercise(bytes: &[u8], extension: &str, dir: &Path) {
    let path = dir.join(format!("m{}.{}", std::process::id(), extension));
    if fs::write(&path, bytes).is_err() {
        return;
    }
    if let Ok(mut archive) = Archive::open(&path) {
        let entries: Vec<_> = archive.entries().to_vec();
        for entry in entries.iter().take(4) {
            if entry.kind == lumen_core::EntryKind::File {
                let mut sink = std::io::sink();
                let _ = archive.read_entry(&entry.path, &mut sink);
            }
        }
        let _ = lumen_archive::find_conflicts(
            &archive,
            &lumen_archive::ExtractOptions::new(dir.join("out")),
        );
        // 预览路径（限制读取）也要覆盖。
        let _ = archive.read_preview("a.txt", 4096);
    }
    let _ = fs::remove_file(&path);
}

#[test]
fn mutated_archives_never_panic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let samples: Vec<(&str, Vec<u8>)> = vec![
        ("zip", valid_zip()),
        ("tar", valid_tar()),
        ("7z", valid_7z()),
        ("gz", valid_gz()),
        ("tar.xz", valid_xz_tar()),
    ];
    let mut rng = Rng(0xdead_beef_1234_5678);
    let mut total = 0usize;
    let mut panics = 0usize;

    for (extension, bytes) in &samples {
        for round in 0..300 {
            let focus_tail = round % 2 == 0;
            let mutated = mutate(bytes, &mut rng, focus_tail);
            total += 1;
            let outcome = catch_unwind(AssertUnwindSafe(|| exercise(&mutated.clone(), extension, dir.path())));
            if outcome.is_err() {
                panics += 1;
                let name = format!("panic-{extension}-{round}.bin");
                let _ = fs::write(dir.path().join(&name), &mutated);
                eprintln!("PANIC: {extension} round={round} 样本已保存 {name}");
            }
        }
    }
    println!("mutation: {total} 个样本，panic={panics}");
    assert_eq!(panics, 0, "{total} 个变异样本里出现 {panics} 次 panic");
}
