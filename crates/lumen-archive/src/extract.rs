//! 解压执行器：暂存 → 校验 → 提交。
//!
//! 安全语义（规格 10.2 / QA-01..03）：
//! 1. 每个条目先经 [`sanitize_entry_path`] 归一化，`..`、绝对路径、符号链接一律拦截；
//! 2. 全部内容先写进**目标目录内的私有暂存区**（同盘、随机名），不直接写目标；
//! 3. 全部写完后才逐项 `rename` 提交，取消/失败时暂存区整体丢弃，目标目录不出现半成品；
//! 4. 提交前再次确认父目录真实路径位于目标根内，防住「预置符号链接目录」的逃逸；
//! 5. 最终根目录不来自压缩包文件名本身的可疑片段（LS-01），并在 canonicalize 后复核；
//! 6. 解压总量 / 单条体积 / 膨胀比都有上限，且单条写入过程中可取消（LS-04）。
//!
//! 已知限制：提交阶段如果磁盘在移动一半时写满，已提交的文件不会回滚（回滚日志排到 v0.2）。

use std::collections::HashMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use lumen_core::{
    is_descendant, sanitize_entry_path, units, EntryKind, ErrorCode, LumenError, OverwritePolicy,
    Result, TaskProgress,
};

use crate::paths;
use crate::{cancelled, cleanup, Archive, CancelToken, ProgressSink};

/// 一次解压允许的输出总量上限（32 GiB）：兜住「没有声明总量」的格式。
pub const MAX_TOTAL_OUTPUT: u64 = 32 * 1024 * 1024 * 1024;
/// 单个条目允许的输出上限（8 GiB）。
pub const MAX_ENTRY_OUTPUT: u64 = 8 * 1024 * 1024 * 1024;
/// 输出总量相对压缩包大小的比例上限（压缩炸弹防护）。
pub const MAX_OUTPUT_RATIO: u64 = 200;
/// 比例上限的分母下限（1 MiB）：避免极小的压缩包把正常内容误判成炸弹。
pub const RATIO_BASE_FLOOR: u64 = 1024 * 1024;

/// 解压参数（对应「解压选项」面板）。
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub destination: PathBuf,
    /// 是否在目标下再建一层以压缩包命名的子文件夹。
    ///
    /// 默认关闭：是否开启由界面按规格 6.7 的「智能默认」决定
    /// （压缩包根目录只有一个文件夹时不建，否则建）。
    pub create_subfolder: bool,
    pub overwrite: OverwritePolicy,
    /// `Some` 时只解压这些包内路径（保留相对结构）；选中文件夹会自动包含其下全部后代。
    pub only: Option<Vec<String>>,
    /// 逐项冲突处理（包内路径 → 策略）。
    ///
    /// 「询问」不再是一句红字报错：界面先找出冲突项，让用户逐项选择，
    /// 再把结果放进这里；为空表示沿用 [`Self::overwrite`]（报告 §3.6）。
    pub conflict_policies: HashMap<String, OverwritePolicy>,
    pub preserve_timestamps: bool,
    /// 输出总量上限覆盖（`None` 用 [`MAX_TOTAL_OUTPUT`] 与比例上限的较小者）。
    pub max_total_bytes: Option<u64>,
    /// 单条输出上限覆盖（`None` 用 [`MAX_ENTRY_OUTPUT`]）。
    pub max_entry_bytes: Option<u64>,
    /// 膨胀比上限覆盖（`None` 用 [`MAX_OUTPUT_RATIO`]）。
    pub max_ratio: Option<u64>,
}

