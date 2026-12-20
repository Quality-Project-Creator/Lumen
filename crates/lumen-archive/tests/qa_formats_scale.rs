//! QA 回归：只读格式与规模（规格 3.3 格式矩阵 / QA-04 大目录）。
//!
//! 这些用例全部在本地构造样本，不依赖外部网络与系统工具。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use bzip2::write::BzEncoder;
use bzip2::Compression as BzCompression;
use flate2::write::GzEncoder;
use flate2::Compression as GzCompression;
use lumen_archive::{extract_archive, Archive, CancelToken, ExtractOptions, NullProgress};

fn make_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, body) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        builder
            .append_data(&mut header, name, &mut &body[..])
            .expect("append tar entry");
    }
    builder.into_inner().expect("finish tar")
}

fn extract_all(archive_path: &Path, out_dir: &Path) -> lumen_archive::ExtractOutcome {
    let mut archive = Archive::open(archive_path).expect("open");
    extract_archive(
        &mut archive,
        &ExtractOptions::new(out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract")
}

#[test]
fn tar_is_listed_and_extracted() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("包.tar");
    fs::write(&path, make_tar(&[("a.txt", b"a"), ("子/b.txt", b"b")])).expect("write tar");

    let archive = Archive::open(&path).expect("open tar");
    assert!(archive.entry("a.txt").is_some());
    assert!(archive.entry("子/b.txt").is_some());
    assert!(archive.entry("子").is_some(), "隐式目录应补全");

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&path, &out_dir);
    assert!(!outcome.has_failures());
    assert_eq!(
        fs::read(out_dir.join("子").join("b.txt")).expect("read"),
        b"b"
    );
}

#[test]
fn tar_gz_is_listed_and_extracted() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("包.tar.gz");
    let mut encoder = GzEncoder::new(Vec::new(), GzCompression::default());
    encoder
        .write_all(&make_tar(&[("说明.txt", "内容".as_bytes())]))
        .expect("write gz");
    fs::write(&path, encoder.finish().expect("finish gz")).expect("write file");

    let archive = Archive::open(&path).expect("open tar.gz");
    assert_eq!(archive.info().format, lumen_core::ArchiveFormat::TarGz);

    let out_dir = temp.path().join("out");
    extract_all(&path, &out_dir);
    assert_eq!(
        fs::read(out_dir.join("说明.txt")).expect("read"),
        "内容".as_bytes()
    );
}

#[test]
fn tar_bz2_is_listed_and_extracted() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("包.tar.bz2");
    let mut encoder = BzEncoder::new(Vec::new(), BzCompression::best());
    encoder
        .write_all(&make_tar(&[("b.txt", b"bz2")]))
        .expect("write bz2");
    fs::write(&path, encoder.finish().expect("finish bz2")).expect("write file");

    let archive = Archive::open(&path).expect("open tar.bz2");
    assert_eq!(archive.info().format, lumen_core::ArchiveFormat::TarBz2);

    let out_dir = temp.path().join("out");
    extract_all(&path, &out_dir);
    assert_eq!(fs::read(out_dir.join("b.txt")).expect("read"), b"bz2");
}

#[test]
fn plain_gzip_extracts_to_a_single_member() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("report.csv.gz");
    let mut encoder = GzEncoder::new(Vec::new(), GzCompression::default());
    encoder.write_all(b"a,b\n1,2\n").expect("write gz");
    fs::write(&path, encoder.finish().expect("finish")).expect("write file");

    let archive = Archive::open(&path).expect("open gz");
    assert_eq!(archive.entries().len(), 1);
    let name = archive.entries()[0].path.clone();
    assert_eq!(name, "report.csv");

    let out_dir = temp.path().join("out");
    extract_all(&path, &out_dir);
    assert_eq!(
        fs::read(out_dir.join("report.csv")).expect("read"),
        b"a,b\n1,2\n"
    );
}

#[test]
fn many_entries_survive_create_list_extract() {
    const COUNT: usize = 1_500;

    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("批量");
    for index in 0..COUNT {
        let parent = if index % 2 == 0 { "偶数" } else { "奇数" };
        let path = source.join(parent).join(format!("f{index:04}.txt"));
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, format!("content-{index}")).expect("write");
    }

    let zip_path: PathBuf = temp.path().join("批量.zip");
    lumen_archive::create_archive(
        &lumen_archive::CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    let files = archive
        .entries()
        .iter()
        .filter(|entry| !entry.is_dir())
        .count();
    assert_eq!(files, COUNT, "条目数应与文件数一致");

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);
    assert!(!outcome.has_failures());
    assert_eq!(outcome.written, COUNT);
    assert_eq!(
        fs::read(out_dir.join("批量").join("偶数").join("f0000.txt")).expect("read"),
        b"content-0"
    );
    assert_eq!(
        fs::read(out_dir.join("批量").join("奇数").join("f1499.txt")).expect("read"),
        b"content-1499"
    );
}

#[test]
fn deeply_nested_paths_are_extracted_in_full() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("深");
    let mut nested = source.clone();
    for level in 0..12 {
        nested = nested.join(format!("第{level}层"));
    }
    fs::create_dir_all(&nested).expect("mkdir");
    fs::write(nested.join("end.txt"), b"bottom").expect("write");

    let zip_path = temp.path().join("深.zip");
    lumen_archive::create_archive(
        &lumen_archive::CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let out_dir = temp.path().join("out");
    let outcome = extract_all(&zip_path, &out_dir);
    assert!(!outcome.has_failures());

    let mut expected = out_dir.join("深");
    for level in 0..12 {
        expected = expected.join(format!("第{level}层"));
    }
    assert_eq!(fs::read(expected.join("end.txt")).expect("read"), b"bottom");
}
