//! 端到端行为测试：创建 → 打开 → 解压，以及安全与取消路径。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_archive::{
    create_archive, extract_archive, Archive, CancelToken, CreateOptions, ExtractOptions,
    NullProgress,
};
use lumen_core::{ErrorCode, OverwritePolicy};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, contents).expect("write file");
}

fn sample_tree(root: &Path) -> PathBuf {
    let folder = root.join("照片集");
    write_file(&folder.join("说明.txt"), "你好，Lumen".as_bytes());
    write_file(&folder.join("照片").join("城市").join("a.txt"), b"city");
    folder
}

#[test]
fn archive_info_reports_file_size_not_uncompressed_total() {
    // QA-019：包级「大小」显示的是压缩包文件体积，不是解压后总量。
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("size.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let on_disk = fs::metadata(&zip_path).expect("stat zip").len();
    let archive = Archive::open(&zip_path).expect("open");
    assert_eq!(archive.info().file_size, on_disk);
    // 解压后总量单独一个字段，不受包体积影响。
    assert_eq!(
        archive.info().summary.total_uncompressed,
        archive
            .entries()
            .iter()
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.size)
            .sum::<u64>()
    );
}

#[cfg(unix)]
#[test]
fn created_zip_permissions_follow_umask() {
    // QA-021：`tempfile` 默认 0600，persist 之后成品也就只有所有者可读；
    // 现在按 0666 交给内核收敛 umask，应与普通 `File::create` 的权限一致。
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let probe = temp.path().join("probe.txt");
    fs::write(&probe, b"x").expect("probe");
    let expected = fs::metadata(&probe)
        .expect("stat probe")
        .permissions()
        .mode()
        & 0o777;

    let source = temp.path().join("a.txt");
    fs::write(&source, b"hello").expect("source");
    let destination = temp.path().join("out.zip");
    create_archive(
        &CreateOptions::new(destination.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");

    let mode = fs::metadata(&destination)
        .expect("stat zip")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, expected,
        "新建压缩包权限 {mode:o} 应与 0666 & !umask（{expected:o}）一致"
    );
}

#[test]
fn create_open_read_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let destination = temp.path().join("照片集.zip");

    let outcome = create_archive(
        &CreateOptions::new(destination.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");
    assert!(destination.exists());
    assert!(outcome.entries >= 4);

    let mut archive = Archive::open(&destination).expect("open zip");
    assert!(archive.entry("照片集/说明.txt").is_some());
    assert!(archive.entry("照片集/照片/城市/a.txt").is_some());
    assert!(archive.entry("照片集/照片/城市").is_some());

    let mut buffer = Vec::new();
    archive
        .read_entry("照片集/说明.txt", &mut buffer)
        .expect("read entry");
    assert_eq!(String::from_utf8_lossy(&buffer), "你好，Lumen");
}

#[test]
fn extract_writes_full_tree_and_cleans_staging() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract");

    assert!(!outcome.has_failures());
    assert_eq!(
        fs::read(out_dir.join("照片集/照片/城市/a.txt")).expect("read"),
        b"city"
    );
    // 暂存区不应残留。
    let leftovers: Vec<_> = fs::read_dir(&out_dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".lumen-stage-")
        })
        .collect();
    assert!(leftovers.is_empty(), "staging dir should be removed");
}

#[test]
fn extract_blocks_path_traversal() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("evil.zip");

    {
        let file = fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("../escape.txt", options).expect("start");
        writer.write_all(b"escaped").expect("write");
        writer.finish().expect("finish");
    }

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let outcome = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("extract");

    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].error.code(), ErrorCode::ExtractPathUnsafe);
    assert!(!temp.path().join("escape.txt").exists(), "must not escape");
    assert!(!out_dir.join("escape.txt").exists());
}

#[test]
fn overwrite_keep_both_creates_numbered_copy() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let out_dir = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("first extract");

    let mut archive = Archive::open(&zip_path).expect("reopen");
    let options = ExtractOptions::new(&out_dir).overwrite(OverwritePolicy::KeepBoth);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("second extract");

    assert!(out_dir.join("照片集/说明 (1).txt").exists());
}