impl ExtractOptions {
    pub fn new(destination: impl Into<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
            create_subfolder: false,
            overwrite: OverwritePolicy::Ask,
            only: None,
            conflict_policies: HashMap::new(),
            preserve_timestamps: true,
            max_total_bytes: None,
            max_entry_bytes: None,
            max_ratio: None,
        }
    }

    pub fn only(mut self, paths: Vec<String>) -> Self {
        self.only = Some(paths);
        self
    }

    pub fn overwrite(mut self, policy: OverwritePolicy) -> Self {
        self.overwrite = policy;
        self
    }

    /// 逐项冲突处理（键为包内路径，`/` 分隔）。
    pub fn with_conflict_policies(mut self, policies: HashMap<String, OverwritePolicy>) -> Self {
        self.conflict_policies = policies;
        self
    }

    pub fn create_subfolder(mut self, enabled: bool) -> Self {
        self.create_subfolder = enabled;
        self
    }

    pub fn max_total_bytes(mut self, limit: u64) -> Self {
        self.max_total_bytes = Some(limit);
        self
    }

    pub fn max_entry_bytes(mut self, limit: u64) -> Self {
        self.max_entry_bytes = Some(limit);
        self
    }

    pub fn max_ratio(mut self, ratio: u64) -> Self {
        self.max_ratio = Some(ratio);
        self
    }

    /// 本次解压的输出总量上限：绝对上限与「压缩包大小 × 比例」取较小者。
    pub fn total_limit(&self, archive_bytes: u64) -> u64 {
        let ratio = self.max_ratio.unwrap_or(MAX_OUTPUT_RATIO).max(1);
        let ratio_limit = archive_bytes.max(RATIO_BASE_FLOOR).saturating_mul(ratio);
        ratio_limit.min(self.max_total_bytes.unwrap_or(MAX_TOTAL_OUTPUT))
    }

    /// 单条输出上限。
    pub fn entry_limit(&self) -> u64 {
        self.max_entry_bytes.unwrap_or(MAX_ENTRY_OUTPUT)
    }
}

/// 单个条目失败记录（用于「部分失败」汇总）。
#[derive(Debug)]
pub struct FailedEntry {
    pub path: String,
    pub error: LumenError,
}

/// 解压结果汇总。
#[derive(Debug)]
pub struct ExtractOutcome {
    pub destination: PathBuf,
    pub written: usize,
    pub skipped: usize,
    pub failed: Vec<FailedEntry>,
}

impl ExtractOutcome {
    pub fn has_failures(&self) -> bool {
        !self.failed.is_empty()
    }
}

