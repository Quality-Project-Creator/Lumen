//! Lumen 的视图层（GPUI）。
//!
//! 分层（见 `docs/adr/0002-gpui-integration.md`）：
//! - [`theme`]：设计令牌，颜色/尺寸只在打包好的 [`theme::Theme`] 里出现一次；
//! - [`state`]：窗口状态与派生数据（可见条目、面包屑、面板字段、任务记录），不依赖 GPUI；
//! - [`root`]：把状态渲染成元素，并把点击/按键翻译成状态变更与后台任务；
//! - [`input`]：唯一的文本输入组件（官方 `EntityInputHandler` + `StyledText`）；
//! - [`components`]：无状态的视觉零件（键帽、按钮、属性行、进度条）。

pub mod animation;
pub mod components;
pub mod input;
pub mod root;
pub mod state;
pub mod theme;

pub use input::TextInput;
pub use root::LumenApp;
pub use state::{AppState, Field, Sheet};