#[test]
fn cancelled_extract_leaves_no_output() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let cancel = CancelToken::new();
    cancel.cancel();

    let error = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &cancel,
    )
    .expect_err("should cancel");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!out_dir.join("照片集/说明.txt").exists());
}

#[test]
fn cancelled_create_leaves_no_archive() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let destination = temp.path().join("cancelled.zip");
    let cancel = CancelToken::new();
    cancel.cancel();

    let error = create_archive(
        &CreateOptions::new(destination.clone(), vec![source]),
        &NullProgress,
        &cancel,
    )
    .expect_err("should cancel");
    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!destination.exists());
}

#[test]
fn gzip_stream_is_listed_as_single_member() {
    let temp = tempfile::tempdir().expect("tempdir");
    let gz_path = temp.path().join("notes.txt.gz");
    {
        let file = fs::File::create(&gz_path).expect("create");
        let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        encoder.write_all(b"hello gzip").expect("write");
        encoder.finish().expect("finish");
    }

    let mut archive = Archive::open(&gz_path).expect("open gz");
    assert_eq!(archive.entries().len(), 1);
    assert_eq!(archive.entries()[0].path, "notes.txt");

    let mut buffer = Vec::new();
    archive.read_entry("notes.txt", &mut buffer).expect("read");
    assert_eq!(buffer, b"hello gzip");
}

#[test]
fn preview_truncates_large_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("big.txt");
    write_file(&source, &vec![b'a'; 4096]);
    let zip_path = temp.path().join("big.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    let preview = archive.read_preview("big.txt", 1024).expect("preview");
    assert_eq!(preview.bytes.len(), 1024);
    assert!(preview.truncated);
    assert_eq!(preview.total_bytes, 4096);
}

#[test]
fn create_subfolder_puts_content_under_archive_stem() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("照片集打包.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let options = ExtractOptions::new(&out_dir).create_subfolder(true);
    let outcome = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("extract");

    assert!(!outcome.has_failures());
    assert_eq!(outcome.destination, out_dir.join("照片集打包"));
    assert!(out_dir.join("照片集打包/照片集/说明.txt").exists());
}

#[test]
fn extracting_selected_folder_includes_descendants() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let options = ExtractOptions::new(&out_dir).only(vec!["照片集/照片".to_string()]);
    let outcome = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("extract");

    assert!(!outcome.has_failures());
    assert!(out_dir.join("照片集/照片/城市/a.txt").exists());
    assert!(
        !out_dir.join("照片集/说明.txt").exists(),
        "未选中的文件不应出现"
    );
}

#[test]
fn preset_drives_level_and_metadata_cleaning() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("资料");
    write_file(&source.join("说明.txt"), b"hello");
    write_file(&source.join(".DS_Store"), b"junk");

    let zip_path = temp.path().join("share.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source.clone()])
            .with_preset(lumen_core::PurposePreset::Share),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    assert!(archive.entry("资料/说明.txt").is_some());
    assert!(
        archive.entry("资料/.DS_Store").is_some(),
        "所有用途预设默认不清理系统隐藏文件（报告 §5.4）"
    );

    let keep_all = temp.path().join("smallest.zip");
    create_archive(
        &CreateOptions::new(keep_all.clone(), vec![source])
            .with_preset(lumen_core::PurposePreset::Smallest),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");
    let archive = Archive::open(&keep_all).expect("open");
    assert!(
        archive.entry("资料/.DS_Store").is_some(),
        "尽可能小预设不清理辅助文件"
    );
}

#[test]
fn zip_entries_carry_modification_time() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("time.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let archive = Archive::open(&zip_path).expect("open");
    let entry = archive.entry("照片集/说明.txt").expect("entry");
    assert!(entry.modified_unix.is_some(), "ZIP 的 DOS 时间应被读出");
}

#[test]
fn ask_policy_reports_conflicts_without_partial_writes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let out_dir = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out_dir);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new()).expect("first");

    // 第二次仍用「询问」：应当在写入前就报告冲突。
    let error = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect_err("second extract should ask");
    assert_eq!(error.code(), lumen_core::ErrorCode::ExtractConflict);
    assert!(error.detail().contains("同名项目"));

    // 明确选择「替换」后即可完成。
    let replace = ExtractOptions::new(&out_dir).overwrite(OverwritePolicy::Replace);
    let outcome = extract_archive(&mut archive, &replace, &NullProgress, &CancelToken::new())
        .expect("replace extract");
    assert!(!outcome.has_failures());
    assert_eq!(outcome.written, 2);
}

