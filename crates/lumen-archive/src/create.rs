//! ZIP 创建。
//!
//! 安全与一致性（规格 7.3）：
//! - 先写目标目录内的临时文件，完成后原子改名，取消/失败不留半成品；
//! - 条目名使用 `/`，中文按 UTF-8 写入；
//! - 单个文件夹作为根保留，多个条目各以自己的名字作为根，避免解压出一堆散文件。

use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use lumen_core::safety::sanitize;
use lumen_core::{
    CompressionLevel, ErrorCode, LumenError, OverwritePolicy, PurposePreset, Result, TaskProgress,
};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::paths::{to_zip_name, unique_path};
use crate::{cancelled, CancelToken, ProgressSink};

/// 创建 ZIP 的参数。
#[derive(Debug, Clone)]
pub struct CreateZipOptions {
    pub destination: PathBuf,
    pub sources: Vec<PathBuf>,
    pub level: CompressionLevel,
    pub clean_macos_metadata: bool,
    pub overwrite: OverwritePolicy,
}

impl CreateZipOptions {
    pub fn new(destination: impl Into<PathBuf>, sources: Vec<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
            sources,
            level: CompressionLevel::Balanced,
            // 档案层 API 保持历史行为（默认清理）；界面按报告 §5.4 显式传 false，
            // 因此 Windows/Linux 用户默认不会勾选 macOS 专属清理。
            clean_macos_metadata: true,
            overwrite: OverwritePolicy::Ask,
        }
    }

    /// 套用用途预设（规格 6.6.3）：预设决定强度与是否清理 macOS 辅助文件。
    pub fn with_preset(mut self, preset: PurposePreset) -> Self {
        self.level = preset.level();
        self.clean_macos_metadata = preset.clean_macos_metadata();
        self
    }

    pub fn with_level(mut self, level: CompressionLevel) -> Self {
        self.level = level;
        self
    }

    pub fn with_overwrite(mut self, overwrite: OverwritePolicy) -> Self {
        self.overwrite = overwrite;
        self
    }
}

/// 创建结果。
#[derive(Debug, Clone)]
pub struct CreateOutcome {
    pub path: PathBuf,
    pub entries: usize,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

struct PlannedEntry {
    source: PathBuf,
    zip_name: String,
    is_dir: bool,
    size: u64,
    /// 源文件的修改时间（Unix 秒）。ZIP 条目必须带上它，否则读出来永远是 1980（报告 §4.1）。
    modified_unix: Option<i64>,
}

/// 创建 ZIP。
pub fn create_zip(
    options: &CreateZipOptions,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<CreateOutcome> {
    if options.sources.is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "没有可压缩的内容。",
        ));
    }

    validate_destination_name(&options.destination)?;

    let planned = plan_entries(
        &options.sources,
        options.clean_macos_metadata,
        Some(&options.destination),
    )?;
    // 同一路径重复传入、或来源互相包含（父目录 + 其中的文件）会生成同名条目，
    // ZIP 不允许重复名，底层会以 InvalidArchive 失败；这里按条目名去重（QA B4）。
    let mut seen = std::collections::HashSet::with_capacity(planned.len());
    let planned: Vec<PlannedEntry> = planned
        .into_iter()
        .filter(|entry| seen.insert(entry.zip_name.clone()))
        .collect();
    let total_bytes: u64 = planned.iter().map(|entry| entry.size).sum();
    let total_items = planned.len() as u64;

    let destination = resolve_destination(&options.destination, options.overwrite)?;
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&parent).map_err(|err| LumenError::from_io(&err, "无法创建保存位置"))?;
    // 清理同一目录下超过 24 小时的创建残留（LS-10）。
    crate::cleanup::cleanup_stale_artifacts(&parent);

    let temp = temp_archive_builder()
        .tempfile_in(&parent)
        .map_err(|err| LumenError::from_io(&err, "无法创建临时文件"))?;

    let file = temp
        .reopen()
        .map_err(|err| LumenError::from_io(&err, "无法写入临时文件"))?;
    let mut writer = ZipWriter::new(BufWriter::new(file));
    let level = options.level.deflate_level();

    let mut processed_bytes = 0u64;

    for (index, entry) in planned.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }

        let entry_options = || {
            let mut options = SimpleFileOptions::default()
                .compression_method(if entry.is_dir {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                })
                .compression_level(if entry.is_dir { None } else { Some(level) });
            if let Some(time) = entry.modified_unix.and_then(zip_datetime) {
                options = options.last_modified_time(time);
            }
            options
        };

        if entry.is_dir {
            writer
                .add_directory(format!("{}/", entry.zip_name), entry_options())
                .map_err(|err| zip_error("无法写入目录条目", err))?;
        } else {
            writer
                .start_file(entry.zip_name.clone(), entry_options())
                .map_err(|err| zip_error("无法写入文件条目", err))?;
            let mut source = fs::File::open(&entry.source).map_err(|err| {
                LumenError::from_io(&err, format!("无法读取“{}”", entry.source.display()))
            })?;
            let copied = std::io::copy(&mut source, &mut writer)
                .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;
            processed_bytes += copied;
        }

        progress.report(TaskProgress {
            processed_items: index as u64 + 1,
            total_items: Some(total_items),
            processed_bytes,
            total_bytes: Some(total_bytes),
            current_item: Some(entry.zip_name.clone()),
            bytes_per_second: None,
        });
    }

    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let mut buffered = writer
        .finish()
        .map_err(|err| zip_error("完成压缩包失败", err))?;
    buffered
        .flush()
        .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;
    let file = buffered
        .into_inner()
        .map_err(|err| LumenError::from_io(&err.into_error(), "写入压缩包失败"))?;
    file.sync_all()
        .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;
    drop(file);

    commit_archive(temp, &destination, options.overwrite)?;
    let bytes_out = fs::metadata(&destination)
        .map(|meta| meta.len())
        .unwrap_or_default();

    Ok(CreateOutcome {
        path: destination,
        entries: planned.len(),
        bytes_in: total_bytes,
        bytes_out,
    })
}

