//! Lumen 的压缩包能力层。
//!
//! 边界：
//! - **只做压缩包本身**：不弹窗、不读设置、不认识 GPUI；
//! - 所有解压/创建都必须经过 `extract` 与 `create`（内部模块，公开入口是
//!   [`extract_archive`] / [`create_archive`]），路径安全与暂存语义在这一层闭环；
//! - 格式后端可替换：v0.1 使用 `zip` / `tar` / `flate2` / `bzip2` / `lzma-rust2` / `sevenz-rust2`，
//!   均为纯 Rust，无需 C 工具链（见 `docs/adr/0003-archive-backends.md`）。
//!
//! 依赖方向：`lumen-archive -> lumen-core`。

mod archive;
mod cleanup;
mod create;
mod extract;
mod formats;
mod paths;
mod verify;

pub use archive::{Archive, ArchiveInfo, OpenOptions, MAX_ENTRY_DEPTH, MAX_OPEN_ENTRIES};
pub use cleanup::{
    cleanup_stale_artifacts, cleanup_stale_temp_files, open_for_times, open_temp_dir, STALE_AGE,
};
pub use create::{
    create_archive, format_label, planned_names, validate_password, CreateOptions, CreateOutcome,
    EncryptionOptions, SecretPassword,
};
pub use extract::{
    extract_archive, find_conflicts, relative_zip_path, resolve_destination, ExtractOptions,
    ExtractOutcome, FailedEntry, MAX_ENTRY_OUTPUT, MAX_OUTPUT_RATIO, MAX_TOTAL_OUTPUT,
};
pub use verify::{
    verify_archive, VerifyFailure, VerifyLimits, VerifyOptions, VerifyOutcome, MAX_VERIFY_FAILURES,
};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use lumen_core::TaskProgress;

/// 进度回调（执行层在每个条目边界调用）。
///
/// 用 `&dyn ProgressSink` 传递，UI 可以包一层 `Entity::update`，
/// 命令行/测试可以传 [`NullProgress`]。
pub trait ProgressSink: Send + Sync {
    fn report(&self, progress: TaskProgress);
}

impl<F> ProgressSink for F
where
    F: Fn(TaskProgress) + Send + Sync,
{
    fn report(&self, progress: TaskProgress) {
        self(progress);
    }
}

/// 不做任何事的进度接收器。
#[derive(Debug, Default, Clone, Copy)]
pub struct NullProgress;

impl ProgressSink for NullProgress {
    fn report(&self, _progress: TaskProgress) {}
}

/// 取消令牌：UI 点击「取消」→ `cancel()`；执行层在条目边界检查。
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

/// 统一的取消错误（`TASK-01`）。
pub(crate) fn cancelled() -> lumen_core::LumenError {
    lumen_core::LumenError::new(lumen_core::ErrorCode::TaskCancelled, "未完成的文件已清理")
}
