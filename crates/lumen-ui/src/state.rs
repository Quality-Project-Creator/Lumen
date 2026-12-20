//! 窗口状态与派生数据。
//!
//! 刻意不引入 GPUI 类型：这些逻辑可以被单元测试直接覆盖，
//! 也让「打开 → 浏览 → 解压 → 创建 ZIP」的规则只有一份实现。
//!
//! 分工：
//! - 这里负责「发生了什么、接下来做什么」（导航、选区、面板字段、任务记录）；
//! - `root` 只负责把状态画出来，并把点击翻译成这里的方法调用。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lumen_archive::{
    Archive, CancelToken, CreateOptions, CreateOutcome, EncryptionOptions, ExtractOptions,
    ExtractOutcome, SecretPassword, VerifyOptions, VerifyOutcome,
};
use lumen_core::settings::CompressSettings;
use lumen_core::{
    archive_stem, breadcrumb, direct_children, ensure_extension, folder_stats, looks_like_archive,
    preview_kind, sanitize_archive_name, sanitize_entry_path, suggest_archive_name, type_label,
    units, validate_archive_name, ArchiveFormat, CompressionLevel, EntryMeta, ErrorCode,
    LumenError, OverwritePolicy, PreviewKind, PurposePreset, Result, Settings, SortKey, SortOrder,
    TaskId, TaskKind, TaskProgress, TaskQueue, TaskState, ViewMode,
};
use tempfile::NamedTempFile;

/// 预览一次最多读取的字节数（规格 6.10：文本最长 2 MB）。
pub const PREVIEW_LIMIT: usize = 2 * 1024 * 1024;

/// 打开一个压缩包（或做成可测试的「打开动作」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropIntent {
    /// 压缩包：打开它。
    OpenArchive(PathBuf),
    /// 普通文件/文件夹：进入创建压缩包流程。
    CreateArchive(Vec<PathBuf>),
    /// 空投放：忽略。
    Ignore,
}

/// 依拖入路径决定行为（规格 8.1）。
pub fn classify_drop(paths: &[PathBuf]) -> DropIntent {
    match paths {
        [] => DropIntent::Ignore,
        [single] if looks_like_archive(&single.to_string_lossy()) => {
            DropIntent::OpenArchive(single.clone())
        }
        many => {
            if many.len() == 1 {
                DropIntent::CreateArchive(many.to_vec())
            } else {
                // 多个压缩包：v0.1 只打开第一个，其余忽略（规格 7.1）。
                let archives: Vec<_> = many
                    .iter()
                    .filter(|path| looks_like_archive(&path.to_string_lossy()))
                    .collect();
                if archives.len() == many.len() {
                    DropIntent::OpenArchive(archives[0].clone())
                } else {
                    DropIntent::CreateArchive(many.to_vec())
                }
            }
        }
    }
}

/// 提示条（Toast）的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Danger,
}

/// 一条提示。
#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    pub kind: NoticeKind,
    /// 可选的「在文件夹中显示」目标。
    pub reveal: Option<PathBuf>,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: NoticeKind::Info,
            reveal: None,
        }
    }

    pub fn success(text: impl Into<String>, reveal: Option<PathBuf>) -> Self {
        Self {
            text: text.into(),
            kind: NoticeKind::Success,
            reveal,
        }
    }

    pub fn danger(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: NoticeKind::Danger,
            reveal: None,
        }
    }
}

/// 内容区内的错误面板（规格 6.3）。
#[derive(Debug, Clone)]
pub struct ErrorPanel {
    pub title: String,
    pub detail: String,
    pub code: &'static str,
    pub recovery: &'static str,
    pub diagnostic: String,
    /// 「重试」要重新打开的文件。
    pub retry: Option<PathBuf>,
}

impl ErrorPanel {
    pub fn from_error(error: &LumenError, retry: Option<PathBuf>) -> Self {
        Self {
            title: error.code().title().to_string(),
            detail: error.detail().to_string(),
            code: error.code().as_str(),
            recovery: error.code().recovery_zh(),
            diagnostic: error.diagnostic(),
            retry,
        }
    }
}

/// 任务面板里的一个任务。
#[derive(Debug)]
pub struct TaskItem {
    pub id: TaskId,
    pub kind: TaskKind,
    pub title: String,
    pub subtitle: String,
    pub state: TaskState,
    pub progress: TaskProgress,
    pub cancel: CancelToken,
    /// 同一任务共享给后台线程的进度与结果。
    pub shared: Arc<Mutex<JobShared>>,
    /// 开始时间，用于计算速度与剩余时间。
    pub started: Option<Instant>,
    pub speed: Option<f64>,
    pub message: Option<String>,
}

/// 后台线程与 UI 之间交换的数据（唯一需要跨线程共享的状态）。
#[derive(Debug, Default)]
pub struct JobShared {
    pub progress: TaskProgress,
    pub result: Option<JobOutcome>,
    pub finished: bool,
}

/// 后台任务的结果。
#[derive(Debug)]
pub enum JobOutcome {
    Extracted(Result<ExtractOutcome>),
    Created(Result<CreateOutcome>),
    /// 手动校验（v0.2.0）：只读，不产生文件。
    Verified(Result<VerifyOutcome>),
}

/// 任务面板状态（规格 6.9）。
#[derive(Debug)]
pub struct TaskBoard {
    pub queue: TaskQueue,
    pub items: Vec<TaskItem>,
    pub visible: bool,
    /// 任务中心隐藏时用一行文字提示最近结果。
    pub last_summary: Option<String>,
}

impl Default for TaskBoard {
    fn default() -> Self {
        Self {
            // 任务全部在后台执行器上并行跑；这里放宽上限，避免出现「排队中」但其实已开始的错觉。
            queue: TaskQueue::with_max_parallel(usize::MAX),
            items: Vec::new(),
            visible: false,
            last_summary: None,
        }
    }
}

impl TaskBoard {
    pub fn item(&self, id: TaskId) -> Option<&TaskItem> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn item_mut(&mut self, id: TaskId) -> Option<&mut TaskItem> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    pub fn active(&self) -> impl Iterator<Item = &TaskItem> {
        self.items.iter().filter(|item| item.state.is_active())
    }

    pub fn active_count(&self) -> usize {
        self.active().count()
    }

    pub fn has_active(&self) -> bool {
        self.active_count() > 0
    }

    /// 总进度（仅运行中任务，按字节优先）。
    pub fn overall_fraction(&self) -> Option<f32> {
        let mut sum = 0.0;
        let mut counted = 0;
        for item in self
            .items
            .iter()
            .filter(|item| item.state == TaskState::Running)
        {
            if let Some(fraction) = item.progress.fraction() {
                sum += fraction;
                counted += 1;
            }
        }
        (counted > 0).then_some(sum / counted as f32)
    }

    /// 任务中心标题：`任务 (2) · 62%`。
    pub fn header(&self) -> String {
        let count = self.items.len();
        match self.overall_fraction() {
            Some(fraction) => format!("任务 ({count}) · {}", units::format_percent(fraction)),
            None => format!("任务 ({count})"),
        }
    }

    pub fn clear_finished(&mut self) {
        self.items.retain(|item| item.state.is_active());
    }
}

/// 解压面板（规格 6.7）。
#[derive(Clone)]
pub struct ExtractForm {
    /// 只解压这些包内路径；`None` 表示全部。
    pub only: Option<Vec<String>>,
    pub destination: PathBuf,
    pub destination_input: String,
    pub create_subfolder: bool,
    pub overwrite: OverwritePolicy,
    pub open_when_done: bool,
    pub password: String,
    pub needs_password: bool,
    pub error: Option<String>,
}

impl ExtractForm {
    /// 打开面板时的默认值：目标 = 上次使用或压缩包所在目录；
    /// 「建子文件夹」按规格 6.7 智能判断（压缩包根目录只有一个文件夹时关闭）。
    pub fn new(
        archive: &Archive,
        only: Option<Vec<String>>,
        last_destination: Option<&Path>,
    ) -> Self {
        let destination = last_destination.map(Path::to_path_buf).unwrap_or_else(|| {
            archive
                .path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        });
        Self {
            only,
            destination_input: destination.display().to_string(),
            destination,
            create_subfolder: smart_subfolder_default(archive),
            overwrite: OverwritePolicy::Ask,
            open_when_done: false,
            password: String::new(),
            needs_password: archive.info().summary.encrypted,
            error: None,
        }
    }

    pub fn title(&self, archive_name: &str) -> String {
        match &self.only {
            Some(paths) if !paths.is_empty() => format!("解压 {} 个所选项目", paths.len()),
            _ => format!("解压“{archive_name}”"),
        }
    }

    pub fn to_options(&self) -> ExtractOptions {
        let mut options = ExtractOptions::new(&self.destination)
            .create_subfolder(self.create_subfolder)
            .overwrite(self.overwrite);
        if let Some(only) = &self.only {
            options = options.only(only.clone());
        }
        options
    }

    pub fn apply_destination_input(&mut self) {
        let trimmed = self.destination_input.trim();
        if !trimmed.is_empty() {
            self.destination = PathBuf::from(trimmed);
        }
    }
}

/// 手写 `Debug`：密码显示为 `***`（LS-09）。
impl std::fmt::Debug for ExtractForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtractForm")
            .field("only", &self.only)
            .field("destination", &self.destination)
            .field("create_subfolder", &self.create_subfolder)
            .field("overwrite", &self.overwrite)
            .field("open_when_done", &self.open_when_done)
            .field("password", &self.password_placeholder())
            .field("needs_password", &self.needs_password)
            .field("error", &self.error)
            .finish()
    }
}

impl ExtractForm {
    fn password_placeholder(&self) -> Option<&'static str> {
        (!self.password.is_empty()).then_some("***")
    }
}

/// 表单销毁时清零密码（LS-09，规格 10.2）。
impl Drop for ExtractForm {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.password);
    }
}

/// 创建压缩包面板（规格 6.6，v0.2.0 增加格式与加密）。
#[derive(Clone)]
pub struct CreateForm {
    pub sources: Vec<PathBuf>,
    /// 「要压缩的内容」输入框（多个路径用 `;` 分隔）。
    pub sources_input: String,
    pub source_error: Option<String>,
    /// 不含扩展名的主名。
    pub name: String,
    pub directory: PathBuf,
    pub directory_input: String,
    pub purpose: PurposePreset,
    pub level: CompressionLevel,
    pub clean_macos: bool,
    pub advanced_open: bool,
    pub name_notice: Option<String>,
    pub error: Option<String>,
    /// 目标已存在：等待用户选择替换 / 保留两者。
    pub conflict: bool,
    pub overwrite: OverwritePolicy,
    /// 创建格式（v0.2.0：ZIP / 7Z）。
    pub format: ArchiveFormat,
    /// 是否加密（v0.2.0）。
    pub encrypt: bool,
    /// 密码与确认（面板销毁时清零，LS-09）。
    pub password: String,
    pub password_confirm: String,
    /// 7Z：是否同时加密文件名（头部加密）。
    pub encrypt_header: bool,
    /// 创建后自检（默认取自设置，大包可单独关闭）。
    pub verify_after_create: bool,
}

