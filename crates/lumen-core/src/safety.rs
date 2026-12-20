//! 路径安全。
//!
//! 所有解压与创建入口都必须先过这里（规格 10.2、QA-01）：
//! - 拒绝绝对路径、盘符、UNC、`..`
//! - 归一化 `\` 为 `/`（部分 Windows 工具生成的 ZIP 使用反斜杠）
//! - 拒绝 NUL/控制字符
//! - Windows 额外拒绝保留设备名与非法字符，保证「同一压缩包三端行为一致」
//!
//! 这里只做**纯字符串判定**；「落盘后是否真的在目标根目录内」还需要在
//! 提交阶段用 `fs::canonicalize` 复核（见 `lumen-archive::extract`）。

use std::path::{Component, Path, PathBuf};

use crate::error::{ErrorCode, LumenError, Result};

/// 创建时允许的条目数上限（与解压侧 `MAX_OPEN_ENTRIES` 同口径，SC-05）。
pub const MAX_CREATE_ENTRIES: usize = 100_000;

/// 创建时允许的单条路径层级上限（与解压侧 `MAX_ENTRY_DEPTH` 同口径）。
pub const MAX_CREATE_DEPTH: usize = 64;

/// 创建前的复杂度预检：条目数与层级超限时返回 `CP-06`。
///
/// 与解压侧共用同一组数字，避免「能解压但不能创建同结构的包」这种不对称。
pub fn check_create_limits(entries: usize, max_depth: usize) -> Result<()> {
    if entries > MAX_CREATE_ENTRIES {
        return Err(LumenError::new(
            ErrorCode::CreateTooComplex,
            format!(
                "待压缩内容包含超过 {} 个条目，超出当前版本的安全上限；请分批压缩。",
                MAX_CREATE_ENTRIES
            ),
        ));
    }
    if max_depth > MAX_CREATE_DEPTH {
        return Err(LumenError::new(
            ErrorCode::CreateTooComplex,
            format!(
                "待压缩内容的目录层级超过 {} 层，超出当前版本的安全上限；请降低层级后重试。",
                MAX_CREATE_DEPTH
            ),
        ));
    }
    Ok(())
}

/// 拒绝原因，便于测试与日志分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRejection {
    Empty,
    Absolute,
    ParentTraversal,
    ControlCharacter,
    WindowsReservedName,
    WindowsInvalidCharacter,
    TrailingDotOrSpace,
    ComponentTooLong,
}

impl PathRejection {
    pub const fn reason_zh(self) -> &'static str {
        match self {
            Self::Empty => "路径为空",
            Self::Absolute => "路径指向绝对位置",
            Self::ParentTraversal => "路径包含 .. 上跳",
            Self::ControlCharacter => "路径包含控制字符",
            Self::WindowsReservedName => "使用了系统保留名称",
            Self::WindowsInvalidCharacter => "包含系统不允许的字符",
            Self::TrailingDotOrSpace => "名称以点或空格结尾",
            Self::ComponentTooLong => "单级名称过长",
        }
    }
}

/// 校验并归一化包内路径。
///
/// 返回值是**相对路径**，可直接用于 `root.join(...)`。
pub fn sanitize_entry_path(raw: &str) -> Result<PathBuf> {
    sanitize(raw).map_err(|rejection| {
        LumenError::new(
            ErrorCode::ExtractPathUnsafe,
            format!("“{}”{}，为安全起见不会解压。", raw, rejection.reason_zh()),
        )
    })
}

/// 纯校验版本，方便调用方自行决定错误文案。
pub fn sanitize(raw: &str) -> std::result::Result<PathBuf, PathRejection> {
    if raw.trim().is_empty() {
        return Err(PathRejection::Empty);
    }
    if raw
        .chars()
        .any(|c| c == '\0' || (c.is_control() && c != '\t'))
    {
        return Err(PathRejection::ControlCharacter);
    }

    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(PathRejection::Absolute);
    }
    // Windows 盘符：`C:` / `C:\`
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(PathRejection::Absolute);
    }

    let mut out = PathBuf::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return Err(PathRejection::ParentTraversal),
            name => {
                validate_segment(name)?;
                out.push(name);
            }
        }
    }

    if out.as_os_str().is_empty() {
        return Err(PathRejection::Empty);
    }
    Ok(out)
}