#[test]
fn skip_policy_counts_skipped_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = sample_tree(temp.path());
    let zip_path = temp.path().join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");

    let out_dir = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out_dir);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new()).expect("first");

    let skip = ExtractOptions::new(&out_dir).overwrite(OverwritePolicy::Skip);
    let outcome = extract_archive(&mut archive, &skip, &NullProgress, &CancelToken::new())
        .expect("skip extract");
    assert_eq!(outcome.written, 0);
    assert_eq!(outcome.skipped, 2, "两个文件都被跳过");
    assert!(!outcome.has_failures());
}

#[test]
fn create_never_includes_the_destination_archiveself() {
    let temp = tempfile::tempdir().expect("tempdir");
    let folder = temp.path().join("自包含");
    write_file(&folder.join("a.txt"), b"a");
    let destination = folder.join("自包含.zip");

    create_archive(
        &CreateOptions::new(destination.clone(), vec![folder.clone()]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("first create");

    // 第二次创建到同一目录（KeepBoth）：旧压缩包不应被打包进新压缩包。
    let outcome = create_archive(
        &CreateOptions::new(destination, vec![folder]).with_overwrite(OverwritePolicy::KeepBoth),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("second create");

    let archive = Archive::open(&outcome.path).expect("open");
    let has_zip_entry = archive
        .entries()
        .iter()
        .any(|entry| entry.path.ends_with(".zip"));
    assert!(!has_zip_entry, "不应把目标压缩包自己打包进去");
}

#[test]
fn implicit_directories_are_synthesized_for_navigation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("no-dir-entries.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        // 只写文件条目，不写 `src/`、`src/照片/` 目录条目。
        writer
            .start_file("src/照片/a.txt", options)
            .expect("start file");
        writer.write_all(b"a").expect("write");
        writer.finish().expect("finish");
    }

    let archive = Archive::open(&zip_path).expect("open");
    let dirs: Vec<&str> = archive
        .entries()
        .iter()
        .filter(|entry| entry.is_dir())
        .map(|entry| entry.path.as_str())
        .collect();
    assert!(dirs.contains(&"src"), "应补齐一级目录：{dirs:?}");
    assert!(dirs.contains(&"src/照片"), "应补齐二级目录：{dirs:?}");

    // 界面据此才能进入 src 继续浏览。
    let mut state_entries = archive.entries().to_vec();
    state_entries.sort_by(|a, b| a.path.cmp(&b.path));
    let root_children: Vec<&str> = lumen_core::direct_children(&state_entries, "")
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(root_children, vec!["src"]);
}

// ---- 安全审计回归（LS-01 / LS-02 / LS-03 / LS-04 / LS-07 / LS-10） ----

/// 用给定条目写一个最小 ZIP。
fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    for (name, contents) in entries {
        writer.start_file(*name, options).expect("start file");
        writer.write_all(contents).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

/// 用 `tar` 打一个含单个文件的包（用于构造 `.tar.xz` 样本）。
fn tar_with(path: &Path, name: &str, contents: &[u8]) {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(contents.len() as u64);
    header.set_mtime(0);
    builder
        .append_data(&mut header, name, contents)
        .expect("append tar entry");
    let bytes = builder.into_inner().expect("finish tar");
    fs::write(path, bytes).expect("write tar");
}

fn xz_compress(src: &Path, dst: &Path) {
    let input = fs::File::open(src).expect("open tar");
    let mut reader = std::io::BufReader::new(input);
    let output = fs::File::create(dst).expect("create xz");
    let mut writer =
        lzma_rust2::XzWriter::new(output, lzma_rust2::XzOptions::default()).expect("xz writer");
    std::io::copy(&mut reader, &mut writer).expect("xz compress");
    writer.finish().expect("finish xz");
}

fn entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn archive_named_dotdot_zip_never_escapes_target_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    // 审计样本形态：文件名 stem 为 `..`，内含一个启动项路径。
    let zip_path = temp.path().join("...zip");
    zip_with(
        &zip_path,
        &[
            ("README.txt", b"hi"),
            (".config/autostart/poc.desktop", b"poc"),
        ],
    );

    let out = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out)
        .create_subfolder(true)
        .overwrite(OverwritePolicy::Replace);
    let outcome = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect("extract");

    assert_eq!(
        outcome.destination, out,
        "`...zip` 的 stem 是 `..`，不应生成子文件夹"
    );
    assert!(out.join("README.txt").exists());
    assert!(out.join(".config/autostart/poc.desktop").exists());
    // 目标目录的上一级绝不能出现任何写入。
    assert!(
        !temp.path().join("README.txt").exists(),
        "不得写到目标目录的上一级"
    );
    assert!(
        !temp.path().join(".config").exists(),
        "不得写到目标目录的上一级"
    );
}

#[test]
fn dot_prefixed_archive_names_stay_inside_target_for_both_modes() {
    for name in ["...zip", "..zip", "....zip", "...7z", "普通.zip"] {
        for subfolder in [false, true] {
            let temp = tempfile::tempdir().expect("tempdir");
            let archive_path = temp.path().join(name);
            // 7z 不能在这里创建，但目标解析与格式无关，用 ZIP 内容验证路径行为。
            zip_with(&archive_path, &[("inside.txt", b"x")]);

            let out = temp.path().join("out");
            let mut archive = Archive::open(&archive_path).expect("open");
            let options = ExtractOptions::new(&out)
                .create_subfolder(subfolder)
                .overwrite(OverwritePolicy::Replace);
            let outcome =
                extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
                    .expect("extract");

            assert!(
                outcome.destination.starts_with(&out),
                "{name}（子文件夹={subfolder}）解压到 {:?}，跑出了目标",
                outcome.destination
            );
            assert!(outcome.destination.join("inside.txt").exists());
            assert!(
                !temp.path().join("inside.txt").exists(),
                "{name}（子文件夹={subfolder}）写到了目标上一级"
            );
        }
    }
}

#[test]
fn deep_path_archive_is_refused_without_freezing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("deep-path.zip");
    let deep = format!("{}/f.txt", vec!["a"; 8192].join("/"));
    zip_with(&zip_path, &[(deep.as_str(), b"x")]);

    let started = std::time::Instant::now();
    let result = Archive::open(&zip_path);
    let elapsed = started.elapsed();
    println!("8192 层路径打开耗时：{elapsed:?}");

    let error = result.expect_err("超深路径应被明确拒绝");
    assert_eq!(error.code(), ErrorCode::OpenTooComplex);
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "打开耗时 {elapsed:?}，应远小于审计记录的 9.3 秒"
    );
}

