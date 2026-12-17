//! 系统外壳交互：在文件管理器中显示、打开、移到废纸篓。
//!
//! 每个动作都拆成「构造命令（纯函数，可测）」+「执行」，避免测试时真的拉起文件管理器。

use std::path::{Path, PathBuf};
use std::process::Command;

use lumen_core::{ErrorCode, LumenError, Result};

/// 一条外部命令（用于测试与日志，不含敏感信息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl CommandSpec {
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }

    fn run(&self) -> std::io::Result<()> {
        Command::new(&self.program)
            .args(&self.args)
            .spawn()
            .map(|_| ())
    }
}

/// 「在文件夹中显示」对应的命令（规格 4.5）。
pub fn reveal_command(path: &Path) -> CommandSpec {
    if cfg!(target_os = "macos") {
        CommandSpec::new("open", vec!["-R".to_string(), display(path)])
    } else if cfg!(target_os = "windows") {
        CommandSpec::new("explorer", vec![format!("/select,{}", display(path))])
    } else {
        // Linux：没有统一的「选中」协议，退化为打开父目录。
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
        CommandSpec::new("xdg-open", vec![display(&parent)])
    }
}

/// 在文件管理器中显示（选中）给定路径。
pub fn reveal_in_file_manager(path: &Path) -> Result<()> {
    reveal_command(path).run().map_err(|err| {
        LumenError::new(ErrorCode::AppInternal, "无法打开文件管理器").with_source(err)
    })
}

/// 用系统默认方式打开文件或目录。
pub fn open_path(path: &Path) -> Result<()> {
    open::that(path)
        .map_err(|err| LumenError::new(ErrorCode::AppInternal, "无法打开该位置").with_source(err))
}

/// 移到系统废纸篓/回收站（规格 6.7「完成后将原压缩包移到废纸篓」）。
///
/// 危险操作：调用方必须先取得用户确认。
pub fn move_to_trash(path: &Path) -> Result<()> {
    trash::delete(path)
        .map_err(|err| LumenError::new(ErrorCode::AppInternal, "无法移到废纸篓").with_source(err))
}

/// 平台上的文件管理器名称（用于「在访达中显示」这类文案）。
pub const fn file_manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "访达"
    } else if cfg!(target_os = "windows") {
        "资源管理器"
    } else {
        "文件管理器"
    }
}

/// 平台上的废纸篓名称。
pub const fn trash_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "废纸篓"
    } else {
        "回收站"
    }
}

/// 「在{文件管理器}中显示」的完整文案。
pub fn reveal_label() -> String {
    format!("在{}中显示", file_manager_name())
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 便于测试与日志：把路径显式转换成 `PathBuf`。
pub fn as_path(path: impl Into<PathBuf>) -> PathBuf {
    path.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_command_uses_platform_tool() {
        let spec = reveal_command(Path::new("/tmp/照片集.zip"));
        if cfg!(target_os = "macos") {
            assert_eq!(spec.program, "open");
            assert_eq!(spec.args[0], "-R");
        } else if cfg!(target_os = "windows") {
            assert_eq!(spec.program, "explorer");
        } else {
            assert_eq!(spec.program, "xdg-open");
            assert_eq!(spec.args, vec!["/tmp".to_string()]);
        }
    }

    #[test]
    fn labels_are_not_empty() {
        assert!(!file_manager_name().is_empty());
        assert!(!trash_name().is_empty());
        assert!(reveal_label().starts_with("在"));
    }
}
