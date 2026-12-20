//! QA 回归：取消、失败与中断清理（规格 3.2 EX-07 / QA-02，ADR-0005）。
//!
//! 开发方已有「开始前就取消」的用例；这里补的是「执行到一半取消」与
//! 「中途失败」两条路径，验证目标目录零残留、暂存目录不泄漏。

use std::fs;
use std::path::{Path, PathBuf};

use lumen_archive::{
    create_archive, extract_archive, Archive, CancelToken, CreateOptions, ExtractOptions,
    NullProgress,
};
use lumen_core::{ErrorCode, TaskProgress};

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, contents).expect("write");
}

fn sample_zip(root: &Path) -> PathBuf {
    let source = root.join("资料");
    for index in 0..5 {
        write_file(
            &source.join(format!("f{index}.txt")),
            format!("content-{index}").as_bytes(),
        );
    }
    let zip_path = root.join("pack.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create zip");
    zip_path
}

fn staging_leftovers(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with(".lumen-stage-") || name.starts_with(".lumen-create-")
                })
                .unwrap_or(false)
        })
        .collect()
}

#[test]
fn cancel_mid_extract_leaves_destination_empty() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let mut archive = Archive::open(&zip_path).expect("open");
    let out_dir = temp.path().join("out");
    let cancel = CancelToken::new();

    // 处理完第一个条目后立刻取消，模拟用户在进度条上点「取消」。
    let sink = |progress: TaskProgress| {
        if progress.processed_items >= 1 {
            cancel.cancel();
        }
    };

    let error = extract_archive(&mut archive, &ExtractOptions::new(&out_dir), &sink, &cancel)
        .expect_err("中途取消应返回 TASK-01");

    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(
        staging_leftovers(&out_dir).is_empty(),
        "暂存目录应被清理：{:?}",
        staging_leftovers(&out_dir)
    );
    assert!(!out_dir.join("资料").exists(), "取消后不应留下半成品目录");
}

#[test]
fn cancel_mid_create_leaves_no_archive_or_temp_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("素材");
    for index in 0..5 {
        write_file(
            &source.join(format!("f{index}.txt")),
            format!("content-{index}").as_bytes(),
        );
    }
    let destination = temp.path().join("素材.zip");
    let cancel = CancelToken::new();
    let sink = |progress: TaskProgress| {
        if progress.processed_items >= 1 {
            cancel.cancel();
        }
    };

    let error = create_archive(
        &CreateOptions::new(destination.clone(), vec![source]),
        &sink,
        &cancel,
    )
    .expect_err("中途取消应返回 TASK-01");

    assert_eq!(error.code(), ErrorCode::TaskCancelled);
    assert!(!destination.exists(), "取消后不应留下压缩包");
    assert!(
        staging_leftovers(temp.path()).is_empty(),
        "临时 zip 应被清理：{:?}",
        staging_leftovers(temp.path())
    );
}

#[cfg(unix)]
#[test]
fn unwritable_destination_reports_permission_error() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());

    let out_dir = temp.path().join("readonly");
    fs::create_dir_all(&out_dir).expect("mkdir");
    let mut perms = fs::metadata(&out_dir).expect("meta").permissions();
    perms.set_mode(0o555);
    fs::set_permissions(&out_dir, perms).expect("chmod");

    let mut archive = Archive::open(&zip_path).expect("open");
    let result = extract_archive(
        &mut archive,
        &ExtractOptions::new(&out_dir),
        &NullProgress,
        &CancelToken::new(),
    );

    // 恢复权限，保证 TempDir 能清理。
    let mut perms = fs::metadata(&out_dir).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&out_dir, perms).expect("chmod back");

    let error = result.expect_err("只读目录不应解压成功");
    assert!(
        matches!(
            error.code(),
            ErrorCode::ExtractPermissionDenied | ErrorCode::AppInternal
        ),
        "应为权限类错误，实际：{:?}",
        error.code()
    );
}

#[test]
fn single_bad_entry_does_not_abort_the_rest_and_cleans_staging() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = temp.path().join("mixed.zip");
    {
        let file = fs::File::create(&zip_path).expect("create");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("ok.txt", options).expect("start ok");
        std::io::Write::write_all(&mut writer, b"ok").expect("write ok");
        // 单级名称超过 255 字符：sanitize 会拒绝，但不应影响其他条目。
        let long_name = format!("{}.txt", "a".repeat(300));
        writer.start_file(long_name, options).expect("start bad");
        std::io::Write::write_all(&mut writer, b"bad").expect("write bad");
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
    .expect("整体流程应返回汇总");

    assert_eq!(outcome.failed.len(), 1, "过长名称应被单独拦截");
    assert_eq!(outcome.failed[0].error.code(), ErrorCode::ExtractPathUnsafe);
    assert_eq!(fs::read(out_dir.join("ok.txt")).expect("read"), b"ok");
    assert!(
        staging_leftovers(&out_dir).is_empty(),
        "失败条目不应留下暂存目录"
    );
}

#[test]
fn cancelled_flag_is_visible_across_clones() {
    let token = CancelToken::new();
    let clone = token.clone();
    assert!(!clone.is_cancelled());
    token.cancel();
    assert!(clone.is_cancelled(), "取消状态必须跨克隆可见");
}

/// 全部成功时不应出现「已解压 N 个」与实际文件数不一致。
#[test]
fn written_count_matches_extracted_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = sample_zip(temp.path());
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
    assert_eq!(outcome.skipped, 0);
    let files: Vec<_> = fs::read_dir(out_dir.join("资料"))
        .expect("read")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(outcome.written, files.len());
}
