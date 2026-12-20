//! 跨平台抽象层。
//!
//! 原则（见 `docs/adr/0007-platform-abstraction.md`）：
//! - UI 与核心层只依赖这里的函数，不直接写 `#[cfg(target_os)]`；
//! - 每个平台差异都收敛成一个具名函数，便于逐端实现与测试；
//! - v0.1 只覆盖 MVP 闭环所需的「打开 → 浏览 → 解压 → 创建 ZIP」，
//!   右键菜单/文件关联等系统集成留出接口但不假装已实现。

pub mod env;
pub mod integration;
pub mod settings;
pub mod shell;
pub mod shortcuts;
pub mod window;
