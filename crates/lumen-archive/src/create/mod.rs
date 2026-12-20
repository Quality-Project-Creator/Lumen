//! 统一的创建门面（v0.2.0「可信创建」）。
//!
//! 一条创建事务（范围 3.2）：
//!
//! ```text
//! 预检（来源/名称/格式/密码/空间）
//!   → 规划条目（去重、过滤、路径安全）
//!   → 目标目录内私有临时文件 .lumen-create-*.<ext>
//!   → 写入 + flush + sync_all
//!   → 只读重新打开临时文件，逐条目校验
//!   → 通过 → 原子提交；失败/取消 → 删除临时文件，目标位置零残留
//! ```
//!
//! 格式差异在内部静态分发（与 [`crate::ArchiveFormat`] 一致，不引入 trait 对象）。

mod plan;
mod sevenz;
mod zip;

use std::fs;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use lumen_core::{
    ArchiveFormat, CompressionLevel, ErrorCode, LumenError, OverwritePolicy, PurposePreset, Result,
    TaskProgress,
};

use crate::paths::unique_path;
use crate::verify::{verify_archive, VerifyOptions};
use crate::{cancelled, CancelToken, ProgressSink};

use plan::{plan_entries, validate_destination_name, Plan};

/// 创建压缩包的参数。
pub struct CreateOptions {
    pub destination: PathBuf,
    pub sources: Vec<PathBuf>,
    /// 本版只允许 [`ArchiveFormat::can_create`] 为真的格式（ZIP / 7Z）。
    pub format: ArchiveFormat,
    pub level: CompressionLevel,
    pub clean_macos_metadata: bool,
    pub overwrite: OverwritePolicy,
    /// `None` = 不加密；`Some` 时按格式选择 AES-256。
    pub encryption: Option<EncryptionOptions>,
    /// 创建后自检：默认开启，校验通过才提交。
    pub verify_after_create: bool,
}

impl CreateOptions {
    pub fn new(destination: impl Into<PathBuf>, sources: Vec<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
            sources,
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Balanced,
            // 档案层 API 保持历史行为（默认清理）；界面按报告 §5.4 显式传 false。
            clean_macos_metadata: true,
            overwrite: OverwritePolicy::Ask,
            encryption: None,
            verify_after_create: true,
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

    pub fn with_format(mut self, format: ArchiveFormat) -> Self {
        self.format = format;
        self
    }

    pub fn with_verify(mut self, verify: bool) -> Self {
        self.verify_after_create = verify;
        self
    }

    /// 密码指纹（只用于日志与 Debug，绝不写明文，SC-03）。
    fn password_fingerprint(&self) -> Option<&'static str> {
        self.encryption.as_ref().map(|_| "***")
    }
}

/// 手写 `Debug`：密码一律显示为 `***`（SC-03）。
impl std::fmt::Debug for CreateOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateOptions")
            .field("destination", &self.destination)
            .field("sources", &self.sources.len())
            .field("format", &self.format)
            .field("level", &self.level)
            .field("clean_macos_metadata", &self.clean_macos_metadata)
            .field("overwrite", &self.overwrite)
            .field("password", &self.password_fingerprint())
            .field("verify_after_create", &self.verify_after_create)
            .finish()
    }
}

/// 密码：不实现 `Clone`，析构时清零，Debug 显示 `***`。
pub struct SecretPassword(String);

impl SecretPassword {
    pub fn new(password: impl Into<String>) -> Self {
        Self(password.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() {
            "SecretPassword()"
        } else {
            "SecretPassword(***)"
        })
    }
}

impl Drop for SecretPassword {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.0);
    }
}

/// 加密参数。
#[derive(Debug)]
pub enum EncryptionOptions {
    ZipAes256 {
        password: SecretPassword,
    },
    SevenZAes256 {
        password: SecretPassword,
        /// 是否同时加密文件名（7Z 头部加密）。
        encrypt_header: bool,
    },
}

impl EncryptionOptions {
    pub fn zip(password: impl Into<String>) -> Self {
        Self::ZipAes256 {
            password: SecretPassword::new(password),
        }
    }

    pub fn sevenz(password: impl Into<String>, encrypt_header: bool) -> Self {
        Self::SevenZAes256 {
            password: SecretPassword::new(password),
            encrypt_header,
        }
    }

    pub fn password(&self) -> &SecretPassword {
        match self {
            Self::ZipAes256 { password } | Self::SevenZAes256 { password, .. } => password,
        }
    }