/// 执行解压。
pub fn extract_archive(
    archive: &mut Archive,
    options: &ExtractOptions,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<ExtractOutcome> {
    // 用户选择的目标目录先建出来，并作为「安全边界」的真实路径基准。
    fs::create_dir_all(&options.destination).map_err(|err| {
        LumenError::from_io(
            &err,
            format!("无法创建目标文件夹“{}”", options.destination.display()),
        )
    })?;
    let base_root = fs::canonicalize(&options.destination).map_err(|err| {
        LumenError::from_io(
            &err,
            format!("无法访问目标文件夹“{}”", options.destination.display()),
        )
    })?;

    let destination = resolve_destination(archive.path(), options)?;
    fs::create_dir_all(&destination).map_err(|err| {
        LumenError::from_io(
            &err,
            format!("无法创建目标文件夹“{}”", destination.display()),
        )
    })?;
    let destination_root = fs::canonicalize(&destination).map_err(|err| {
        LumenError::from_io(
            &err,
            format!("无法访问目标文件夹“{}”", destination.display()),
        )
    })?;
    // 纵深防御（LS-01）：真实路径必须仍在用户选择的目标之内。
    if !destination_root.starts_with(&base_root) {
        return Err(LumenError::new(
            ErrorCode::ExtractPathUnsafe,
            "解压目标指向所选文件夹之外，为安全起见已阻止。",
        ));
    }

    // 清理同一目标目录下超过 24 小时的崩溃残留（LS-10）。
    cleanup::cleanup_stale_artifacts(&destination_root);

    let selected: Vec<SelectedEntry> = archive
        .entries()
        .iter()
        .filter(|entry| match &options.only {
            None => true,
            // 选中所属文件夹时自动带上其下全部后代，符合「解压所选」的直觉。
            Some(only) => only
                .iter()
                .any(|path| path == &entry.path || is_descendant(&entry.path, path)),
        })
        .map(|entry| SelectedEntry {
            path: entry.path.clone(),
            kind: entry.kind,
            size: entry.size,
            modified_unix: entry.modified_unix,
        })
        .collect();

    // 「询问」策略下先做冲突预检：一次性把冲突数量报给界面，由用户选择
    // 替换 / 保留两者 / 跳过，避免写一半再停下。若界面已经逐项收集过策略，
    // 则不再拦截（报告 §3.6）。
    if options.overwrite == OverwritePolicy::Ask && options.conflict_policies.is_empty() {
        let conflicts = selected
            .iter()
            .filter_map(|entry| sanitize_entry_path(&entry.path).ok())
            .filter(|relative| destination.join(relative).exists())
            .count();
        if conflicts > 0 {
            return Err(LumenError::new(
                ErrorCode::ExtractConflict,
                format!(
                    "目标位置已有 {conflicts} 个同名项目，请选择「替换」「保留两者」或「跳过」后重试。"
                ),
            ));
        }
    }

    // 解压前先按声明体积判定上限（LS-04）：超限直接拒绝，不产生任何写入。
    let archive_bytes = fs::metadata(archive.path())
        .map(|meta| meta.len())
        .unwrap_or(0);
    let total_limit = options.total_limit(archive_bytes);
    let entry_limit = options.entry_limit();
    let declared_bytes: u64 = selected
        .iter()
        .filter(|entry| !matches!(entry.kind, EntryKind::Directory))
        .map(|entry| entry.size)
        .sum();
    if declared_bytes > total_limit {
        return Err(LumenError::new(
            ErrorCode::ExtractSizeLimit,
            format!(
                "解压后约 {}，超过本次允许的 {}；已停止，未写入任何内容。",
                units::format_bytes(declared_bytes),
                units::format_bytes(total_limit)
            ),
        ));
    }
    if let Some(oversized) = selected
        .iter()
        .find(|entry| entry.size > entry_limit && !matches!(entry.kind, EntryKind::Directory))
    {
        return Err(LumenError::new(
            ErrorCode::ExtractSizeLimit,
            format!(
                "“{}”约 {}，超过单条上限 {}；已停止，未写入任何内容。",
                oversized.path,
                units::format_bytes(oversized.size),
                units::format_bytes(entry_limit)
            ),
        ));
    }

    let total_items = selected.len() as u64;
    let total_bytes = declared_bytes;

    // 暂存区放在目标目录内，保证与目标同盘，`rename` 才是原子的。
    // 放在上限预检之后创建，超限被拒绝时目标目录保持原样。
    let staging = tempfile::Builder::new()
        .prefix(cleanup::STAGE_PREFIX)
        .tempdir_in(&destination_root)
        .map_err(|err| LumenError::from_io(&err, "无法创建暂存目录"))?;

    let mut outcome = ExtractOutcome {
        destination: destination.clone(),
        written: 0,
        skipped: 0,
        failed: Vec::new(),
    };
    let mut processed_items = 0u64;
    let mut processed_bytes = 0u64;

    for entry in &selected {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let entry_path = &entry.path;

        let relative = match sanitize_entry_path(entry_path) {
            Ok(path) => path,
            Err(error) => {
                outcome.failed.push(FailedEntry {
                    path: entry_path.clone(),
                    error,
                });
                continue;
            }
        };
        let staged_path = staging.path().join(&relative);

        match entry.kind {
            EntryKind::Directory => {
                if let Err(error) = fs::create_dir_all(&staged_path)
                    .map_err(|err| LumenError::from_io(&err, "无法创建文件夹"))
                {
                    outcome.failed.push(FailedEntry {
                        path: entry_path.clone(),
                        error,
                    });
                }
            }
            EntryKind::Symlink => {
                outcome.failed.push(FailedEntry {
                    path: entry_path.clone(),
                    error: LumenError::new(
                        ErrorCode::ExtractPathUnsafe,
                        "符号链接条目不会解压，避免指向压缩包外部。",
                    ),
                });
            }
            _ => match write_staged_file(
                archive,
                entry_path,
                &staged_path,
                options
                    .preserve_timestamps
                    .then_some(entry.modified_unix)
                    .flatten(),
                &WriteBudget {
                    cancel,
                    entry_limit,
                    total_limit,
                    total_before: processed_bytes,
                },
            ) {
                Ok(bytes) => {
                    outcome.written += 1;
                    processed_bytes += bytes;
                }
                Err(error) => {
                    let _ = fs::remove_file(&staged_path);
                    // 取消与上限是「整体中止」，不当作单条失败继续往下跑。
                    if matches!(
                        error.code(),
                        ErrorCode::TaskCancelled | ErrorCode::ExtractSizeLimit
                    ) {
                        return Err(error);
                    }
                    outcome.failed.push(FailedEntry {
                        path: entry_path.clone(),
                        error,
                    });
                }
            },
        }

        processed_items += 1;
        progress.report(TaskProgress {
            processed_items,
            total_items: Some(total_items),
            processed_bytes,
            total_bytes: Some(total_bytes),
            current_item: Some(entry_path.clone()),
            bytes_per_second: None,
        });
    }

    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    commit_staging(staging.path(), &destination_root, options, &mut outcome)?;
    Ok(outcome)
}

/// 最终落盘根目录：开启「建子文件夹」时追加压缩包同名文件夹。
///
/// 安全（LS-01）：子文件夹名必须是单一普通名称，且不是 `"."` / `".."` / 纯点号。
/// `...zip` 的 `file_stem()` 是 `..`，旧实现直接拼进路径，导致写入目标目录的上一级。
/// 名字不可用时保守回退为「不建子文件夹」，绝不拼出可疑路径。
pub fn resolve_destination(archive_path: &Path, options: &ExtractOptions) -> Result<PathBuf> {
    if !options.create_subfolder {
        return Ok(options.destination.clone());
    }
    let Some(name) = safe_subfolder_name(archive_path) else {
        return Ok(options.destination.clone());
    };
    let candidate = options.destination.join(&name);
    // 纵深防御：即使上面的判定被改坏，也不允许拼出目标之外的路径。
    if !candidate.starts_with(&options.destination)
        || !matches!(
            Path::new(&name).components().collect::<Vec<_>>().as_slice(),
            [std::path::Component::Normal(_)]
        )
    {
        return Err(LumenError::new(
            ErrorCode::ExtractPathUnsafe,
            "无法根据压缩包名生成子文件夹，为安全起见已阻止。",
        ));
    }
    Ok(candidate)
}

/// 由压缩包文件名推导「同名子文件夹」名称；不可用时返回 `None`。
fn safe_subfolder_name(archive_path: &Path) -> Option<String> {
    let stem = archive_path.file_stem()?.to_string_lossy().into_owned();
    // `""`、`.`、`..`、`...`、`....` 一律视为不可用（Windows 也不接受纯点号名称）；
    // 隐藏文件风格的名字（`.zip`）同样不拿来建目录，避免生成隐藏子文件夹。
    if stem.is_empty() || stem.starts_with('.') {
        return None;
    }
    if stem.contains(['/', '\\']) {
        return None;
    }
    lumen_core::safety::sanitize(&stem).ok()?;
    Some(stem)
}

struct SelectedEntry {
    path: String,
    kind: EntryKind,
    size: u64,
    modified_unix: Option<i64>,
}

/// 单条写入的预算：上限、已写字节与取消令牌。
struct WriteBudget<'a> {
    cancel: &'a CancelToken,
    entry_limit: u64,
    total_limit: u64,
    total_before: u64,
}

