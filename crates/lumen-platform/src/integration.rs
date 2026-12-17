//! 系统集成（文件关联、右键菜单、命令行参数）。
//!
//! v0.1 的边界（见产品规格 6.12 与 `docs/architecture.md`）：
//! - **文件关联**：由安装包/打包脚本在安装阶段注册，应用内只读取状态、提供入口；
//! - **系统右键**（SY-03..05）：v0.2 才做，这里预留接口并明确返回「未实现」；
//! - **命令行**：启动参数只负责「打开第一个压缩包」，多开/批量在 v0.2 之后。

use lumen_core::{ErrorCode, LumenError, Result};

/// 平台对某项系统能力的支持程度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// 已实现。
    Supported,
    /// 需要安装包在安装阶段完成，应用内不可用时给出指引。
    RequiresInstaller,
    /// 尚未实现（明确告知，而不是静默失败）。
    NotImplemented,
}

impl Capability {
    pub fn explain_zh(self) -> &'static str {
        match self {
            Self::Supported => "可用",
            Self::RequiresInstaller => "由安装程序注册",
            Self::NotImplemented => "后续版本支持",
        }
    }
}

/// 文件关联能力状态。
pub const fn association_capability() -> Capability {
    Capability::RequiresInstaller
}

/// 系统右键菜单能力状态。
pub const fn context_menu_capability() -> Capability {
    Capability::NotImplemented
}

/// 请求注册文件关联。
///
/// v0.1 由安装包完成；直接调用返回可解释的错误，避免「点了没反应」。
pub fn register_associations() -> Result<()> {
    Err(LumenError::new(
        ErrorCode::AppInternal,
        "文件关联由安装程序注册；便携版请在系统设置中手动指定默认应用。",
    ))
}

/// 解析启动参数，返回需要打开的压缩包路径。
///
/// 规则：忽略可执行文件自身与以 `-` 开头的开关；只取第一个路径。
pub fn archive_argument(args: &[String]) -> Option<String> {
    args.iter()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .cloned()
}

/// 平台名称，用于「关于」与错误提示。
pub const fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_non_flag_argument_wins() {
        let args = vec![
            "lumen".to_string(),
            "--verbose".to_string(),
            "/tmp/照片集.zip".to_string(),
            "/tmp/b.zip".to_string(),
        ];
        assert_eq!(archive_argument(&args), Some("/tmp/照片集.zip".to_string()));
    }

    #[test]
    fn no_argument_returns_none() {
        assert_eq!(archive_argument(&["lumen".to_string()]), None);
    }

    #[test]
    fn capabilities_are_explicit() {
        assert_eq!(association_capability(), Capability::RequiresInstaller);
        assert_eq!(context_menu_capability(), Capability::NotImplemented);
    }
}