    /// 该加密参数是否适用于 `format`（CP-04）。
    pub fn matches_format(&self, format: ArchiveFormat) -> bool {
        matches!(
            (self, format),
            (Self::ZipAes256 { .. }, ArchiveFormat::Zip)
                | (Self::SevenZAes256 { .. }, ArchiveFormat::SevenZ)
        )
    }
}

/// 创建结果。
#[derive(Debug, Clone)]
pub struct CreateOutcome {
    pub path: PathBuf,
    pub format: ArchiveFormat,
    pub entries: usize,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub encrypted: bool,
    pub verified: bool,
}

/// 创建压缩包（唯一入口）。
pub fn create_archive(
    options: &CreateOptions,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<CreateOutcome> {
    validate_options(options)?;
    // 「压缩包覆盖自己的唯一来源」会产出空包并毁掉原文件（LS-12）。
    reject_destination_is_source(&options.destination, &options.sources)?;

    let planned = plan_entries(
        &options.sources,
        options.clean_macos_metadata,
        Some(&options.destination),
    )?;

    let destination = resolve_destination(&options.destination, options.overwrite)?;
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&parent).map_err(|err| LumenError::from_io(&err, "无法创建保存位置"))?;
    // 清理同一目录下超过 24 小时的创建残留（LS-10）。
    crate::cleanup::cleanup_stale_artifacts(&parent);

    ensure_free_space(&parent, &planned)?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let temp = temp_archive_builder(options.format)
        .tempfile_in(&parent)
        .map_err(|err| LumenError::from_io(&err, "无法创建临时文件"))?;
    let temp_path = temp.path().to_path_buf();

    let tracker = ProgressTracker::new(progress, planned.total_bytes, planned.entries.len() as u64);
    // 直接复用 `tempfile` 已创建的文件句柄：再按路径 `open` 一次会引入符号链接竞态
    // （临时目录被别人换成链接后，会写到链接目标上）。
    let write_result = write_to_path(temp.as_file(), &planned, options, &tracker, cancel);
    if let Err(error) = write_result {
        // 临时文件由 `tempfile` 的析构清理；这里显式删一次，失败原因更直观。
        drop(temp);
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    // 写完落盘：断电/崩溃时不会留下「长度对但内容没落盘」的成品。
    temp.as_file()
        .sync_all()
        .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;

    let encrypted = options.encryption.is_some();
    let verified = if options.verify_after_create {
        if cancel.is_cancelled() {
            drop(temp);
            let _ = fs::remove_file(&temp_path);
            return Err(cancelled());
        }
        let verify_options = VerifyOptions::new(
            options
                .encryption
                .as_ref()
                .map(|encryption| SecretPassword::new(encryption.password().expose())),
        );
        match verify_archive(&temp_path, &verify_options, progress, cancel) {
            Ok(outcome) if outcome.failures.is_empty() => true,
            Ok(outcome) => {
                let first = outcome
                    .failures
                    .first()
                    .map(|failure| failure.path.clone())
                    .unwrap_or_default();
                drop(temp);
                let _ = fs::remove_file(&temp_path);
                return Err(LumenError::new(
                    ErrorCode::CreateVerifyFailed,
                    format!(
                        "压缩包写入后自检发现 {} 个条目损坏（首个：{first}），已丢弃，未生成成品。",
                        outcome.failures.len()
                    ),
                ));
            }
            Err(error) if error.code() == ErrorCode::TaskCancelled => {
                drop(temp);
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
            Err(error) => {
                drop(temp);
                let _ = fs::remove_file(&temp_path);
                return Err(LumenError::new(
                    ErrorCode::CreateVerifyFailed,
                    format!(
                        "压缩包写入后无法自检（{}），已丢弃，未生成成品。",
                        error.detail()
                    ),
                )
                .with_source(error));
            }
        }
    } else {
        false
    };

    // 校验通过（或用户关闭自检）后才提交。
    commit_archive(temp, &destination, options.overwrite)?;
    let bytes_out = fs::metadata(&destination)
        .map(|meta| meta.len())
        .unwrap_or_default();

    progress.report(TaskProgress {
        processed_items: planned.entries.len() as u64,
        total_items: Some(planned.entries.len() as u64),
        processed_bytes: planned.total_bytes,
        total_bytes: Some(planned.total_bytes),
        current_item: None,
        bytes_per_second: None,
    });

    Ok(CreateOutcome {
        path: destination,
        format: options.format,
        entries: planned.entries.len(),
        bytes_in: planned.total_bytes,
        bytes_out,
        encrypted,
        verified,
    })
}

fn validate_options(options: &CreateOptions) -> Result<()> {
    if options.sources.is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "没有可压缩的内容。",
        ));
    }
    if !options.format.can_create() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            format!("当前版本不支持创建 {} 格式。", options.format.short_label()),
        ));
    }
    validate_destination_name(&options.destination)?;
    if let Some(encryption) = &options.encryption {
        if !encryption.matches_format(options.format) {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidPassword,
                format!(
                    "{} 格式不支持这种加密方式，请改用受支持的方式。",
                    options.format.short_label()
                ),
            ));
        }
        validate_password(encryption.password())?;
    }
    Ok(())
}