/// 新建压缩包的临时文件构造器。
///
/// `tempfile` 默认建 0600 的文件，`persist` 之后成品也就只有所有者可读（QA-021）。
/// 这里改成 0666，由内核按 umask 收敛（常见 0644），与常规 `File::create` 一致。
fn temp_archive_builder() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(crate::cleanup::CREATE_PREFIX).suffix(".zip");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder
}

fn validate_destination_name(destination: &Path) -> Result<()> {
    let Some(name) = destination.file_name() else {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请填写压缩包名称。",
        ));
    };
    let name = name.to_string_lossy();
    if name.trim().is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请填写压缩包名称。",
        ));
    }
    sanitize(&name).map_err(|rejection| {
        LumenError::new(
            ErrorCode::CreateInvalidName,
            format!("“{name}”{}，请修改名称。", rejection.reason_zh()),
        )
    })?;
    Ok(())
}

fn resolve_destination(destination: &Path, overwrite: OverwritePolicy) -> Result<PathBuf> {
    if !destination.exists() {
        return Ok(destination.to_path_buf());
    }
    match overwrite {
        OverwritePolicy::Ask => Err(LumenError::new(
            ErrorCode::CreateTargetExists,
            "已存在同名压缩包，请选择替换或保留两者。",
        )),
        OverwritePolicy::Skip => Err(LumenError::new(
            ErrorCode::CreateTargetExists,
            "已存在同名压缩包，本次未创建。",
        )),
        OverwritePolicy::KeepBoth => Ok(unique_path(destination)),
        // 替换不在开始时删除目标：交给最终 [`commit_archive`] 原子替换，
        // 避免「删掉旧包后创建失败」导致用户丢文件（LS-07）。
        OverwritePolicy::Replace => Ok(destination.to_path_buf()),
    }
}

