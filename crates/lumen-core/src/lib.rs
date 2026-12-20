//! Lumen 的领域层。
//!
//! 这里只放**与平台、UI、具体压缩库无关**的纯逻辑：
//! - 统一错误模型（错误码 + 用户可见标题 + 详情）
//! - 压缩包格式与条目元信息
//! - 路径安全规则（解压/创建共用，禁止绕过）
//! - 任务与进度状态机（最多 3 个并行）
//! - 设置、用途预设、单位格式化
//!
//! 依赖方向：`lumen-core` 不依赖任何其他 Lumen crate。

pub mod error;
pub mod format;
pub mod item;
pub mod naming;
pub mod preset;
pub mod safety;
pub mod secret;
pub mod settings;
pub mod sort;
pub mod task;
pub mod units;

pub use error::{ErrorCode, LumenError, Result, Severity};
pub use format::ArchiveFormat;
pub use item::{
    breadcrumb, direct_children, extension_of, folder_stats, is_descendant, looks_like_archive,
    preview_kind, type_label, ArchiveSummary, EntryKind, EntryMeta, FolderStats, PreviewKind,
};
pub use naming::{
    archive_stem, ensure_extension, ensure_zip_extension, sanitize_archive_name,
    suggest_archive_name, validate_archive_name, NameFix,
};
pub use preset::{CompressionLevel, OverwritePolicy, PurposePreset};
pub use safety::{
    check_create_limits, sanitize_entry_path, PathRejection, MAX_CREATE_DEPTH, MAX_CREATE_ENTRIES,
};
pub use secret::wipe_secret;
pub use settings::{Settings, SortKey, ViewMode, CURRENT_SCHEMA_VERSION};
pub use sort::SortOrder;
pub use task::{TaskId, TaskKind, TaskProgress, TaskQueue, TaskState};