/// 密码规则：非空、至少 8 个字符（UI 与归档层各校验一次，归档层不信任 UI）。
pub fn validate_password(password: &SecretPassword) -> Result<()> {
    if password.is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidPassword,
            "请输入密码；密码不能为空。",
        ));
    }
    let length = password.expose().chars().count();
    if length < 8 {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidPassword,
            "密码至少需要 8 个字符。",
        ));
    }
    Ok(())
}

fn write_to_path<W: Write + Seek>(
    file: W,
    plan: &Plan,
    options: &CreateOptions,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<()> {
    match options.format {
        ArchiveFormat::Zip => zip::write_zip(
            file,
            &plan.entries,
            options.level,
            options
                .encryption
                .as_ref()
                .map(|encryption| encryption.password().expose()),
            tracker,
            cancel,
        ),
        ArchiveFormat::SevenZ => {
            let encryption = options
                .encryption
                .as_ref()
                .map(|encryption| match encryption {
                    EncryptionOptions::SevenZAes256 {
                        password,
                        encrypt_header,
                    } => (password.expose(), *encrypt_header),
                    // validate_options 已保证格式与加密方式匹配。
                    EncryptionOptions::ZipAes256 { password } => (password.expose(), false),
                });
            sevenz::write_sevenz(
                file,
                &plan.entries,
                options.level,
                encryption,
                tracker,
                cancel,
            )
        }
        other => Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            format!("当前版本不支持创建 {} 格式。", other.short_label()),
        )),
    }
}

/// 新建压缩包的临时文件构造器。
///
/// `tempfile` 默认建 0600 的文件，`persist` 之后成品也就只有所有者可读（QA-021）。
/// 这里改成 0666，由内核按 umask 收敛（常见 0644），与常规 `File::create` 一致。
fn temp_archive_builder(format: ArchiveFormat) -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    let suffix = match format {
        ArchiveFormat::SevenZ => ".7z",
        _ => ".zip",
    };
    builder.prefix(crate::cleanup::CREATE_PREFIX).suffix(suffix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder
}

/// 拒绝「压缩包写到它自己的来源文件上」。
///
/// 规划阶段会跳过与目标相同的路径；如果目标是唯一来源，结果就是「空包覆盖原文件」。
/// 这里在遍历之前按规范路径比较，避免任何覆盖策略下把来源毁掉（LS-12）。
fn reject_destination_is_source(destination: &Path, sources: &[PathBuf]) -> Result<()> {
    let target = canonical_or_absolute(destination);
    if sources
        .iter()
        .any(|source| canonical_or_absolute(source) == target)
    {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "压缩包不能保存成它自己的来源文件，请换一个名称或位置。",
        ));
    }
    Ok(())
}

/// 尽量取规范路径；路径不存在时退回「当前目录 + 相对路径」。
fn canonical_or_absolute(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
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

/// 预检可用空间（R6）：在目标目录里真正写入一段与输入等长的数据，失败即 `CP-03`。
///
/// 只在输入较大（> 64 MiB）时执行：小包不值得我们多碰一次磁盘。
/// - 探针用 `tempfile` 的唯一名字，绝不按固定路径删除文件（避免误删用户同名文件）；
/// - 逐块写入真实字节而不是 `set_len`：稀疏文件不会占用块，`set_len` 给出的是假通过。
///
/// 预置失败但错误不是「空间不足」时忽略（权限等问题会在真正写入时给出更准确的错误）。
fn ensure_free_space(parent: &Path, plan: &Plan) -> Result<()> {
    const PROBE_THRESHOLD: u64 = 64 * 1024 * 1024;
    const MARGIN: u64 = 8 * 1024 * 1024;
    const CHUNK: usize = 1024 * 1024;
    if plan.total_bytes < PROBE_THRESHOLD {
        return Ok(());
    }
    let mut probe = match tempfile::Builder::new()
        .prefix(crate::cleanup::PROBE_PREFIX)
        .tempfile_in(parent)
    {
        Ok(probe) => probe,
        // 建不了临时文件（只读目录等）：交给真正写入时报错。
        Err(_) => return Ok(()),
    };
    let needed = plan.total_bytes.saturating_add(MARGIN);
    let zeros = vec![0u8; CHUNK];
    let result = (|| -> std::io::Result<()> {
        let file = probe.as_file_mut();
        let mut written = 0u64;
        while written < needed {
            let chunk = (needed - written).min(CHUNK as u64) as usize;
            file.write_all(&zeros[..chunk])?;
            written += chunk as u64;
        }
        file.sync_all()
    })();
    // 探针由 `NamedTempFile` 析构删除，只删自己创建的那个文件。
    drop(probe);
    match result {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::StorageFull => Err(LumenError::new(
            ErrorCode::CreateNotEnoughSpace,
            "目标位置剩余空间不足以完成本次创建。",
        )
        .with_source(err)),
        Err(_) => Ok(()),
    }
}

/// 进度上报器：把「条目 + 已处理字节」换算成 [`TaskProgress`]。
pub(crate) struct ProgressTracker<'a> {
    sink: &'a dyn ProgressSink,
    total_bytes: u64,
    total_items: u64,
    started: std::time::Instant,
    last_report: std::cell::Cell<u64>,
    items_done: std::cell::Cell<u64>,
}