fn validate_segment(name: &str) -> std::result::Result<(), PathRejection> {
    if name.len() > 255 {
        return Err(PathRejection::ComponentTooLong);
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(PathRejection::TrailingDotOrSpace);
    }
    if cfg!(windows) {
        if name
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(PathRejection::WindowsInvalidCharacter);
        }
        if is_windows_reserved(name) {
            return Err(PathRejection::WindowsReservedName);
        }
    }
    Ok(())
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// 判断绝对路径 `candidate` 是否位于 `root` 内。
///
/// 只做词法归一（不解析符号链接），用于「落盘前」的快速检查；
/// 提交阶段还会对真实路径 `fs::canonicalize` 后复核一次。
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    if !candidate.is_absolute() || !root.is_absolute() {
        return false;
    }
    normalize_lexically(candidate).starts_with(normalize_lexically(root))
}

/// 词法归一：消解 `.` 与 `..`，不访问文件系统。
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_traversal() {
        assert!(sanitize_entry_path("../etc/passwd").is_err());
        assert!(sanitize_entry_path("照片/../../secret.txt").is_err());
    }

    #[test]
    fn rejects_absolute_paths_and_drive_letters() {
        assert!(sanitize_entry_path("/etc/passwd").is_err());
        assert!(sanitize_entry_path("\\\\server\\share\\a.txt").is_err());
        assert!(sanitize_entry_path("C:\\Windows\\a.txt").is_err());
        assert!(sanitize_entry_path("c:relative.txt").is_err());
    }

    #[test]
    fn normalizes_backslashes_and_dot_segments() {
        let path = sanitize_entry_path("照片\\./城市\\a.jpg").expect("safe");
        assert_eq!(path, PathBuf::from("照片").join("城市").join("a.jpg"));
    }

    #[test]
    fn rejects_nul_and_control_characters() {
        assert!(sanitize_entry_path("a\0b").is_err());
        assert!(sanitize_entry_path("a\nb").is_err());
    }

    #[test]
    fn rejects_empty_and_dot_only() {
        assert!(sanitize_entry_path("").is_err());
        assert!(sanitize_entry_path("./").is_err());
    }

    #[test]
    fn is_within_accepts_children_only() {
        let root = std::env::temp_dir().join("lumen-root");
        let inside = root.join("a").join("b.txt");
        let outside = root.with_file_name("lumen-root-2").join("a");
        assert!(is_within(&root, &inside));
        assert!(!is_within(&root, &outside));
        assert!(!is_within(&root, &root.join("..").join("etc")));
        assert!(!is_within(&root, Path::new("a/b.txt")));
    }

    #[test]
    fn create_limits_accept_reasonable_inputs() {
        assert!(check_create_limits(0, 0).is_ok());
        assert!(check_create_limits(MAX_CREATE_ENTRIES, MAX_CREATE_DEPTH).is_ok());
    }

    #[test]
    fn create_limits_reject_too_many_entries_or_depth() {
        let error = check_create_limits(MAX_CREATE_ENTRIES + 1, 1).expect_err("条目数超限");
        assert_eq!(error.code(), ErrorCode::CreateTooComplex);

        let error = check_create_limits(1, MAX_CREATE_DEPTH + 1).expect_err("层级超限");
        assert_eq!(error.code(), ErrorCode::CreateTooComplex);
    }

    #[cfg(windows)]
    #[test]
    fn windows_reserved_names_are_rejected() {
        assert!(sanitize_entry_path("CON.txt").is_err());
        assert!(sanitize_entry_path("a/aux").is_err());
        assert!(sanitize_entry_path("a:b.txt").is_err());
    }
}