impl CreateForm {
    pub fn new(sources: Vec<PathBuf>, directory: PathBuf) -> Self {
        Self::with_settings(sources, directory, &CompressSettings::default())
    }

    /// 按设置里的默认值初始化面板（`settings.compress`）。
    pub fn with_settings(
        sources: Vec<PathBuf>,
        directory: PathBuf,
        settings: &CompressSettings,
    ) -> Self {
        let suggested = suggest_archive_name(&sources, None);
        let name = archive_stem(&suggested).to_string();
        let sources_input = sources
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("; ");
        Self {
            sources,
            sources_input,
            source_error: None,
            name,
            directory_input: directory.display().to_string(),
            directory,
            purpose: settings.default_preset,
            level: settings.default_level,
            clean_macos: settings.clean_macos_metadata,
            advanced_open: false,
            name_notice: None,
            error: None,
            conflict: false,
            overwrite: settings.overwrite,
            format: if settings.default_format.can_create() {
                settings.default_format
            } else {
                ArchiveFormat::Zip
            },
            encrypt: false,
            password: String::new(),
            password_confirm: String::new(),
            encrypt_header: true,
            verify_after_create: settings.verify_after_create,
        }
    }

    /// 解析「要压缩的内容」输入框：支持单个路径，或用 `;` / 换行分隔的多个路径。
    pub fn apply_sources_input(&mut self) {
        let mut valid = Vec::new();
        let mut missing: Option<PathBuf> = None;
        for raw in self.sources_input.split([';', '\n']) {
            let trimmed = raw.trim().trim_matches('"').trim();
            if trimmed.is_empty() {
                continue;
            }
            let path = PathBuf::from(trimmed);
            if path.exists() {
                valid.push(path);
            } else if missing.is_none() {
                missing = Some(path);
            }
        }
        self.sources = valid;
        self.source_error = match missing {
            Some(path) => Some(format!("找不到“{}”。", path.display())),
            None if self.sources.is_empty() => Some("请填写要压缩的文件或文件夹路径。".to_string()),
            None => None,
        };
    }

    /// 完整目标路径（扩展名跟随所选格式，切换格式时替换旧后缀）。
    pub fn destination(&self) -> PathBuf {
        self.directory
            .join(ensure_extension(self.name.trim(), self.format.extension()))
    }

    /// 把「存储位置」输入框写回路径。
    pub fn apply_destination_input(&mut self) {
        let trimmed = self.directory_input.trim();
        if !trimmed.is_empty() {
            self.directory = PathBuf::from(trimmed);
        }
    }

    /// 切换用途预设：同步强度与勾选项（规格 6.6.3）。
    pub fn apply_purpose(&mut self, purpose: PurposePreset) {
        self.purpose = purpose;
        self.level = purpose.level();
        self.clean_macos = purpose.clean_macos_metadata();
    }

    /// 切换格式：只有 7Z 支持「加密文件名」，切到 ZIP 时自动关掉（范围 3.4）。
    pub fn set_format(&mut self, format: ArchiveFormat) {
        if !format.can_create() {
            return;
        }
        self.format = format;
        if format != ArchiveFormat::SevenZ {
            self.encrypt_header = false;
        }
    }

    /// 失焦时清理名称并记录提示（规格 6.6.2）。
    pub fn apply_name_fix(&mut self) {
        let fix = sanitize_archive_name(&self.name);
        if fix.name != self.name {
            self.name = fix.name;
            self.name_notice = fix
                .replaced
                .then(|| "已替换 Windows 不允许的字符".to_string());
        }
    }

    /// 加密参数校验（CP-04）：密码非空、至少 8 个字符、两次一致。
    pub fn validate_encryption(&self) -> Result<()> {
        if !self.encrypt {
            return Ok(());
        }
        if self.password.is_empty() {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidPassword,
                "请输入密码；密码不能为空。",
            ));
        }
        if self.password.chars().count() < 8 {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidPassword,
                "密码至少需要 8 个字符。",
            ));
        }
        if self.password != self.password_confirm {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidPassword,
                "两次输入的密码不一致。",
            ));
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        validate_archive_name(&self.name)?;
        if self.sources.is_empty() {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidName,
                "没有可压缩的内容。",
            ));
        }
        if self.directory.as_os_str().is_empty() {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidName,
                "请选择存储位置。",
            ));
        }
        if !self.format.can_create() {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidName,
                format!("当前版本不支持创建 {} 格式。", self.format.short_label()),
            ));
        }
        self.validate_encryption()
    }

    /// 概览区展示的行（规格 6.6.4）。
    pub fn overview(&self) -> Vec<(&'static str, String)> {
        let mut checked: Vec<String> = Vec::new();
        if self.clean_macos {
            checked.push("清理系统隐藏文件".to_string());
        }
        if self.purpose.utf8_names() {
            checked.push("UTF-8 文件名".to_string());
        }
        checked.push(format!("采用通用 {} 设置", self.format.short_label()));

        vec![
            ("格式", self.format.short_label().to_string()),
            ("压缩强度", self.level.label_zh().to_string()),
            ("用途", self.purpose.label_zh().to_string()),
            (
                "加密",
                if self.encrypt {
                    if self.format == ArchiveFormat::SevenZ && self.encrypt_header {
                        "AES-256（含文件名）".to_string()
                    } else {
                        "AES-256".to_string()
                    }
                } else {
                    "未加密".to_string()
                },
            ),
            (
                "创建后自检",
                if self.verify_after_create {
                    "开启".to_string()
                } else {
                    "关闭".to_string()
                },
            ),
            ("勾选项", checked.join("\n")),
        ]
    }

    pub fn to_options(&self) -> CreateOptions {
        let mut options = CreateOptions::new(self.destination(), self.sources.clone())
            .with_level(self.level)
            .with_overwrite(self.overwrite)
            .with_format(self.format)
            .with_verify(self.verify_after_create);
        // 高级选项与用途预设都落在表单字段上，必须显式透传，否则「清理 macOS 辅助文件」
        // 开关与「尽可能小」预设的产物与面板显示不一致（QA B3）。
        options.clean_macos_metadata = self.clean_macos;
        options.encryption = if self.encrypt && !self.password.is_empty() {
            Some(match self.format {
                ArchiveFormat::SevenZ => {
                    EncryptionOptions::sevenz(self.password.clone(), self.encrypt_header)
                }
                _ => EncryptionOptions::zip(self.password.clone()),
            })
        } else {
            None
        };
        options
    }
}

/// 面板销毁时清零两份密码副本（LS-09，规格 10.2）。
impl Drop for CreateForm {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.password);
        lumen_core::wipe_secret(&mut self.password_confirm);
    }
}

/// 手写 `Debug`：密码只显示是否存在（LS-09）。
impl std::fmt::Debug for CreateForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateForm")
            .field("sources", &self.sources)
            .field("name", &self.name)
            .field("format", &self.format)
            .field("level", &self.level)
            .field("encrypt", &self.encrypt)
            .field("password", &(!self.password.is_empty()).then_some("***"))
            .field("encrypt_header", &self.encrypt_header)
            .field("verify_after_create", &self.verify_after_create)
            .finish()
    }
}

/// 密码面板的用途：打开压缩包，或对已打开的压缩包做手动校验（v0.2.0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordIntent {
    Open,
    Verify,
}

/// 密码面板（规格 6.8，仅用于目录本身被加密的压缩包）。
#[derive(Clone)]
pub struct PasswordForm {
    pub path: PathBuf,
    pub input: String,
    pub error: Option<String>,
    pub attempts: u8,
    pub intent: PasswordIntent,
}

impl PasswordForm {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            input: String::new(),
            error: None,
            attempts: 0,
            intent: PasswordIntent::Open,
        }
    }

    /// 手工校验用的密码面板：提交后开始校验而不是重新打开。
    pub fn for_verify(path: PathBuf) -> Self {
        let mut form = Self::new(path);
        form.intent = PasswordIntent::Verify;
        form
    }

    /// 连续失败三次后补充说明（规格 6.8）。
    pub fn hint(&self) -> Option<&'static str> {
        (self.attempts >= 3).then_some("忘记密码？加密压缩包无法恢复内容。")
    }
}

/// 手写 `Debug`：密码显示为 `***`（LS-09）。
impl std::fmt::Debug for PasswordForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasswordForm")
            .field("path", &self.path)
            .field("input", &(!self.input.is_empty()).then_some("***"))
            .field("error", &self.error)
            .field("attempts", &self.attempts)
            .finish()
    }
}

/// 面板销毁时清零输入框里的密码（LS-09）。
impl Drop for PasswordForm {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.input);
    }
}

/// 应用内「打开压缩包」面板。
#[derive(Debug, Clone)]
pub struct OpenForm {
    pub directory: PathBuf,
    pub input: String,
    pub candidates: Vec<PathBuf>,
    /// 同层的子文件夹（报告 §4.6：打开对话框要能列文件夹）。
    pub folders: Vec<PathBuf>,
    pub error: Option<String>,
}

impl OpenForm {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            input: directory.display().to_string(),
            directory,
            candidates: Vec::new(),
            folders: Vec::new(),
            error: None,
        }
    }
}

/// 一个冲突项的逐项选择（报告 §3.6「询问」）。
#[derive(Debug, Clone)]
pub struct ConflictChoice {
    pub path: String,
    pub policy: OverwritePolicy,
}

/// 会在销毁时清零的密码字符串（LS-09）。
#[derive(Default)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// 取走内容（原缓冲区清零后交给调用方继续使用）。
    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() {
            "SecretString()"
        } else {
            "SecretString(***)"
        })
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.0);
    }
}

/// 「询问」策略下的逐项冲突面板。
pub struct ConflictForm {
    pub items: Vec<ConflictChoice>,
    /// 用户已经确认过、只差冲突策略的解压参数。
    pub options: ExtractOptions,
    pub password: SecretString,
    pub open_when_done: bool,
}

impl std::fmt::Debug for ConflictForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConflictForm")
            .field("items", &self.items.len())
            .field("password", &self.password)
            .finish()
    }
}

impl ConflictForm {
    /// 全部设为同一策略（「全部替换 / 全部跳过」按钮）。
    pub fn set_all(&mut self, policy: OverwritePolicy) {
        for item in &mut self.items {
            item.policy = policy;
        }
    }

    pub fn policies(&self) -> HashMap<String, OverwritePolicy> {
        self.items
            .iter()
            .map(|item| (item.path.clone(), item.policy))
            .collect()
    }
}

impl Sheet {
    /// 面板打开时默认聚焦的输入框（Enter 可直接提交）。
    pub fn primary_field(&self) -> Option<Field> {
        match self {
            Self::Create(_) => Some(Field::CreateName),
            Self::Extract(_) => Some(Field::ExtractDestination),
            Self::Password(_) => Some(Field::PasswordPrompt),
            Self::Open(_) => Some(Field::OpenLocation),
            Self::Conflicts(_) => None,
        }
    }