impl<'a> ProgressTracker<'a> {
    pub(crate) fn new(sink: &'a dyn ProgressSink, total_bytes: u64, total_items: u64) -> Self {
        Self {
            sink,
            total_bytes,
            total_items,
            started: std::time::Instant::now(),
            last_report: std::cell::Cell::new(0),
            items_done: std::cell::Cell::new(0),
        }
    }

    /// 每跨过 1 MiB 才上报一次：512 MiB 的包不会打出 13 万条进度。
    pub(crate) fn maybe_report(&self, processed: u64, item: Option<&str>) {
        const STEP: u64 = 1024 * 1024;
        let last = self.last_report.get();
        if processed < last + STEP && processed != self.total_bytes {
            return;
        }
        self.last_report.set(processed);
        self.report_bytes(processed, item);
    }

    pub(crate) fn report_item(&self, items: usize, item: Option<&str>, processed: u64) {
        self.last_report.set(processed);
        self.items_done.set(items as u64);
        self.sink.report(TaskProgress {
            processed_items: items as u64,
            total_items: Some(self.total_items),
            processed_bytes: processed,
            total_bytes: Some(self.total_bytes),
            current_item: item.map(str::to_string),
            bytes_per_second: self.speed(processed),
        });
    }

    fn report_bytes(&self, processed: u64, item: Option<&str>) {
        self.sink.report(TaskProgress {
            processed_items: self.items_done.get(),
            total_items: Some(self.total_items),
            processed_bytes: processed,
            total_bytes: Some(self.total_bytes),
            current_item: item.map(str::to_string),
            bytes_per_second: self.speed(processed),
        });
    }

    fn speed(&self, processed: u64) -> Option<f64> {
        let elapsed = self.started.elapsed().as_secs_f64();
        (elapsed > 0.2 && processed > 0).then(|| processed as f64 / elapsed)
    }
}

/// 读取 → 写出，同时检查取消并上报进度。
pub(crate) fn copy_with_progress<R: Read, W: Write>(
    mut reader: R,
    writer: &mut W,
    name: &str,
    tracker: &ProgressTracker<'_>,
    cancel: &CancelToken,
    processed: &mut u64,
) -> Result<u64> {
    let mut buffer = vec![0u8; 128 * 1024];
    let mut copied = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|err| LumenError::from_io(&err, "读取待压缩内容失败"))?;
        if read == 0 {
            break;
        }
        writer
            .write_all(&buffer[..read])
            .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;
        copied += read as u64;
        *processed += read as u64;
        tracker.maybe_report(*processed, Some(name));
    }
    Ok(copied)
}

/// 日志/测试用的格式显示名。
pub fn format_label(format: ArchiveFormat) -> &'static str {
    match format {
        ArchiveFormat::SevenZ => "7z",
        _ => "zip",
    }
}