/// 把临时文件落到最终位置。
///
/// 同一文件系统上 `persist`（rename）在 Unix 会原子覆盖；Windows 不允许覆盖已存在文件，
/// 此时用「备份 → 换名 → 删备份」并在失败时回滚，保证任何时刻磁盘上都有一个完整压缩包。
fn commit_archive(
    temp: tempfile::NamedTempFile,
    destination: &Path,
    overwrite: OverwritePolicy,
) -> Result<()> {
    let replace = matches!(overwrite, OverwritePolicy::Replace);
    match temp.persist(destination) {
        Ok(_) => Ok(()),
        Err(err) if replace && destination.exists() => {
            let temp = err.file;
            let backup = unique_path(destination);
            fs::rename(destination, &backup)
                .map_err(|err| LumenError::from_io(&err, "无法替换已有压缩包"))?;
            match temp.persist(destination) {
                Ok(_) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(err) => {
                    let _ = fs::rename(&backup, destination);
                    Err(LumenError::from_io(&err.error, "无法保存压缩包"))
                }
            }
        }
        Err(err) => Err(LumenError::from_io(&err.error, "无法保存压缩包")),
    }
}

fn plan_entries(
    sources: &[PathBuf],
    clean_macos_metadata: bool,
    skip: Option<&Path>,
) -> Result<Vec<PlannedEntry>> {
    let mut planned = Vec::new();

    for source in sources {
        if !source.exists() {
            return Err(LumenError::new(
                ErrorCode::ExtractSourceMissing,
                format!("找不到“{}”。", source.display()),
            ));
        }
        let base = source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        for entry in WalkDir::new(source).follow_links(false) {
            let entry = entry.map_err(|err| {
                let io = err
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("walkdir error"));
                LumenError::from_io(&io, "遍历待压缩内容失败")
            })?;

            if entry.file_type().is_symlink() {
                // v0.1 不打包符号链接：跨平台目标行为不一致，且可能泄漏压缩包外内容。
                continue;
            }
            // 目标 zip 本身可能就在待压缩目录里（另存为到源目录），必须排除，避免自我包含。
            if skip.map(|skip| entry.path() == skip).unwrap_or(false) {
                continue;
            }

            let relative = match entry.path().strip_prefix(&base) {
                Ok(relative) => relative,
                Err(_) => continue,
            };
            let zip_name = to_zip_name(relative);
            if zip_name.is_empty() {
                continue;
            }
            if clean_macos_metadata && is_macos_metadata(&zip_name) {
                continue;
            }
            if sanitize(&zip_name).is_err() {
                continue;
            }

            let is_dir = entry.file_type().is_dir();
            let metadata = entry.metadata().ok();
            let size = if is_dir {
                0
            } else {
                metadata.as_ref().map(|meta| meta.len()).unwrap_or(0)
            };
            let modified_unix = metadata
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|elapsed| elapsed.as_secs() as i64);
            planned.push(PlannedEntry {
                source: entry.path().to_path_buf(),
                zip_name,
                is_dir,
                size,
                modified_unix,
            });
        }
    }

    Ok(planned)
}

fn is_macos_metadata(zip_name: &str) -> bool {
    let trimmed = zip_name.trim_end_matches('/');
    if trimmed == "__MACOSX" || trimmed.starts_with("__MACOSX/") {
        return true;
    }
    let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed);
    matches!(
        leaf,
        ".DS_Store" | "._.DS_Store" | "Thumbs.db" | "desktop.ini"
    )
}

/// Unix 时间 → ZIP 的 DOS 时间（本地日期时间）。
///
/// 文件系统的 mtime 是 UTC 时间戳，而 ZIP 的 DOS 时间按惯例存「本地墙上时间」，
/// 读取端（[`crate::formats::zip`]）也按同一口径解释，因此这里直接用 UTC 分量
/// 写入即可保证「写进去什么、读出来什么」一致（报告 §4.1）。
/// 1980 年之前的时间无法用 DOS 时间表示，返回 `None` 由 zip 使用默认值。
fn zip_datetime(unix: i64) -> Option<zip::DateTime> {
    let (year, month, day, hour, minute, second) = lumen_core::units::utc_parts(unix);
    if !(1980..=2107).contains(&year) {
        return None;
    }
    zip::DateTime::from_date_and_time(
        year as u16,
        month as u8,
        day as u8,
        hour as u8,
        minute as u8,
        second as u8,
    )
    .ok()
}

fn zip_error(context: &'static str, err: zip::result::ZipError) -> LumenError {
    LumenError::new(ErrorCode::AppInternal, context).with_source(err)
}