    /// 面板内 Tab 键的循环顺序。
    pub fn fields(&self) -> &'static [Field] {
        match self {
            // 加密时才把两个密码框算进 Tab 顺序（未渲染的输入框不能拿焦点）。
            Self::Create(form) => {
                if form.encrypt {
                    &[
                        Field::CreateName,
                        Field::CreateSources,
                        Field::CreateDirectory,
                        Field::CreatePassword,
                        Field::CreatePasswordConfirm,
                    ]
                } else {
                    &[
                        Field::CreateName,
                        Field::CreateSources,
                        Field::CreateDirectory,
                    ]
                }
            }
            // 只有真的需要密码时才把密码框算进 Tab 顺序，否则焦点会落到没渲染的输入框上，
            // 之后回车/Esc 都没人处理（报告 §3.4 的同类卡死）。
            Self::Extract(form) => {
                if form.needs_password {
                    &[Field::ExtractDestination, Field::ExtractPassword]
                } else {
                    &[Field::ExtractDestination]
                }
            }
            Self::Password(_) => &[Field::PasswordPrompt],
            Self::Open(_) => &[Field::OpenLocation],
            Self::Conflicts(_) => &[],
        }
    }
}

/// 当前打开的浮动面板。
///
/// 刻意不实现 `Clone`：密码面板与冲突面板里存着明文密码，
/// 复制整个 `Sheet` 会多出一份无法清零的副本（LS-09）。
#[derive(Debug)]
pub enum Sheet {
    Create(Box<CreateForm>),
    Extract(Box<ExtractForm>),
    Password(PasswordForm),
    Open(Box<OpenForm>),
    Conflicts(Box<ConflictForm>),
}

/// 面板里可编辑的文本框（避免 UI 层直接持有字符串）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    CreateName,
    CreateSources,
    CreateDirectory,
    /// 创建面板的密码（v0.2.0）。
    CreatePassword,
    /// 创建面板的密码确认。
    CreatePasswordConfirm,
    ExtractDestination,
    ExtractPassword,
    OpenLocation,
    /// 打开头部加密压缩包时的密码框（此前误映射到解压面板，导致输入被丢弃，报告 §3.4）。
    PasswordPrompt,
    /// 预览加密条目时的密码框（报告 §3.6）。
    PreviewPassword,
}

impl Field {
    /// 密码类字段：界面只显示圆点，Debug/日志也不应出现明文。
    pub const fn is_secret(self) -> bool {
        matches!(
            self,
            Self::CreatePassword
                | Self::CreatePasswordConfirm
                | Self::ExtractPassword
                | Self::PasswordPrompt
                | Self::PreviewPassword
        )
    }
}

/// 预览覆盖层（规格 6.10）。
#[derive(Debug, Clone)]
pub struct PreviewState {
    pub entry_path: String,
    pub title: String,
    pub kind: PreviewKind,
    pub text: Option<String>,
    /// 图片预览的原始字节（规格 BR-08：空格预览常见图片格式）。
    pub image_bytes: Option<Vec<u8>>,
    pub truncated: bool,
    pub total_bytes: u64,
    pub error: Option<String>,
}

impl PreviewState {
    pub fn loading(entry: &EntryMeta) -> Self {
        Self {
            entry_path: entry.path.clone(),
            title: entry.name().to_string(),
            kind: preview_kind(entry),
            text: None,
            image_bytes: None,
            truncated: false,
            total_bytes: entry.size,
            error: None,
        }
    }
}

/// 打开的嵌套压缩包层级（外层）。
///
/// 双击内层压缩包时把当前包压栈，面包屑可回到外层（报告 §5.9）。
pub struct ArchiveLayer {
    pub archive: Archive,
    /// 离开这一层时所在的目录，回来时原样恢复。
    pub dir: String,
    /// 若这一层本身也是嵌套解出来的临时文件，随层一起回收。
    pub temp: Option<NamedTempFile>,
}

impl std::fmt::Debug for ArchiveLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiveLayer")
            .field("archive", &self.archive)
            .field("dir", &self.dir)
            .finish()
    }
}

/// 主窗口状态（每个窗口一份）。
#[derive(Debug)]
pub struct AppState {
    pub archive: Option<Archive>,
    /// 嵌套压缩包的外层栈（最外层在前）。
    pub layers: Vec<ArchiveLayer>,
    /// 当前压缩包若来自嵌套解包，这个临时文件必须跟状态一起存活。
    current_temp: Option<NamedTempFile>,
    /// 当前所在目录（包内路径，根为空串）。
    pub current_dir: String,
    history: Vec<String>,
    future: Vec<String>,
    pub selection: BTreeSet<String>,
    anchor: Option<String>,
    pub inspector_visible: bool,
    pub view_mode: ViewMode,
    pub sort: SortOrder,
    pub sheet: Option<Sheet>,
    pub tasks: TaskBoard,
    pub notice: Option<Notice>,
    pub error: Option<ErrorPanel>,
    pub preview: Option<PreviewState>,
    /// 预览加密条目时用户输入的密码（销毁时清零，LS-09）。
    pub preview_password: String,
    /// 上次使用的解压目标（规格 6.7：目标位置记忆）。
    pub last_extract_dir: Option<PathBuf>,
    /// 上次使用的创建位置（规格 6.6：「存储位置」记住上次）。
    pub last_create_dir: Option<PathBuf>,
    /// 用户设置（v0.2.0：创建/解压/视图默认值、上次目录）。
    pub settings: Settings,
    /// 设置被改动过：由 UI 层负责防抖落盘并清空（`take_settings_dirty`）。
    settings_dirty: bool,
}

/// 一次校验请求（密码只在这里短暂存在）。
#[derive(Clone)]
pub struct VerifyRequest {
    pub path: PathBuf,
    pub password: String,
}

impl std::fmt::Debug for VerifyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifyRequest")
            .field("path", &self.path)
            .field("password", &(!self.password.is_empty()).then_some("***"))
            .finish()
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            archive: None,
            layers: Vec::new(),
            current_temp: None,
            current_dir: String::new(),
            history: Vec::new(),
            future: Vec::new(),
            selection: BTreeSet::new(),
            anchor: None,
            inspector_visible: true,
            view_mode: ViewMode::Icons,
            sort: SortOrder::default(),
            sheet: None,
            tasks: TaskBoard::default(),
            notice: None,
            error: None,
            preview: None,
            preview_password: String::new(),
            last_extract_dir: None,
            last_create_dir: None,
            settings: Settings::default(),
            settings_dirty: false,
        }
    }
}

/// 状态销毁时清零预览密码（LS-09）。
impl Drop for AppState {
    fn drop(&mut self) {
        lumen_core::wipe_secret(&mut self.preview_password);
    }
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 带设置启动：应用视图/创建/解压默认值与上次目录（v0.2.0 R7）。
    pub fn with_settings(settings: Settings) -> Self {
        let mut state = Self::default();
        state.view_mode = settings.appearance.view_mode;
        state.sort = SortOrder::default().with_key(settings.appearance.sort_key);
        // `with_key` 会在同列时切换方向，这里按设置显式写回两个布尔值。
        state.sort.folders_first = settings.appearance.folders_first;
        state.sort.ascending = settings.appearance.sort_ascending;
        state.inspector_visible = settings.appearance.show_inspector;
        state.last_create_dir = settings.last_create_dir.clone();
        state.last_extract_dir = settings.last_extract_dir.clone();
        state.settings = settings;
        state
    }

    /// 当前设置快照（落盘用）。
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// 设置是否有未落盘的改动。
    pub fn take_settings_dirty(&mut self) -> bool {
        std::mem::take(&mut self.settings_dirty)
    }

    fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    /// 打开压缩包。
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let archive = Archive::open(path)?;
        Ok(Self::with_archive(archive))
    }

    pub fn with_archive(archive: Archive) -> Self {
        let mut state = Self::default();
        state.archive = Some(archive);
        state.last_extract_dir = state
            .archive
            .as_ref()
            .and_then(|archive| archive.path().parent())
            .map(Path::to_path_buf);
        state
    }

    /// 打开压缩包（带错误状态）：失败时填充错误面板，需要密码时弹出密码面板。
    ///
    /// 这是同步版本，供测试与「已经在后台线程」的调用方使用；
    /// 界面直接用 [`Self::apply_open_result`] 接后台结果（LS-02）。
    pub fn open_archive(&mut self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref().to_path_buf();
        let result = Archive::open(&path);
        self.apply_open_result(path, result)
    }

    /// 把「打开结果」写进状态（同步与后台打开共用同一套收尾逻辑）。
    pub fn apply_open_result(&mut self, path: PathBuf, result: Result<Archive>) -> bool {
        match result {
            Ok(archive) => {
                self.set_archive(archive);
                self.notice = None;
                true
            }
            Err(error) => {
                // 失败时不能留下上一个压缩包的标题/面包屑/详情/计数（报告 §3.3）。
                self.close_archive();
                if error.code() == ErrorCode::OpenPasswordRequired {
                    self.sheet = Some(Sheet::Password(PasswordForm::new(path)));
                } else {
                    self.error = Some(ErrorPanel::from_error(&error, None));
                }
                false
            }
        }
    }

    /// 取走密码面板里的输入（面板保持打开，密码错误时还能计数重试）。
    pub fn take_password_input(&mut self) -> Option<(PathBuf, String, PasswordIntent)> {
        match self.sheet.as_mut() {
            Some(Sheet::Password(form)) => Some((
                form.path.clone(),
                std::mem::take(&mut form.input),
                form.intent,
            )),
            _ => None,
        }
    }

    /// 用密码重新打开的结果收尾（密码面板确认后调用）。
    ///
    /// 解析本身在后台线程完成（LS-B3-01），这里只做状态切换：
    /// 成功即替换压缩包并关闭面板；失败则计数 + 提示，面板保持打开。
    pub fn apply_password_result(&mut self, result: Result<Archive>) -> bool {
        match result {
            Ok(archive) => {
                self.set_archive(archive);
                self.notice = None;
                self.sheet = None;
                true
            }
            Err(error) => {
                if let Some(Sheet::Password(form)) = self.sheet.as_mut() {
                    form.attempts = form.attempts.saturating_add(1);
                    form.error = Some(error.detail().to_string());
                    // 上一次的输入已经交出，这里确认缓冲区为空（LS-09）。
                    lumen_core::wipe_secret(&mut form.input);
                }
                error.code() == ErrorCode::OpenPasswordRequired
            }
        }
    }

    /// 替换当前压缩包（同一窗口打开另一个文件）。
    pub fn set_archive(&mut self, archive: Archive) {
        self.layers.clear();
        self.current_temp = None;
        self.archive = Some(archive);
        self.current_dir.clear();
        self.history.clear();
        self.future.clear();
        self.selection.clear();
        self.anchor = None;
        self.error = None;
        self.sheet = None;
        self.preview = None;
        self.last_extract_dir = self
            .archive
            .as_ref()
            .and_then(|archive| archive.path().parent())
            .map(Path::to_path_buf);
    }

    /// 打开内层压缩包：当前包压栈，面包屑可回退（报告 §5.9）。
    pub fn open_nested(&mut self, archive: Archive, temp: NamedTempFile) {
        if let Some(current) = self.archive.take() {
            self.layers.push(ArchiveLayer {
                archive: current,
                dir: std::mem::take(&mut self.current_dir),
                temp: self.current_temp.take(),
            });
        }
        self.archive = Some(archive);
        self.current_temp = Some(temp);
        self.current_dir.clear();
        self.history.clear();
        self.future.clear();
        self.selection.clear();
        self.anchor = None;
        self.error = None;
        self.sheet = None;
        self.preview = None;
        self.last_extract_dir = self
            .archive
            .as_ref()
            .and_then(|archive| archive.path().parent())
            .map(Path::to_path_buf);
    }

    /// 是否处于嵌套压缩包内。
    pub fn nested_depth(&self) -> usize {
        self.layers.len()
    }

    /// 面包屑根部的压缩包链（最外层 → 当前层）。
    pub fn archive_chain(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .layers
            .iter()
            .map(|layer| {
                layer
                    .archive
                    .path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "压缩包".to_string())
            })
            .collect();
        if let Some(name) = self
            .archive
            .as_ref()
            .and_then(|archive| archive.path().file_name())
            .map(|name| name.to_string_lossy().into_owned())
        {
            names.push(name);
        }
        names
    }

    /// 回到第 `depth` 层（0 = 最外层）；只在嵌套栈内回退。
    pub fn go_to_layer(&mut self, depth: usize) -> bool {
        if depth >= self.layers.len() {
            return false;
        }
        while self.layers.len() > depth {
            let Some(layer) = self.layers.pop() else {
                break;
            };
            let old_temp = self.current_temp.take();
            drop(old_temp);
            self.archive = Some(layer.archive);
            self.current_temp = layer.temp;
            self.current_dir = layer.dir;
        }
        self.history.clear();
        self.future.clear();
        self.selection.clear();
        self.anchor = None;
        self.error = None;
        self.preview = None;
        true
    }

    /// 回到首页（关闭当前压缩包与所有外层）。
    pub fn close_archive(&mut self) {
        self.archive = None;
        self.layers.clear();
        self.current_temp = None;
        self.current_dir.clear();
        self.history.clear();
        self.future.clear();
        self.selection.clear();
        self.anchor = None;
        self.preview = None;
        self.preview_password.clear();
    }

    pub fn has_archive(&self) -> bool {
        self.archive.is_some()
    }

    /// 当前目录的直接子项（按当前排序规则）。
    pub fn visible_entries(&self) -> Vec<&EntryMeta> {
        let Some(archive) = &self.archive else {
            return Vec::new();
        };
        let mut children = direct_children(archive.entries(), &self.current_dir);
        self.sort.apply(&mut children);
        children
    }

    /// 当前目录的合计信息（检查器「文件夹」详情用）。
    pub fn current_folder_stats(&self) -> lumen_core::FolderStats {
        match &self.archive {
            Some(archive) => folder_stats(archive.entries(), &self.current_dir),
            None => Default::default(),
        }
    }

    /// 面包屑层级（累积路径）。
    pub fn crumbs(&self) -> Vec<String> {
        breadcrumb(&self.current_dir)
    }

    pub fn enter_dir(&mut self, path: &str) {
        let target = path.trim_end_matches('/').to_string();
        if target == self.current_dir {
            return;
        }
        self.history.push(self.current_dir.clone());
        self.future.clear();
        self.current_dir = target;
        self.selection.clear();
        self.anchor = None;
    }

    pub fn navigate_to(&mut self, path: &str) {
        self.enter_dir(path);
    }

    pub fn go_up(&mut self) {
        let parent = match self.current_dir.rsplit_once('/') {
            Some((parent, _)) => parent.to_string(),
            None => String::new(),
        };
        if parent != self.current_dir {
            self.history.push(self.current_dir.clone());
            self.future.clear();
            self.current_dir = parent;
            self.selection.clear();
            self.anchor = None;
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.history.iter().any(|path| path != &self.current_dir)
    }

    pub fn can_go_forward(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn go_back(&mut self) {
        while let Some(previous) = self.history.pop() {
            if previous != self.current_dir {
                self.future.push(self.current_dir.clone());
                self.current_dir = previous;
                self.selection.clear();
                self.anchor = None;
                return;
            }
        }
    }

    pub fn go_forward(&mut self) {
        if let Some(next) = self.future.pop() {
            self.history.push(self.current_dir.clone());
            self.current_dir = next;
            self.selection.clear();
            self.anchor = None;
        }
    }

    pub fn select_only(&mut self, path: &str) {
        self.selection.clear();
        self.selection.insert(path.to_string());
        self.anchor = Some(path.to_string());
    }

    pub fn toggle_selection(&mut self, path: &str) {
        if self.selection.contains(path) {
            self.selection.remove(path);
            if self.anchor.as_deref() == Some(path) {
                self.anchor = None;
            }
        } else {
            self.selection.insert(path.to_string());
            self.anchor = Some(path.to_string());
        }
    }

    /// Shift 单击：从锚点按当前可见顺序选中一段。
    pub fn select_range_to(&mut self, path: &str) {
        let order: Vec<String> = self
            .visible_entries()
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let Some(anchor) = self.anchor.clone().or_else(|| Some(path.to_string())) else {
            return;
        };
        let start = order.iter().position(|item| item == &anchor);
        let end = order.iter().position(|item| item == path);
        match (start, end) {
            (Some(start), Some(end)) => {
                let (low, high) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                self.selection.clear();
                for item in &order[low..=high] {
                    self.selection.insert(item.clone());
                }
            }
            _ => self.select_only(path),
        }
    }

    pub fn select_all(&mut self) {
        self.selection = self
            .visible_entries()
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
        self.anchor = None;
    }

    pub fn selected_entries(&self) -> Vec<&EntryMeta> {
        match &self.archive {
            Some(archive) => archive
                .entries()
                .iter()
                .filter(|entry| self.selection.contains(&entry.path))
                .collect(),
            None => Vec::new(),
        }
    }

    /// 打开选中项：文件夹进入，其余尝试预览（规格 7.2）。
    pub fn activate_selected(&mut self) {
        let Some(entry) = self.selected_entries().first().copied() else {
            return;
        };
        if entry.is_dir() {
            let path = entry.path.clone();
            self.enter_dir(&path);
        } else {
            self.begin_preview();
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.inspector_visible = !self.inspector_visible;
        self.settings.appearance.show_inspector = self.inspector_visible;
        self.mark_settings_dirty();
    }

    pub fn set_view_mode(&mut self, mode: ViewMode) {
        self.view_mode = mode;
        self.settings.appearance.view_mode = mode;
        self.mark_settings_dirty();
    }

    pub fn apply_sort(&mut self, key: SortKey) {
        self.sort = self.sort.with_key(key);
        self.settings.appearance.sort_key = key;
        self.mark_settings_dirty();
    }

    /// 文件夹优先排序开关（v0.2.0 起持久化）。
    pub fn toggle_folders_first(&mut self) {
        self.sort = self.sort.toggle_folders_first();
        self.settings.appearance.folders_first = self.sort.folders_first;
        self.mark_settings_dirty();
    }

    /// 取消所有进行中的任务，返回被取消的数量（与任务中心单条取消等价）。
    pub fn cancel_all_tasks(&mut self) -> usize {
        let cancelled: Vec<TaskId> = self
            .tasks
            .items
            .iter()
            .filter(|item| item.state.is_active())
            .map(|item| item.id)
            .collect();
        for id in &cancelled {
            if let Some(item) = self.tasks.item_mut(*id) {
                item.cancel.cancel();
                item.message = Some("正在取消…".to_string());
            }
        }
        cancelled.len()
    }

    /// 压缩包名（标题栏）。
    pub fn archive_name(&self) -> String {
        self.archive
            .as_ref()
            .and_then(|archive| archive.path().file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Lumen".to_string())
    }

    pub fn archive_encrypted(&self) -> bool {
        self.archive
            .as_ref()
            .map(|archive| archive.info().summary.encrypted)
            .unwrap_or(false)
    }

    /// 浮动条右侧状态文案（规格 5.4）。
    pub fn status_text(&self) -> String {
        let total = self.visible_entries().len();
        let ignored = self.unsafe_entry_count();
        let suffix = if ignored > 0 {
            format!(" · 另有 {ignored} 个不安全条目已忽略")
        } else {
            String::new()
        };
        if self.selection.is_empty() {
            return format!("{} 个项目{suffix}", units::format_count(total as u64));
        }
        let selected = self.selected_entries();
        let bytes: u64 = selected.iter().map(|entry| entry.size).sum();
        format!(
            "已选 {} 项 · {}{suffix}",
            units::format_count(selected.len() as u64),
            units::format_bytes(bytes)
        )
    }

    /// 路径越界（`..`、绝对路径）的条目数量。
    ///
    /// 这些条目不会出现在列表里，也不会被解压（EX-03）；报告 §4.3 指出
    /// 「列表 0 项 / 详情 4 项」的矛盾，界面统一在这里说明数量。
    pub fn unsafe_entry_count(&self) -> usize {
        self.archive
            .as_ref()
            .map(|archive| {
                archive
                    .entries()
                    .iter()
                    .filter(|entry| sanitize_entry_path(&entry.path).is_err())
                    .count()
            })
            .unwrap_or(0)
    }

    /// 条目大小文案：单文件压缩流未声明大小时显示「—」，不再误报 0 B（报告 §4.2）。
    pub fn size_label(&self, entry: &EntryMeta) -> String {
        if entry.is_dir() {
            return "—".to_string();
        }
        let stream_unknown = entry.size == 0
            && self
                .archive
                .as_ref()
                .map(|archive| archive.format().is_single_stream())
                .unwrap_or(false);
        if stream_unknown {
            "—".to_string()
        } else {
            units::format_bytes(entry.size)
        }
    }

    /// 当前压缩包是否是单文件压缩流（GZ / BZ2 / XZ）。
    pub fn is_single_stream(&self) -> bool {
        self.archive
            .as_ref()
            .map(|archive| archive.format().is_single_stream())
            .unwrap_or(false)
    }

    /// 主按钮文案随选区变化（规格 8.3）。
    pub fn primary_action_label(&self) -> &'static str {
        if self.selection.is_empty() {
            "全部解压"
        } else {
            "解压所选"
        }
    }

    // ---- 面板：创建 ----

    /// 从来源开始创建压缩包（空态「新建」、拖入文件、⌘N 都走这里）。
    pub fn begin_create(&mut self, sources: Vec<PathBuf>, default_dir: PathBuf) {
        let directory = self
            .settings
            .last_create_dir
            .clone()
            .or_else(|| self.last_create_dir.clone())
            .unwrap_or(default_dir);
        let form = CreateForm::with_settings(sources, directory, &self.settings.compress);
        self.sheet = Some(Sheet::Create(Box::new(form)));
    }

    pub fn create_form_mut(&mut self) -> Option<&mut CreateForm> {
        match self.sheet.as_mut() {
            Some(Sheet::Create(form)) => Some(form),
            _ => None,
        }
    }

    pub fn is_creating(&self) -> bool {
        matches!(self.sheet, Some(Sheet::Create(_)))
    }

    /// 校验创建表单；成功则返回可执行的任务参数。
    pub fn confirm_create(&mut self) -> Option<CreateOptions> {
        let form = self.create_form_mut()?;
        form.apply_destination_input();
        form.apply_name_fix();
        form.apply_sources_input();
        if let Err(error) = form.validate() {
            // 校验失败也进日志：无头 E2E 看不到面板红字，错误码必须可诊断。
            tracing::warn!(
                code = error.code().as_str(),
                detail = error.detail(),
                "创建参数校验失败"
            );
            form.error = Some(error.detail().to_string());
            return None;
        }
        if let Some(source_error) = form.source_error.clone() {
            form.error = Some(source_error);
            return None;
        }
        let destination = form.destination();
        if destination.exists() && form.overwrite == OverwritePolicy::Ask {
            form.conflict = true;
            form.error = Some("已存在同名压缩包，请选择替换或保留两者。".to_string());
            return None;
        }
        let options = form.to_options();
        // 记住本次选择（v0.2.0 R7：创建/解压目录与创建默认值持久化）。
        let directory = form.directory.clone();
        let format = form.format;
        let level = form.level;
        let purpose = form.purpose;
        let verify = form.verify_after_create;
        self.last_create_dir = Some(directory.clone());
        self.settings.last_create_dir = Some(directory);
        self.settings.compress.default_format = format;
        self.settings.compress.default_level = level;
        self.settings.compress.default_preset = purpose;
        self.settings.compress.verify_after_create = verify;
        self.mark_settings_dirty();
        self.sheet = None;
        Some(options)
    }

    // ---- 手动校验（v0.2.0）----

    /// 校验入口：压缩包已打开时可用；已加密且当前会话没有密码则先弹密码面板。
    ///
    /// 返回 `None` 不代表失败：可能是「没有打开压缩包」（已给提示），
    /// 也可能是「已打开密码面板」（等用户输入）。
    pub fn request_verify(&mut self) -> Option<VerifyRequest> {
        let Some(archive) = &self.archive else {
            self.notice = Some(Notice::info("请先打开一个压缩包。"));
            return None;
        };
        let path = archive.path().to_path_buf();
        let known = archive.password().unwrap_or_default().to_string();
        let encrypted = archive.entries().iter().any(|entry| entry.encrypted);
        if encrypted && known.is_empty() {
            self.sheet = Some(Sheet::Password(PasswordForm::for_verify(path)));
            return None;
        }
        Some(VerifyRequest {
            path,
            password: known,
        })
    }

    /// 校验失败后重新输入密码：面板里预填错误信息。
    pub fn retry_verify_password(&mut self, path: PathBuf, message: String) {
        let mut form = PasswordForm::for_verify(path);
        form.error = Some(message);
        form.attempts = 1;
        self.sheet = Some(Sheet::Password(form));
    }

    /// 校验参数（密码从请求里取走，避免多留副本）。
    pub fn verify_options(request: &mut VerifyRequest) -> VerifyOptions {
        let password = if request.password.is_empty() {
            None
        } else {
            Some(SecretPassword::new(std::mem::take(&mut request.password)))
        };
        VerifyOptions::new(password)
    }

    /// 冲突时用户的选择（规格 8.8）。
    pub fn resolve_create_conflict(&mut self, policy: OverwritePolicy) -> Option<CreateOptions> {
        let form = self.create_form_mut()?;
        form.overwrite = policy;
        form.conflict = false;
        form.error = None;
        self.confirm_create()
    }

    // ---- 面板：解压 ----

    /// 打开解压面板（主按钮、⏎、快捷操作都走这里）。
    pub fn begin_extract(&mut self) {
        let Some(archive) = &self.archive else {
            self.notice = Some(Notice::info("请先打开一个压缩包。"));
            return;
        };
        let only = if self.selection.is_empty() {
            None
        } else {
            Some(self.selection.iter().cloned().collect())
        };
        let form = ExtractForm::new(archive, only, self.last_extract_dir.as_deref());
        self.sheet = Some(Sheet::Extract(Box::new(form)));
    }

    pub fn extract_form_mut(&mut self) -> Option<&mut ExtractForm> {
        match self.sheet.as_mut() {
            Some(Sheet::Extract(form)) => Some(form),
            _ => None,
        }
    }

    /// 确认解压：返回任务参数（真正执行由 UI 在后台完成）。
    pub fn confirm_extract(&mut self) -> Option<(ExtractOptions, String)> {
        let (options, password, destination) = {
            let form = self.extract_form_mut()?;
            form.apply_destination_input();
            (
                form.to_options(),
                // 取走而不是克隆：面板随即关闭，少一份明文副本（LS-09）。
                std::mem::take(&mut form.password),
                form.destination.clone(),
            )
        };
        self.last_extract_dir = Some(destination.clone());
        self.settings.last_extract_dir = Some(destination);
        self.mark_settings_dirty();
        self.sheet = None;
        Some((options, password))
    }

    /// 「询问」策略的逐项冲突复核（报告 §3.6）。
    ///
    /// - 没有冲突：返回 `Some(options)`，调用方直接开始解压；
    /// - 有冲突：打开逐项选择面板并返回 `None`，用户选择后走
    ///   [`Self::confirm_conflicts`]。
    pub fn review_extract_conflicts(
        &mut self,
        options: ExtractOptions,
        password: String,
        open_when_done: bool,
    ) -> Option<(ExtractOptions, String)> {
        if options.overwrite != OverwritePolicy::Ask {
            return Some((options, password));
        }
        let conflicts = match &self.archive {
            Some(archive) => lumen_archive::find_conflicts(archive, &options),
            None => Vec::new(),
        };
        if conflicts.is_empty() {
            return Some((options, password));
        }
        // 默认「替换」：用户已经在解压面板看到过会冲突的提示，这里给出明确默认值，
        // 每一项仍可单独改（这正是「询问」应做的事）。
        let items = conflicts
            .into_iter()
            .map(|path| ConflictChoice {
                path,
                policy: OverwritePolicy::Replace,
            })
            .collect();
        self.sheet = Some(Sheet::Conflicts(Box::new(ConflictForm {
            items,
            options,
            password: SecretString::new(password),
            open_when_done,
        })));
        None
    }

    pub fn conflict_form_mut(&mut self) -> Option<&mut ConflictForm> {
        match self.sheet.as_mut() {
            Some(Sheet::Conflicts(form)) => Some(form),
            _ => None,
        }
    }

    /// 逐项选择完成：把策略写进解压参数并返回（含密码与「完成后打开」）。
    pub fn confirm_conflicts(&mut self) -> Option<(ExtractOptions, String, bool)> {
        let form = match self.sheet.take() {
            Some(Sheet::Conflicts(form)) => form,
            other => {
                self.sheet = other;
                return None;
            }
        };
        let ConflictForm {
            items,
            mut options,
            mut password,
            open_when_done,
        } = *form;
        options.overwrite = OverwritePolicy::Ask;
        options.conflict_policies = items
            .into_iter()
            .map(|item| (item.path, item.policy))
            .collect();
        // 取走密码，避免表单销毁时再清一次同一个缓冲区。
        let taken = password.take();
        Some((options, taken, open_when_done))
    }

    // ---- 面板：打开 ----

    pub fn begin_open(&mut self, directory: PathBuf) {
        self.sheet = Some(Sheet::Open(Box::new(OpenForm::new(directory))));
    }

    pub fn open_form_mut(&mut self) -> Option<&mut OpenForm> {
        match self.sheet.as_mut() {
            Some(Sheet::Open(form)) => Some(form),
            _ => None,
        }
    }

    pub fn close_sheet(&mut self) {
        // 密码只活在面板里：关闭时先覆盖缓冲区再丢弃，不留在堆上（LS-09）。
        if let Some(Sheet::Create(mut form)) = self.sheet.take() {
            lumen_core::wipe_secret(&mut form.password);
            lumen_core::wipe_secret(&mut form.password_confirm);
            drop(form);
        }
        self.sheet = None;
    }

    // ---- 文本输入 ----

    /// 面板里可编辑的文本框。UI 侧把按键事件映射到这些字段。
    pub fn field_mut(&mut self, field: Field) -> Option<&mut String> {
        match field {
            Field::CreateName => self.create_form_mut().map(|form| &mut form.name),
            Field::CreateSources => self.create_form_mut().map(|form| &mut form.sources_input),
            Field::CreateDirectory => self.create_form_mut().map(|form| &mut form.directory_input),
            Field::CreatePassword => self.create_form_mut().map(|form| &mut form.password),
            Field::CreatePasswordConfirm => self
                .create_form_mut()
                .map(|form| &mut form.password_confirm),
            Field::ExtractDestination => self
                .extract_form_mut()
                .map(|form| &mut form.destination_input),
            Field::ExtractPassword => self.extract_form_mut().map(|form| &mut form.password),
            Field::OpenLocation => self.open_form_mut().map(|form| &mut form.input),
            // 关键修复（报告 §3.4）：密码面板的输入属于 PasswordForm，而不是解压面板。
            Field::PasswordPrompt => match self.sheet.as_mut() {
                Some(Sheet::Password(form)) => Some(&mut form.input),
                _ => None,
            },
            Field::PreviewPassword => Some(&mut self.preview_password),
        }
    }

    pub fn field_text(&self, field: Field) -> Option<&str> {
        match field {
            Field::CreateName => match &self.sheet {
                Some(Sheet::Create(form)) => Some(&form.name),
                _ => None,
            },
            Field::CreateSources => match &self.sheet {
                Some(Sheet::Create(form)) => Some(&form.sources_input),
                _ => None,
            },
            Field::CreateDirectory => match &self.sheet {
                Some(Sheet::Create(form)) => Some(&form.directory_input),
                _ => None,
            },
            Field::CreatePassword => match &self.sheet {
                Some(Sheet::Create(form)) => Some(&form.password),
                _ => None,
            },
            Field::CreatePasswordConfirm => match &self.sheet {
                Some(Sheet::Create(form)) => Some(&form.password_confirm),
                _ => None,
            },
            Field::ExtractDestination => match &self.sheet {
                Some(Sheet::Extract(form)) => Some(&form.destination_input),
                _ => None,
            },
            Field::ExtractPassword => match &self.sheet {
                Some(Sheet::Extract(form)) => Some(&form.password),
                _ => None,
            },
            Field::OpenLocation => match &self.sheet {
                Some(Sheet::Open(form)) => Some(&form.input),
                _ => None,
            },
            Field::PasswordPrompt => match &self.sheet {
                Some(Sheet::Password(form)) => Some(&form.input),
                _ => None,
            },
            Field::PreviewPassword => Some(&self.preview_password),
        }
    }

    /// 输入组件回写：把某个字段的最终文本写进表单。
    ///
    /// 编辑逻辑（光标、选区、IME）全部在 `crate::input` 里，这里只负责落盘到表单。
    pub fn set_field_text(&mut self, field: Field, text: &str) {
        if let Some(value) = self.field_mut(field) {
            if value != text {
                value.clear();
                value.push_str(text);
            }
        }
    }

    /// 面板打开时应该自动聚焦的字段。
    pub fn sheet_primary_field(&self) -> Option<Field> {
        self.sheet.as_ref().and_then(Sheet::primary_field)
    }

    /// 当前面板包含的输入字段（按 Tab 顺序）。
    pub fn sheet_fields(&self) -> &'static [Field] {
        self.sheet.as_ref().map(Sheet::fields).unwrap_or(&[])
    }

    /// Tab / Shift+Tab：返回相对 `current` 的下一个字段（纯函数，便于测试）。
    pub fn next_field(&self, current: Option<Field>, delta: isize) -> Option<Field> {
        let fields = self.sheet_fields();
        if fields.is_empty() {
            return None;
        }
        let position = current.and_then(|field| fields.iter().position(|item| *item == field));
        let index = match position {
            Some(index) => (index as isize + delta).rem_euclid(fields.len() as isize) as usize,
            None => 0,
        };
        Some(fields[index])
    }

    // ---- 预览 ----

    pub fn begin_preview(&mut self) {
        let Some(entry) = self.selected_entries().first().copied() else {
            return;
        };
        let preview = PreviewState::loading(entry);
        self.preview = Some(preview);
    }

    pub fn close_preview(&mut self) {
        self.preview = None;
    }

    /// 把读到的预览内容写入状态（只在该条目仍然是当前预览时生效）。
    pub fn apply_preview(
        &mut self,
        entry_path: &str,
        text: Option<String>,
        truncated: bool,
        error: Option<String>,
    ) {
        if let Some(preview) = self.preview.as_mut() {
            if preview.entry_path == entry_path {
                preview.text = text;
                preview.truncated = truncated;
                preview.error = error;
            }
        }
    }

    /// 把读到的图片字节写入状态（只在该条目仍然是当前预览时生效）。
    pub fn apply_preview_image(
        &mut self,
        entry_path: &str,
        bytes: Option<Vec<u8>>,
        error: Option<String>,
    ) {
        if let Some(preview) = self.preview.as_mut() {
            if preview.entry_path == entry_path {
                preview.image_bytes = bytes;
                preview.error = error;
            }
        }
    }

    /// 浮动条「预览」按钮是否可用（规格 5.4：无选中或多选时禁用）。
    pub fn can_preview(&self) -> bool {
        if self.selection.len() != 1 {
            return false;
        }
        self.selected_entries()
            .first()
            .map(|entry| !entry.is_dir())
            .unwrap_or(false)
    }

    // ---- 任务面板 ----

    pub fn toggle_task_center(&mut self) {
        self.tasks.visible = !self.tasks.visible;
    }

    /// 登记一个任务（真正执行由 UI 在后台完成）。
    ///
    /// 不再自动弹出任务面板（报告 §3.6）：面板遮住检查器且不会自动收起，
    /// 用户需要时从顶栏「任务」打开即可。
    pub fn begin_task(
        &mut self,
        kind: TaskKind,
        title: String,
        subtitle: String,
    ) -> (TaskId, CancelToken, Arc<Mutex<JobShared>>) {
        self.prune_tasks();
        let id = self.tasks.queue.submit(kind, title.clone());
        let state = self.tasks.queue.get(id).map(|record| record.state.clone());
        let cancel = CancelToken::new();
        let shared = Arc::new(Mutex::new(JobShared::default()));
        self.tasks.items.push(TaskItem {
            id,
            kind,
            title,
            subtitle,
            state: state.unwrap_or(TaskState::Running),
            progress: TaskProgress::default(),
            cancel: cancel.clone(),
            shared: shared.clone(),
            started: None,
            speed: None,
            message: None,
        });
        (id, cancel, shared)
    }

    /// 任务历史只保留最近 [`MAX_TASK_HISTORY`] 条（报告 §3.6「任务 8」无限累加）。
    fn prune_tasks(&mut self) {
        const MAX_TASK_HISTORY: usize = 20;
        while self.tasks.items.len() >= MAX_TASK_HISTORY {
            let Some(index) = self
                .tasks
                .items
                .iter()
                .position(|item| !item.state.is_active())
            else {
                break;
            };
            self.tasks.items.remove(index);
        }
    }

    /// 后台进度采样 → 状态（UI 每 120ms 调一次）。
    pub fn apply_job_progress(&mut self, id: TaskId, progress: TaskProgress) {
        if let Some(item) = self.tasks.item_mut(id) {
            let now = Instant::now();
            let started = *item.started.get_or_insert(now);
            if let Some(text) = &progress.current_item {
                item.subtitle = text.clone();
            }
            let elapsed = now.duration_since(started).as_secs_f64();
            if elapsed > 0.5 && progress.processed_bytes > 0 {
                item.speed = Some(progress.processed_bytes as f64 / elapsed);
            }
            item.progress = progress;
        }
        if let Some(progress) = self.tasks.item(id).map(|item| item.progress.clone()) {
            self.tasks.queue.update_progress(id, progress);
        }
    }

    /// 任务结束：更新结论与提示（由 UI 在后台任务完成后调用）。
    pub fn finish_job(&mut self, id: TaskId, outcome: JobOutcome) {
        match &outcome {
            JobOutcome::Extracted(Ok(extract)) => {
                let summary = if extract.has_failures() {
                    format!(
                        "已完成，其中 {} 个项目未能解压",
                        units::format_count(extract.failed.len() as u64)
                    )
                } else if extract.skipped > 0 {
                    format!(
                        "已解压 {} 个项目，跳过 {} 个同名项目",
                        units::format_count(extract.written as u64),
                        units::format_count(extract.skipped as u64)
                    )
                } else {
                    format!(
                        "已解压 {} 个项目到 {}",
                        units::format_count(extract.written as u64),
                        extract.destination.display()
                    )
                };
                if extract.has_failures() {
                    // 报告 §3.6：失败项必须写清原因（路径 + 具体错误），不能只有一句「未能解压」。
                    let first = &extract.failed[0];
                    let detail = format!(
                        "“{}”：{}",
                        first.path,
                        first.error.detail().trim_end_matches('。')
                    );
                    self.tasks.queue.fail(id, format!("{summary}。{detail}"));
                    self.notice = Some(Notice::danger(summary.clone()));
                    self.tasks.last_summary = Some(format!("{summary}。{detail}"));
                } else {
                    self.tasks.queue.complete(id);
                    let destination = extract.destination.clone();
                    self.notice = Some(Notice::success(summary.clone(), Some(destination)));
                    self.tasks.last_summary = Some(summary.clone());
                }
                let message = self.tasks.last_summary.clone();
                if let Some(item) = self.tasks.item_mut(id) {
                    item.message = message;
                }
            }
            JobOutcome::Extracted(Err(error)) => self.record_job_error(id, error),
            JobOutcome::Created(Ok(created)) => {
                let summary = format!(
                    "已创建 {}（{}）",
                    created
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    units::format_bytes(created.bytes_out)
                );
                self.tasks.queue.complete(id);
                self.notice = Some(Notice::success(summary.clone(), Some(created.path.clone())));
                self.tasks.last_summary = Some(summary.clone());
                if let Some(item) = self.tasks.item_mut(id) {
                    item.message = Some(summary);
                }
            }
            JobOutcome::Created(Err(error)) => self.record_job_error(id, error),
            JobOutcome::Verified(Ok(verified)) => {
                if verified.is_ok() {
                    let summary = format!(
                        "校验通过：{} 个条目",
                        units::format_count(verified.entries as u64)
                    );
                    self.tasks.queue.complete(id);
                    self.notice = Some(Notice::success(summary.clone(), None));
                    self.tasks.last_summary = Some(summary.clone());
                    if let Some(item) = self.tasks.item_mut(id) {
                        item.message = Some(summary);
                    }
                } else {
                    // 失败条目必须写清「路径 + 原因」，并且使用 VF-01（范围 3.7）。
                    let first = verified
                        .first_failure()
                        .map(|failure| failure.path.clone())
                        .unwrap_or_default();
                    let summary = format!(
                        "校验失败：{} 个条目损坏",
                        units::format_count(verified.failure_count as u64)
                    );
                    let detail = format!("VF-01：首个失败条目“{first}”");
                    self.tasks.queue.fail(id, format!("{summary}。{detail}"));
                    self.notice = Some(Notice::danger(summary.clone()));
                    self.tasks.last_summary = Some(format!("{summary}。{detail}"));
                    if let Some(item) = self.tasks.item_mut(id) {
                        item.message = Some(format!("{summary}。{detail}"));
                    }
                }
            }
            JobOutcome::Verified(Err(error)) => self.record_job_error(id, error),
        }
        let next_state = self
            .tasks
            .queue
            .get(id)
            .map(|record| record.state.clone())
            .unwrap_or(TaskState::Done);
        if let Some(item) = self.tasks.item_mut(id) {
            if item.state.is_active() {
                item.state = next_state;
            }
        }
    }

    /// 失败/取消的统一收尾（取消不算错误，只提示已清理）。
    fn record_job_error(&mut self, id: TaskId, error: &LumenError) {
        if error.code() == ErrorCode::TaskCancelled {
            tracing::info!("任务已取消");
            self.tasks.queue.cancel(id);
            let text = "已取消，未完成的文件已清理".to_string();
            self.notice = Some(Notice::info(text.clone()));
            self.tasks.last_summary = Some(text.clone());
            if let Some(item) = self.tasks.item_mut(id) {
                item.state = TaskState::Cancelled;
                item.message = Some(text);
            }
            return;
        }
        let text = format!("{}：{}", error.code().title(), error.detail());
        self.tasks.queue.fail(id, text.clone());
        self.notice = Some(Notice::danger(text.clone()));
        self.tasks.last_summary = Some(text.clone());
        if let Some(item) = self.tasks.item_mut(id) {
            item.state = TaskState::Failed(text.clone());
            item.message = Some(text);
        }
    }

    /// 任务中心里的任务行文案（规格 9.3）。
    pub fn task_progress_text(&self, id: TaskId) -> String {
        let Some(item) = self.tasks.item(id) else {
            return String::new();
        };
        let pair =
            units::format_bytes_pair(item.progress.processed_bytes, item.progress.total_bytes);
        let mut parts = vec![pair];
        if let Some(speed) = units::format_speed(item.speed) {
            parts.push(speed);
        }
        if let Some(eta) = eta_seconds(&item.progress, item.speed) {
            parts.push(units::format_eta(Some(eta)));
        } else if item.state == TaskState::Running {
            parts.push(units::format_eta(None));
        }
        parts.join(" · ")
    }
}

/// 压缩包根目录只有一个文件夹时不需要再建子文件夹（规格 6.7 智能默认）。
pub fn smart_subfolder_default(archive: &Archive) -> bool {
    let roots: Vec<&EntryMeta> = direct_children(archive.entries(), "");
    !(roots.len() == 1 && roots[0].is_dir())
}

/// 由进度与速度估算剩余秒数。
pub fn eta_seconds(progress: &TaskProgress, speed: Option<f64>) -> Option<u64> {
    let total = progress.total_bytes.filter(|total| *total > 0)?;
    let speed = speed.filter(|speed| *speed > 0.0)?;
    let remaining = total.saturating_sub(progress.processed_bytes) as f64;
    Some((remaining / speed).ceil() as u64)
}

/// 条目行的次要信息（列表视图「修改时间」列）。
pub fn modified_label(entry: &EntryMeta) -> String {
    match entry.modified_unix {
        Some(seconds) => units::format_datetime(seconds),
        None => "—".to_string(),
    }
}

/// 检查器「项目详情」的属性行。
pub fn entry_properties(entry: &EntryMeta) -> Vec<(&'static str, String)> {
    let mut rows = vec![("类型", type_label(entry))];
    if entry.is_dir() {
        rows.push(("大小", "—".to_string()));
    } else {
        rows.push(("大小", units::format_bytes(entry.size)));
    }
    if let Some(compressed) = entry.compressed_size {
        rows.push(("压缩后", units::format_bytes(compressed)));
    }
    rows.push(("修改时间", modified_label(entry)));
    if let Some(crc) = entry.crc32 {
        rows.push(("CRC-32", format!("{crc:08X}")));
    }
    if entry.encrypted {
        rows.push(("加密", "是".to_string()));
    }
    rows
}

/// 检查器「多选详情」的合计信息。
pub fn selection_summary(entries: &[&EntryMeta]) -> Vec<(&'static str, String)> {
    let files = entries.iter().filter(|entry| !entry.is_dir()).count();
    let dirs = entries.iter().filter(|entry| entry.is_dir()).count();
    let bytes: u64 = entries.iter().map(|entry| entry.size).sum();
    let encrypted = entries.iter().any(|entry| entry.encrypted);
    vec![
        (
            "合计大小",
            if entries.len() > 200 {
                "计算中…".to_string()
            } else {
                units::format_bytes(bytes)
            },
        ),
        (
            "内容",
            format!(
                "{} 个文件 · {} 个文件夹",
                units::format_count(files as u64),
                units::format_count(dirs as u64)
            ),
        ),
        (
            "含加密条目",
            if encrypted { "是" } else { "否" }.to_string(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_archive::{create_archive, NullProgress};

    fn sample_state() -> (tempfile::TempDir, AppState) {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("照片集");
        std::fs::create_dir_all(source.join("照片")).expect("mkdir");
        std::fs::write(source.join("说明.txt"), b"hello").expect("write");
        std::fs::write(source.join("照片/a.txt"), b"a").expect("write");
        std::fs::write(source.join("照片/b.txt"), b"bb").expect("write");

        let zip_path = temp.path().join("pack.zip");
        create_archive(
            &CreateOptions::new(zip_path.clone(), vec![source]),
            &NullProgress,
            &CancelToken::new(),
        )
        .expect("create zip");

        let state = AppState::load(&zip_path).expect("load");
        (temp, state)
    }

    #[test]
    fn sheets_expose_primary_field_and_tab_order() {
        let (_temp, mut state) = sample_state();
        state.sheet = Some(Sheet::Password(PasswordForm::new(PathBuf::from(
            "/tmp/a.7z",
        ))));
        assert_eq!(state.sheet_primary_field(), Some(Field::PasswordPrompt));

        state.sheet = Some(Sheet::Create(Box::new(CreateForm::new(
            vec![PathBuf::from("/tmp/a.txt")],
            PathBuf::from("/tmp"),
        ))));
        assert_eq!(state.sheet_primary_field(), Some(Field::CreateName));
        assert_eq!(
            state.next_field(Some(Field::CreateName), 1),
            Some(Field::CreateSources)
        );
        assert_eq!(
            state.next_field(Some(Field::CreateName), -1),
            Some(Field::CreateDirectory)
        );
        assert_eq!(state.next_field(None, 1), Some(Field::CreateName));
    }

    #[test]
    fn password_prompt_writes_into_password_sheet() {
        // 报告 §3.4 的根因：密码框曾映射到解压面板，输入被静默丢弃。
        let (_temp, mut state) = sample_state();
        state.sheet = Some(Sheet::Password(PasswordForm::new(PathBuf::from(
            "/tmp/encrypted-header.7z",
        ))));
        state.set_field_text(Field::PasswordPrompt, "secret123");
        assert_eq!(state.field_text(Field::PasswordPrompt), Some("secret123"));
        let (_, taken, _) = state.take_password_input().expect("取走密码");
        assert_eq!(taken, "secret123");
        // 取走后字段必须清空，避免面板重开时还显示上次的密码。
        assert_eq!(state.field_text(Field::PasswordPrompt), Some(""));
    }

    #[test]
    fn set_field_text_replaces_form_value() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("资料");
        std::fs::create_dir_all(&source).expect("mkdir");
        let mut state = AppState::new();
        state.begin_create(vec![source], temp.path().to_path_buf());

        state.set_field_text(Field::CreateName, "报告");
        assert_eq!(state.field_text(Field::CreateName), Some("报告"));
        // 多次回写同一个值不会产生重复内容。
        state.set_field_text(Field::CreateName, "报告");
        assert_eq!(state.field_text(Field::CreateName), Some("报告"));
        state.set_field_text(Field::CreateName, "");
        assert_eq!(state.field_text(Field::CreateName), Some(""));
    }

    #[test]
    fn root_lists_folder_first() {
        let (_temp, state) = sample_state();
        let entries = state.visible_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name(), "照片集");
        assert!(entries[0].is_dir());
    }

    #[test]
    fn navigate_into_folder_and_back() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        let names: Vec<_> = state.visible_entries().iter().map(|e| e.name()).collect();
        assert_eq!(names, vec!["照片", "说明.txt"]);

        state.go_up();
        assert_eq!(state.current_dir, "");
    }

    #[test]
    fn status_text_reflects_selection() {
        let (_temp, mut state) = sample_state();
        assert_eq!(state.status_text(), "1 个项目");
        state.enter_dir("照片集");
        state.select_only("照片集/说明.txt");
        assert!(state.status_text().starts_with("已选 1 项"));
        assert_eq!(state.primary_action_label(), "解压所选");
    }

    #[test]
    fn breadcrumbs_track_nested_paths() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        assert_eq!(state.crumbs(), vec!["".to_string(), "照片集".to_string()]);
    }

    #[test]
    fn image_preview_keeps_bytes_only_for_current_entry() {
        // 图片预览（BR-08）：字节与错误都只写回当前预览的条目。
        let (_temp, mut state) = sample_state();
        state.preview = Some(PreviewState {
            entry_path: "pic.png".to_string(),
            title: "pic.png".to_string(),
            kind: PreviewKind::Image,
            text: None,
            image_bytes: None,
            truncated: false,
            total_bytes: 4,
            error: None,
        });

        state.apply_preview_image("pic.png", Some(vec![1, 2, 3]), None);
        assert_eq!(
            state.preview.as_ref().unwrap().image_bytes.as_deref(),
            Some([1u8, 2, 3].as_slice())
        );

        // 条目已切换：迟到的读取结果不应覆盖当前预览。
        state.apply_preview_image("other.png", Some(vec![9]), None);
        assert_eq!(
            state.preview.as_ref().unwrap().image_bytes.as_deref(),
            Some([1u8, 2, 3].as_slice())
        );

        state.apply_preview_image("pic.png", None, Some("解码失败".to_string()));
        assert_eq!(
            state.preview.as_ref().unwrap().error.as_deref(),
            Some("解码失败")
        );
    }

    #[test]
    fn forms_mask_and_wipe_passwords() {
        // LS-09：Debug 不得泄露密码，取走输入后表单里不再保留明文。
        let (_temp, state) = sample_state();
        let archive = state.archive.as_ref().expect("archive");
        let mut form = ExtractForm::new(archive, None, None);
        form.password = "hunter2".to_string();
        let debug = format!("{form:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("***"), "{debug}");

        let mut password_form = PasswordForm::new(PathBuf::from("/tmp/加密.zip"));
        password_form.input = "hunter2".to_string();
        let debug = format!("{password_form:?}");
        assert!(!debug.contains("hunter2"), "{debug}");

        let mut state = state;
        state.sheet = Some(Sheet::Password(password_form));
        let (_, taken, _) = state.take_password_input().expect("取走输入");
        assert_eq!(taken, "hunter2");
        assert!(matches!(
            &state.sheet,
            Some(Sheet::Password(form)) if form.input.is_empty()
        ));
    }

    #[test]
    fn password_sheet_reports_background_result() {
        // LS-B3-01：密码校验在后台线程完成，结果回传后由状态收尾。
        let (_temp, mut state) = sample_state();
        state.sheet = Some(Sheet::Password(PasswordForm::new(PathBuf::from(
            "/tmp/加密.zip",
        ))));
        let wrong = lumen_core::LumenError::new(ErrorCode::OpenPasswordRequired, "密码错误");
        assert!(state.apply_password_result(Err(wrong)));
        match &state.sheet {
            Some(Sheet::Password(form)) => {
                assert_eq!(form.attempts, 1, "失败一次要计数");
                assert!(form.error.is_some(), "面板要显示失败原因");
                assert!(form.input.is_empty(), "交出去的密码不能留在表单里");
            }
            other => panic!("密码错误时面板应保持打开：{other:?}"),
        }

        // 密码正确：替换压缩包并关闭面板。
        let archive = state.archive.take().expect("archive");
        assert!(state.apply_password_result(Ok(archive)));
        assert!(state.sheet.is_none(), "打开成功后密码面板要关闭");
        assert!(state.has_archive());
    }

    #[test]
    fn history_supports_back_and_forward() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        state.enter_dir("照片集/照片");
        assert!(state.can_go_back());
        state.go_back();
        assert_eq!(state.current_dir, "照片集");
        assert!(state.can_go_forward());
        state.go_forward();
        assert_eq!(state.current_dir, "照片集/照片");
        assert!(!state.can_go_forward());
    }

    #[test]
    fn selection_supports_toggle_and_range() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        let entries: Vec<String> = state
            .visible_entries()
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        assert_eq!(entries.len(), 2);

        state.select_only(&entries[0]);
        state.toggle_selection(&entries[1]);
        assert_eq!(state.selection.len(), 2);
        state.toggle_selection(&entries[1]);
        assert_eq!(state.selection.len(), 1);

        state.select_only(&entries[0]);
        state.select_range_to(&entries[1]);
        assert_eq!(state.selection.len(), 2);

        state.select_all();
        assert_eq!(state.selection.len(), 2);
        state.clear_selection();
        assert!(state.selection.is_empty());
    }

    #[test]
    fn sorting_changes_visible_order() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集/照片");
        state.apply_sort(SortKey::Size);
        let sizes: Vec<u64> = state
            .visible_entries()
            .iter()
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.size)
            .collect();
        assert_eq!(
            sizes,
            vec![2, 1],
            "按大小默认从大到小（b.txt 2B, a.txt 1B）"
        );
    }

    #[test]
    fn create_form_suggests_name_and_preset() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("照片集");
        std::fs::create_dir_all(&source).expect("mkdir");
        let mut state = AppState::new();
        state.begin_create(vec![source], temp.path().to_path_buf());

        let form = state.create_form_mut().expect("create form");
        assert_eq!(form.name, "照片集");
        assert_eq!(form.destination(), temp.path().join("照片集.zip"));
        form.apply_purpose(PurposePreset::Smallest);
        assert_eq!(form.level, CompressionLevel::Smallest);
        assert!(!form.clean_macos);
        assert_eq!(form.overview()[0], ("格式", "ZIP".to_string()));
    }

    #[test]
    fn create_form_replaces_illegal_characters_on_blur() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("资料");
        std::fs::create_dir_all(&source).expect("mkdir");
        let mut state = AppState::new();
        state.begin_create(vec![source], temp.path().to_path_buf());

        let form = state.create_form_mut().expect("form");
        form.name = "报告:2026".to_string();
        form.apply_name_fix();
        assert_eq!(form.name, "报告_2026");
        assert!(form.name_notice.is_some());
    }

    #[test]
    fn create_conflict_requires_resolution() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("资料");
        std::fs::create_dir_all(&source).expect("mkdir");
        std::fs::write(source.join("a.txt"), b"a").expect("write");
        let destination = temp.path().join("资料.zip");
        std::fs::write(&destination, b"existing").expect("seed");

        let mut state = AppState::new();
        state.begin_create(vec![source], temp.path().to_path_buf());
        assert!(state.confirm_create().is_none(), "冲突时不应直接开始");
        assert!(state.is_creating());
        assert!(state.create_form_mut().expect("form").conflict);

        let options = state
            .resolve_create_conflict(OverwritePolicy::KeepBoth)
            .expect("keep both");
        assert!(!state.is_creating());
        assert_eq!(options.overwrite, OverwritePolicy::KeepBoth);
        assert_eq!(options.destination, destination);
    }

    #[test]
    fn extract_form_uses_smart_subfolder_default() {
        let (_temp, mut state) = sample_state();
        let archive_name = state.archive_name();
        // 根目录只有一个文件夹 → 不再建子文件夹。
        state.begin_extract();
        let form = state.extract_form_mut().expect("extract form");
        assert!(!form.create_subfolder);
        assert_eq!(form.only, None);
        assert!(form.title(&archive_name).starts_with("解压"));
    }

    #[test]
    fn extract_selection_becomes_only_list() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        state.select_only("照片集/说明.txt");
        state.begin_extract();
        let form = state.extract_form_mut().expect("form");
        assert_eq!(form.only, Some(vec!["照片集/说明.txt".to_string()]));
        assert!(form.title("pack.zip").contains("1 个所选项目"));

        let (options, _) = state.confirm_extract().expect("options");
        assert!(options.only.is_some());
        assert!(state.has_archive());
    }

    #[test]
    fn task_board_tracks_progress_and_summary() {
        let (_temp, mut state) = sample_state();
        let (id, _cancel, _shared) = state.begin_task(
            TaskKind::Extract,
            "正在解压 pack.zip".to_string(),
            "到 下载".to_string(),
        );
        state.apply_job_progress(
            id,
            TaskProgress {
                processed_items: 1,
                total_items: Some(2),
                processed_bytes: 500,
                total_bytes: Some(1_000),
                current_item: Some("照片集/a.txt".to_string()),
                ..Default::default()
            },
        );
        assert!(state.task_progress_text(id).contains("500 B / 1.0 KB"));
        assert_eq!(state.tasks.item(id).unwrap().subtitle, "照片集/a.txt");

        state.finish_job(
            id,
            JobOutcome::Created(Ok(CreateOutcome {
                path: PathBuf::from("/tmp/照片集.zip"),
                format: ArchiveFormat::Zip,
                entries: 3,
                bytes_in: 100,
                bytes_out: 90,
                encrypted: false,
                verified: true,
            })),
        );
        assert_eq!(state.tasks.item(id).unwrap().state, TaskState::Done);
        assert_eq!(
            state.notice.as_ref().map(|notice| notice.kind),
            Some(NoticeKind::Success)
        );
    }

    #[test]
    fn failed_extract_reports_partial_failure() {
        let (_temp, mut state) = sample_state();
        let (id, _cancel, _shared) = state.begin_task(
            TaskKind::Extract,
            "正在解压".to_string(),
            "到 下载".to_string(),
        );
        let outcome = ExtractOutcome {
            destination: PathBuf::from("/tmp/out"),
            written: 2,
            skipped: 0,
            failed: vec![lumen_archive::FailedEntry {
                path: "../escape.txt".to_string(),
                error: LumenError::new(ErrorCode::ExtractPathUnsafe, "路径不安全"),
            }],
        };
        state.finish_job(id, JobOutcome::Extracted(Ok(outcome)));
        assert!(matches!(
            state.tasks.item(id).unwrap().state,
            TaskState::Failed(_)
        ));
        assert!(state
            .notice
            .as_ref()
            .map(|notice| notice.text.contains("1 个项目未能解压"))
            .unwrap_or(false));
    }

    #[test]
    fn drop_intent_routes_archives_and_folders() {
        assert_eq!(
            classify_drop(&[PathBuf::from("/tmp/a.zip")]),
            DropIntent::OpenArchive(PathBuf::from("/tmp/a.zip"))
        );
        assert_eq!(
            classify_drop(&[PathBuf::from("/tmp/照片")]),
            DropIntent::CreateArchive(vec![PathBuf::from("/tmp/照片")])
        );
        assert_eq!(classify_drop(&[]), DropIntent::Ignore);
    }

    #[test]
    fn preview_requires_single_file_selection() {
        let (_temp, mut state) = sample_state();
        assert!(!state.can_preview());
        state.enter_dir("照片集");
        state.select_only("照片集/说明.txt");
        assert!(state.can_preview());
        state.begin_preview();
        assert_eq!(state.preview.as_ref().unwrap().kind, PreviewKind::Text);
        assert!(state.preview.as_ref().unwrap().text.is_none());

        state.apply_preview("照片集/说明.txt", Some("hello".into()), false, None);
        assert_eq!(
            state.preview.as_ref().unwrap().text.as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn error_panel_explains_recovery() {
        let error = LumenError::new(ErrorCode::OpenCorrupted, "这个文件不是有效的 ZIP 压缩包。");
        let panel = ErrorPanel::from_error(&error, Some(PathBuf::from("/tmp/a.zip")));
        assert_eq!(panel.code, "OPEN-02");
        assert!(!panel.recovery.is_empty());
        assert_eq!(panel.retry, Some(PathBuf::from("/tmp/a.zip")));
    }

    #[test]
    fn modified_label_is_dash_when_unknown() {
        let entry = EntryMeta {
            path: "a.txt".to_string(),
            kind: lumen_core::EntryKind::File,
            size: 1,
            compressed_size: None,
            modified_unix: None,
            encrypted: false,
            crc32: None,
        };
        assert_eq!(modified_label(&entry), "—");
        assert!(entry_properties(&entry)
            .iter()
            .any(|(key, _)| *key == "类型"));
    }

    #[test]
    fn selection_summary_counts_items() {
        let (_temp, mut state) = sample_state();
        state.enter_dir("照片集");
        state.select_all();
        let selected = state.selected_entries();
        let summary = selection_summary(&selected);
        assert!(summary[1].1.contains("个文件"));
        assert_eq!(summary[2].0, "含加密条目");
    }

    #[test]
    fn request_verify_needs_an_open_archive() {
        let mut state = AppState::new();
        assert!(state.request_verify().is_none());
        assert_eq!(
            state.notice.as_ref().map(|notice| notice.kind),
            Some(NoticeKind::Info)
        );
    }

    #[test]
    fn request_verify_returns_path_for_plain_archive() {
        let (_temp, mut state) = sample_state();
        let request = state.request_verify().expect("明文包应直接校验");
        assert!(request.path.exists());
        assert!(request.password.is_empty());
        assert!(format!("{request:?}").contains("password: None"));
    }

    #[test]
    fn request_verify_asks_password_for_encrypted_archive() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("机密");
        std::fs::create_dir_all(&source).expect("mkdir");
        std::fs::write(source.join("a.txt"), b"a").expect("write");
        let target = temp.path().join("机密.zip");
        let mut options =
            CreateOptions::new(target.clone(), vec![source]).with_format(ArchiveFormat::Zip);
        options.encryption = Some(EncryptionOptions::zip("correct-horse"));
        lumen_archive::create_archive(&options, &lumen_archive::NullProgress, &CancelToken::new())
            .expect("create encrypted");

        let mut state = AppState::load(&target).expect("open without password");
        assert!(state.request_verify().is_none(), "缺密码时应先弹面板");
        match &state.sheet {
            Some(Sheet::Password(form)) => {
                assert_eq!(form.intent, PasswordIntent::Verify);
                assert_eq!(form.path, target);
            }
            other => panic!("应打开校验密码面板：{other:?}"),
        }
    }

    #[test]
    fn verify_options_take_password_out_of_request() {
        let mut request = VerifyRequest {
            path: PathBuf::from("/tmp/a.zip"),
            password: "correct-horse".to_string(),
        };
        let options = AppState::verify_options(&mut request);
        let debug = format!("{options:?}");
        assert!(debug.contains("***"), "密码必须打码：{debug}");
        assert!(
            !debug.contains("correct-horse"),
            "密码不得出现在 Debug：{debug}"
        );
        assert!(options.password.is_some());
        assert!(request.password.is_empty(), "取走后不应留下副本");

        let mut empty = VerifyRequest {
            path: PathBuf::from("/tmp/a.zip"),
            password: String::new(),
        };
        assert!(AppState::verify_options(&mut empty).password.is_none());
    }

    #[test]
    fn eta_is_computed_from_speed() {
        let progress = TaskProgress {
            processed_bytes: 5_000,
            total_bytes: Some(10_000),
            ..Default::default()
        };
        assert_eq!(eta_seconds(&progress, Some(1_000.0)), Some(5));
        assert_eq!(eta_seconds(&progress, None), None);
        assert_eq!(eta_seconds(&TaskProgress::default(), Some(10.0)), None);
    }
}