/// 计划阶段对外暴露的只读视图（测试与 E2E 期望值用）。
pub fn planned_names(sources: &[PathBuf], clean_macos_metadata: bool) -> Result<Vec<String>> {
    let plan = plan_entries(sources, clean_macos_metadata, None)?;
    Ok(plan.entries.into_iter().map(|entry| entry.name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_password() {
        let mut options = CreateOptions::new("/tmp/out.zip", vec![PathBuf::from("/tmp/a")]);
        options.encryption = Some(EncryptionOptions::zip("supersecret-password"));
        let text = format!("{options:?}");
        assert!(!text.contains("supersecret"), "{text}");
        assert!(text.contains("***"), "{text}");
        let text = format!("{:?}", EncryptionOptions::sevenz("another-secret", true));
        assert!(!text.contains("another-secret"), "{text}");
    }

    #[test]
    fn password_rules_match_spec() {
        assert_eq!(
            validate_password(&SecretPassword::new(""))
                .unwrap_err()
                .code(),
            ErrorCode::CreateInvalidPassword
        );
        assert_eq!(
            validate_password(&SecretPassword::new("short"))
                .unwrap_err()
                .code(),
            ErrorCode::CreateInvalidPassword
        );
        assert!(validate_password(&SecretPassword::new("12345678")).is_ok());
        assert!(validate_password(&SecretPassword::new("中文密码也可以吧")).is_ok());
    }

    #[test]
    fn encryption_must_match_format() {
        let zip = EncryptionOptions::zip("12345678");
        assert!(zip.matches_format(ArchiveFormat::Zip));
        assert!(!zip.matches_format(ArchiveFormat::SevenZ));
        let sevenz = EncryptionOptions::sevenz("12345678", true);
        assert!(sevenz.matches_format(ArchiveFormat::SevenZ));
        assert!(!sevenz.matches_format(ArchiveFormat::Zip));
    }

    #[test]
    fn unsupported_format_is_rejected_before_writing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("a.txt");
        std::fs::write(&source, b"a").expect("write");
        let mut options = CreateOptions::new(temp.path().join("x.tar"), vec![source]);
        options.format = ArchiveFormat::Tar;
        let error = create_archive(&options, &crate::NullProgress, &CancelToken::new())
            .expect_err("TAR 创建未支持");
        assert_eq!(error.code(), ErrorCode::CreateInvalidName);
        assert!(!temp.path().join("x.tar").exists());
    }

    #[test]
    fn mismatched_encryption_is_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("a.txt");
        std::fs::write(&source, b"a").expect("write");
        let mut options = CreateOptions::new(temp.path().join("x.7z"), vec![source])
            .with_format(ArchiveFormat::SevenZ);
        options.encryption = Some(EncryptionOptions::zip("12345678"));
        let error = create_archive(&options, &crate::NullProgress, &CancelToken::new())
            .expect_err("格式与加密不匹配");
        assert_eq!(error.code(), ErrorCode::CreateInvalidPassword);
    }

    #[test]
    fn short_password_is_rejected_with_cp04() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("a.txt");
        std::fs::write(&source, b"a").expect("write");
        let mut options = CreateOptions::new(temp.path().join("x.zip"), vec![source]);
        options.encryption = Some(EncryptionOptions::zip("short"));
        let error = create_archive(&options, &crate::NullProgress, &CancelToken::new())
            .expect_err("短密码");
        assert_eq!(error.code(), ErrorCode::CreateInvalidPassword);
    }

    #[test]
    fn space_probe_never_deletes_user_files() {
        // P2 回归：旧实现按固定路径 `remove_file` 探针，可能删掉用户自己创建的同名文件。
        let temp = tempfile::tempdir().expect("tempdir");
        let foreign = temp
            .path()
            .join(format!("{}user-file", crate::cleanup::PROBE_PREFIX));
        std::fs::write(&foreign, b"keep me").expect("write");

        let plan = Plan {
            entries: Vec::new(),
            total_bytes: 65 * 1024 * 1024,
        };
        ensure_free_space(temp.path(), &plan).expect("probe ok");

        assert!(foreign.exists(), "不得删除用户的同名文件");
        let residue: Vec<_> = std::fs::read_dir(temp.path())
            .expect("read_dir")
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(crate::cleanup::PROBE_PREFIX)
            })
            .collect();
        assert_eq!(residue.len(), 1, "探针必须自行清理：{residue:?}");
    }

    #[test]
    fn temp_files_use_expected_suffix() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("a.txt");
        std::fs::write(&source, b"a").expect("write");
        for format in [ArchiveFormat::Zip, ArchiveFormat::SevenZ] {
            let destination = temp.path().join(format!("打包.{}", format.extension()));
            let options =
                CreateOptions::new(destination.clone(), vec![source.clone()]).with_format(format);
            let outcome = create_archive(&options, &crate::NullProgress, &CancelToken::new())
                .expect("create");
            assert_eq!(outcome.format, format);
            assert_eq!(outcome.path, destination);
            assert!(outcome.verified, "默认开启创建后自检");
            let residue: Vec<_> = std::fs::read_dir(temp.path())
                .expect("read_dir")
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(crate::cleanup::CREATE_PREFIX)
                })
                .collect();
            assert!(residue.is_empty(), "不得残留临时文件：{residue:?}");
        }
    }
}