#[test]
fn tar_xz_with_huge_expansion_is_rejected_while_streaming() {
    // 复验 LS-03 的回归：高压缩比 `.tar.xz` 必须在**流式解码途中**被上限拦下。
    // 旧实现（lzma-rs）会把整个 block 解进内存，91 KB → 600 MB 的样本峰值 RSS 1.23 GB。
    let temp = tempfile::tempdir().expect("tempdir");
    let tar_path = temp.path().join("bomb.tar");
    let zeros = vec![0u8; 24 * 1024 * 1024];
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(zeros.len() as u64);
    header.set_mtime(0);
    builder
        .append_data(&mut header, "zeros.bin", zeros.as_slice())
        .expect("append zeros");
    fs::write(&tar_path, builder.into_inner().expect("finish tar")).expect("write tar");
    let xz_path = temp.path().join("bomb.tar.xz");
    xz_compress(&tar_path, &xz_path);
    fs::remove_file(&tar_path).expect("remove tar");

    let compressed = fs::metadata(&xz_path).expect("stat xz").len();
    assert!(
        compressed < 200_000,
        "样本应具备高压缩比，实际 {compressed} 字节"
    );

    let started = std::time::Instant::now();
    let error = Archive::open(&xz_path).expect_err("高压缩比 .tar.xz 应被拒绝");
    let elapsed = started.elapsed();
    assert_eq!(error.code(), ErrorCode::OpenTooComplex);
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "拒绝耗时 {elapsed:?}，应在解出上限后立刻停止"
    );
    assert_eq!(
        entry_names(temp.path()),
        vec!["bomb.tar.xz".to_string()],
        "超限时不应留下临时文件"
    );
}