fn write_staged_file(
    archive: &mut Archive,
    entry_path: &str,
    staged_path: &Path,
    modified_unix: Option<i64>,
    budget: &WriteBudget<'_>,
) -> Result<u64> {
    if let Some(parent) = staged_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| LumenError::from_io(&err, "无法创建目标文件夹"))?;
    }
    let file = fs::File::create(staged_path)
        .map_err(|err| LumenError::from_io(&err, "无法创建临时文件"))?;

    // 写入过程中同时做三件事：统计字节、检查单条/总量上限、响应取消（LS-04）。
    let mut writer = EntryWriter {
        inner: BufWriter::new(file),
        cancel: budget.cancel,
        written: 0,
        entry_limit: budget.entry_limit,
        total_before: budget.total_before,
        total_limit: budget.total_limit,
        exceeded: false,
        cancelled_mid: false,
    };
    let result = archive.read_entry(entry_path, &mut writer);
    let EntryWriter {
        mut inner,
        written,
        exceeded,
        cancelled_mid,
        ..
    } = writer;

    if let Err(err) = inner.flush() {
        return Err(LumenError::from_io(&err, "写入临时文件失败"));
    }
    let file = inner
        .into_inner()
        .map_err(|err| LumenError::from_io(&err.into_error(), "写入临时文件失败"))?;

    if cancelled_mid {
        return Err(cancelled());
    }
    if exceeded {
        return Err(LumenError::new(
            ErrorCode::ExtractSizeLimit,
            format!("“{entry_path}”解压后超过安全上限，已停止；可只解压其中一部分。"),
        ));
    }
    result?;

    if let Some(seconds) = modified_unix.filter(|seconds| *seconds > 0) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds as u64);
        let times = fs::FileTimes::new().set_modified(time);
        // 时间戳只是锦上添花：个别文件系统不支持时不应让解压失败。
        let _ = file.set_times(times);
    }
    Ok(written)
}