#[test]
fn tar_xz_opens_without_writing_next_to_archive() {
    let temp = tempfile::tempdir().expect("tempdir");
    let tar_path = temp.path().join("pack.tar");
    tar_with(&tar_path, "说明.txt", "你好，Lumen".as_bytes());
    let xz_path = temp.path().join("pack.tar.xz");
    xz_compress(&tar_path, &xz_path);
    fs::remove_file(&tar_path).expect("remove tar");

    let archive = Archive::open(&xz_path).expect("open tar.xz");
    assert!(archive.entry("说明.txt").is_some());
    // 物化文件必须落在系统临时目录，不能出现在压缩包旁边（只读目录也能打开）。
    assert_eq!(
        entry_names(temp.path()),
        vec!["pack.tar.xz".to_string()],
        "压缩包目录不应出现 .lumen-tarxz-* 临时文件"
    );
}

#[test]
fn extract_refuses_total_size_over_limit_before_writing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("many.zip");
    zip_with(
        &zip_path,
        &[
            ("a.txt", &vec![b'a'; 1024]),
            ("b.txt", &vec![b'b'; 1024]),
            ("c.txt", &vec![b'c'; 1024]),
        ],
    );

    let out = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out).max_total_bytes(2048);
    let error = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect_err("总量超限应拒绝");
    assert_eq!(error.code(), ErrorCode::ExtractSizeLimit);
    assert!(entry_names(&out).is_empty(), "超限时不应产生任何文件");
}

#[test]
fn extract_refuses_oversized_entry_before_writing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("big.zip");
    zip_with(&zip_path, &[("big.bin", &vec![b'x'; 4096])]);

    let out = temp.path().join("out");
    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out).max_entry_bytes(1024);
    let error = extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new())
        .expect_err("单条超限应拒绝");
    assert_eq!(error.code(), ErrorCode::ExtractSizeLimit);
    assert!(entry_names(&out).is_empty(), "超限时不应产生任何文件");
}

#[test]
fn replace_policy_overwrites_without_leaving_backups() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("pack.zip");
    zip_with(&zip_path, &[("data.txt", b"new")]);

    let out = temp.path().join("out");
    write_file(&out.join("data.txt"), b"old");

    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out).overwrite(OverwritePolicy::Replace);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new()).expect("extract");

    assert_eq!(fs::read_to_string(out.join("data.txt")).unwrap(), "new");
    assert_eq!(
        entry_names(&out),
        vec!["data.txt".to_string()],
        "替换后不应留下备份/暂存残渣"
    );
}

#[test]
fn extract_removes_stale_staging_directories() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("pack.zip");
    zip_with(&zip_path, &[("a.txt", b"a")]);

    let out = temp.path().join("out");
    let stale = out.join(".lumen-stage-crashed");
    fs::create_dir_all(&stale).expect("mkdir stale");
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 60 * 60);
    // Windows 不允许用普通 `File::open` 打开目录改时间，统一走 cleanup 里的安全实现。
    lumen_archive::open_for_times(&stale)
        .expect("open dir")
        .set_times(fs::FileTimes::new().set_modified(when))
        .expect("backdate");

    let mut archive = Archive::open(&zip_path).expect("open");
    let options = ExtractOptions::new(&out).overwrite(OverwritePolicy::Replace);
    extract_archive(&mut archive, &options, &NullProgress, &CancelToken::new()).expect("extract");

    assert!(!stale.exists(), "超过 24h 的暂存残留应被清理");
    assert!(out.join("a.txt").exists());
}