/// 负责字节统计与上限/取消判定的写入包装。
struct EntryWriter<'a, W: Write> {
    inner: W,
    cancel: &'a CancelToken,
    written: u64,
    entry_limit: u64,
    total_before: u64,
    total_limit: u64,
    exceeded: bool,
    cancelled_mid: bool,
}

impl<W: Write> Write for EntryWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            self.cancelled_mid = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "任务已取消",
            ));
        }
        let incoming = buf.len() as u64;
        if self.written.saturating_add(incoming) > self.entry_limit
            || self
                .total_before
                .saturating_add(self.written)
                .saturating_add(incoming)
                > self.total_limit
        {
            self.exceeded = true;
            return Err(std::io::Error::other("解压输出超过安全上限"));
        }
        let written = self.inner.write(buf)?;
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// 把落盘相对路径转回包内路径（`/` 分隔），用于匹配逐项冲突策略。
pub fn relative_zip_path(relative: &Path) -> String {
    let mut out = String::new();
    for component in relative.components() {
        if let std::path::Component::Normal(part) = component {
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&part.to_string_lossy());
        }
    }
    out
}

/// 找出「按当前参数会与目标位置同名」的条目（包内路径）。
///
/// 界面用它实现「询问」的逐项选择；这里只读 `exists()`，不写任何东西。
pub fn find_conflicts(archive: &Archive, options: &ExtractOptions) -> Vec<String> {
    let Ok(destination) = resolve_destination(archive.path(), options) else {
        return Vec::new();
    };
    archive
        .entries()
        .iter()
        .filter(|entry| match &options.only {
            None => true,
            Some(only) => only
                .iter()
                .any(|path| path == &entry.path || is_descendant(&entry.path, path)),
        })
        .filter(|entry| matches!(entry.kind, EntryKind::File | EntryKind::Directory))
        .filter_map(|entry| {
            let relative = sanitize_entry_path(&entry.path).ok()?;
            destination
                .join(relative)
                .exists()
                .then(|| entry.path.clone())
        })
        .collect()
}

/// 把暂存区内容提交到最终位置。
fn commit_staging(
    staging: &Path,
    destination_root: &Path,
    options: &ExtractOptions,
    outcome: &mut ExtractOutcome,
) -> Result<()> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(staging).min_depth(1) {
        let entry = entry.map_err(|err| {
            let io = err
                .into_io_error()
                .unwrap_or_else(|| std::io::Error::other("walkdir error"));
            LumenError::new(ErrorCode::AppInternal, "遍历暂存目录失败").with_source(io)
        })?;
        if entry.file_type().is_file() {
            files.push(entry.into_path());
        } else if entry.file_type().is_dir() {
            let relative = entry
                .path()
                .strip_prefix(staging)
                .unwrap_or(entry.path())
                .to_path_buf();
            let target = destination_root.join(&relative);
            ensure_safe_parent(destination_root, &target)?;
            fs::create_dir_all(&target)
                .map_err(|err| LumenError::from_io(&err, "无法创建目标文件夹"))?;
        }
    }

    for staged in files {
        let relative = staged
            .strip_prefix(staging)
            .map_err(|_| LumenError::new(ErrorCode::AppInternal, "暂存路径异常"))?
            .to_path_buf();
        let target = destination_root.join(&relative);

        if target.exists() {
            // 逐项策略优先（「询问」收集到的选择），否则用整体策略（报告 §3.6）。
            let policy = options
                .conflict_policies
                .get(&relative_zip_path(&relative))
                .copied()
                .unwrap_or(options.overwrite);
            match policy {
                OverwritePolicy::Skip => {
                    // `written` 在暂存阶段已 +1；被跳过时回退，保证「已解压 N 个」准确。
                    outcome.written = outcome.written.saturating_sub(1);
                    outcome.skipped += 1;
                    continue;
                }
                OverwritePolicy::Replace => {
                    // 目标同名项是文件夹：不能把文件「替换」成目录，保留原目录并记为失败项，
                    // 否则旧实现/备份回退会把整个文件夹改名搬走（QA 冲突用例）。
                    if target.is_dir() {
                        outcome.written = outcome.written.saturating_sub(1);
                        outcome.failed.push(FailedEntry {
                            path: relative.to_string_lossy().into_owned(),
                            error: LumenError::new(
                                ErrorCode::ExtractConflict,
                                "目标位置已存在同名文件夹，无法替换为文件。",
                            ),
                        });
                        continue;
                    }
                    // 不再「先删后 rename」：同盘 rename 在 Unix 上是原子替换，
                    // Windows 不支持覆盖时退化为「备份 → 换名 → 删备份」，失败会回滚（LS-07）。
                    ensure_safe_parent(destination_root, &target)?;
                    replace_file(&staged, &target)?;
                    continue;
                }
                OverwritePolicy::KeepBoth => {
                    // 用硬链接「不覆盖」地占位，缩小 `exists()`→`rename` 的竞态窗口（LS-07）。
                    match keep_both_move(&staged, &target) {
                        Ok(_) => continue,
                        Err(error) => return Err(error),
                    }
                }
                OverwritePolicy::Ask => {
                    // 预检已拦截「询问」，走到这里说明预检之后目标被抢占，按跳过处理。
                    outcome.written = outcome.written.saturating_sub(1);
                    outcome.skipped += 1;
                    continue;
                }
            }
        }

        ensure_safe_parent(destination_root, &target)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| LumenError::from_io(&err, "无法创建目标文件夹"))?;
        }
        move_file(&staged, &target)?;
    }

    Ok(())
}

/// 确认目标文件的父目录真实路径没有跑出目标根（防止预置符号链接目录）。
fn ensure_safe_parent(destination_root: &Path, target: &Path) -> Result<()> {
    let parent = target.parent().unwrap_or(destination_root);
    fs::create_dir_all(parent).map_err(|err| LumenError::from_io(&err, "无法创建目标文件夹"))?;
    let real_parent =
        fs::canonicalize(parent).map_err(|err| LumenError::from_io(&err, "无法校验目标路径"))?;
    if !real_parent.starts_with(destination_root) {
        return Err(LumenError::new(
            ErrorCode::ExtractPathUnsafe,
            "目标路径指向压缩包外部，已阻止写入。",
        ));
    }
    Ok(())
}

/// 原子替换：优先直接 `rename`（Unix 会覆盖），失败时用备份中转并在失败时回滚。
fn replace_file(staged: &Path, target: &Path) -> Result<()> {
    if fs::rename(staged, target).is_ok() {
        return Ok(());
    }

    let backup = paths::unique_path(target);
    fs::rename(target, &backup)
        .map_err(|err| LumenError::from_io(&err, format!("无法替换“{}”", target.display())))?;
    match fs::rename(staged, target) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(err) => {
            // 回滚：把原文件放回原处，避免「替换失败还丢文件」。
            let _ = fs::rename(&backup, target);
            Err(LumenError::from_io(
                &err,
                format!("无法替换“{}”", target.display()),
            ))
        }
    }
}

/// 保留两者：用硬链接占位（目标已存在则失败而不是覆盖），不支持时回退到 rename。
fn keep_both_move(staged: &Path, target: &Path) -> Result<PathBuf> {
    let mut candidate = paths::unique_path(target);
    for _ in 0..8 {
        match fs::hard_link(staged, &candidate) {
            Ok(()) => {
                let _ = fs::remove_file(staged);
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                candidate = paths::unique_path(target);
            }
            Err(_) => break,
        }
    }

    let candidate = paths::unique_path(target);
    move_file(staged, &candidate)?;
    Ok(candidate)
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            // 跨盘/权限差异时的兜底：复制后删除。
            fs::copy(from, to).map_err(|err| LumenError::from_io(&err, "写入目标文件失败"))?;
            fs::remove_file(from).map_err(|err| LumenError::from_io(&err, "清理暂存文件失败"))?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options_in(dir: &Path) -> ExtractOptions {
        ExtractOptions::new(dir)
    }

    #[test]
    fn destination_subfolder_is_rejected_for_dot_names() {
        for name in ["...zip", "....zip", "..zip", ".zip"] {
            let options = options_in(Path::new("/tmp/out")).create_subfolder(true);
            let resolved =
                resolve_destination(&PathBuf::from(format!("/tmp/{name}")), &options).expect("ok");
            assert_eq!(
                resolved,
                PathBuf::from("/tmp/out"),
                "{name} 不应生成子文件夹"
            );
        }
    }

    #[test]
    fn destination_subfolder_uses_normal_stem() {
        let options = options_in(Path::new("/tmp/out")).create_subfolder(true);
        let resolved = resolve_destination(Path::new("/tmp/照片集打包.zip"), &options).expect("ok");
        assert_eq!(resolved, PathBuf::from("/tmp/out/照片集打包"));
    }

    #[test]
    fn destination_without_subfolder_is_unchanged() {
        let options = options_in(Path::new("/tmp/out"));
        let resolved = resolve_destination(Path::new("/tmp/...zip"), &options).expect("ok");
        assert_eq!(resolved, PathBuf::from("/tmp/out"));
    }

    #[test]
    fn writer_stops_when_cancelled_mid_entry() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut writer = EntryWriter {
            inner: Vec::new(),
            cancel: &cancel,
            written: 0,
            entry_limit: 1024,
            total_before: 0,
            total_limit: 1024,
            exceeded: false,
            cancelled_mid: false,
        };
        let error = writer.write(b"hello").expect_err("应当中止");
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert!(writer.cancelled_mid);
        assert!(!writer.exceeded);
    }

    #[test]
    fn writer_enforces_entry_limit() {
        let cancel = CancelToken::new();
        let mut writer = EntryWriter {
            inner: Vec::new(),
            cancel: &cancel,
            written: 0,
            entry_limit: 4,
            total_before: 0,
            total_limit: 1024,
            exceeded: false,
            cancelled_mid: false,
        };
        writer.write_all(b"abc").expect("未超限");
        let error = writer.write(b"de").expect_err("应当超限");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(writer.exceeded);
    }

    #[test]
    fn writer_enforces_total_limit() {
        let cancel = CancelToken::new();
        let mut writer = EntryWriter {
            inner: Vec::new(),
            cancel: &cancel,
            written: 0,
            entry_limit: 1024,
            total_before: 8,
            total_limit: 10,
            exceeded: false,
            cancelled_mid: false,
        };
        writer.write_all(b"ab").expect("总量未超");
        let error = writer.write(b"cd").expect_err("总量应超限");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(writer.exceeded);
    }

    #[test]
    fn total_limit_prefers_ratio_and_absolute_cap() {
        let mut options = options_in(Path::new("/tmp/out"));
        // 1 MiB 压缩包 × 200 = 200 MiB，小于 32 GiB 绝对上限。
        assert_eq!(options.total_limit(1024 * 1024), 200 * 1024 * 1024);
        // 极小压缩包走 1 MiB 分母下限，避免正常小包被误判。
        assert_eq!(options.total_limit(10 * 1024), 200 * 1024 * 1024);
        // 极大的压缩包被绝对上限截断。
        assert_eq!(
            options.total_limit(1024 * 1024 * 1024 * 1024),
            MAX_TOTAL_OUTPUT
        );
        options = options.max_ratio(2).max_total_bytes(10);
        assert_eq!(options.total_limit(1024 * 1024), 10);
    }
}
