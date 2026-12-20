//! 压缩包命名规则（规格 6.6.2）。
//!
//! 命名看起来是 UI 细节，实际决定了「同一个包在三个平台都能解开」，
//! 因此放在领域层，创建入口与设置页共用：
//! - 名称自动生成（单文件夹、单文件、同目录多条目、跨目录多条目）；
//! - Windows 非法字符统一替换为 `_`（即使当前是 macOS/Linux，也按最严格平台处理）；
//! - 扩展名跟随格式，v0.1 固定 `.zip`。

use std::path::Path;

use crate::error::{ErrorCode, LumenError, Result};

/// 三个平台合并后的文件名非法字符（Windows 最严格）。
pub const ILLEGAL_NAME_CHARS: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// 自动命名时跨目录多选使用的公共前缀。
pub const MULTI_SOURCE_STEM: &str = "归档";

/// 名称清理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameFix {
    pub name: String,
    /// 是否替换过非法字符（UI 据此提示「已替换 Windows 不允许的字符」）。
    pub replaced: bool,
}

/// 把用户输入清理成可用文件名：非法字符换 `_`，去掉首尾空白与结尾的点。
pub fn sanitize_archive_name(input: &str) -> NameFix {
    let mut replaced = false;
    let mut out = String::with_capacity(input.len());
    for ch in input.trim().chars() {
        if ILLEGAL_NAME_CHARS.contains(&ch) || ch.is_control() {
            out.push('_');
            replaced = true;
        } else {
            out.push(ch);
        }
    }
    // Windows 不允许以点或空格结尾。
    let trimmed = out.trim_end_matches(['.', ' ']).to_string();
    if trimmed.len() != out.len() {
        replaced = true;
    }
    NameFix {
        name: trimmed,
        replaced,
    }
}

/// 确保名称带 `.zip` 扩展名（大小写不敏感）。
pub fn ensure_zip_extension(name: &str) -> String {
    ensure_extension(name, "zip")
}

/// 确保名称带指定扩展名（`ext` 不带点，例如 `zip` / `7z`）。
///
/// 若名称已带另一种归档扩展名（`.zip` / `.7z`），替换掉旧后缀而不是叠加，
/// 避免用户把格式从 ZIP 切成 7Z 后得到 `照片.zip.7z`。
pub fn ensure_extension(name: &str, ext: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let suffix = format!(".{ext}");
    if lower.ends_with(&suffix) {
        return trimmed.to_string();
    }
    for old in [".zip", ".7z"] {
        if lower.ends_with(old) && trimmed.len() > old.len() {
            return format!("{}{suffix}", &trimmed[..trimmed.len() - old.len()]);
        }
    }
    format!("{trimmed}{suffix}")
}

/// 去掉 `.zip` 扩展名，用于输入框只编辑主名。
pub fn archive_stem(name: &str) -> &str {
    let trimmed = name.trim();
    if trimmed.len() > 4 && trimmed.to_lowercase().ends_with(".zip") {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    }
}

/// 依来源推荐名称（规格 6.6.2）。
///
/// - 单个条目：用条目自身的名字；
/// - 同目录多个条目：用父目录名；
/// - 跨目录多条目：`归档`，有日期时附日期 `归档 2026-12-17`。
pub fn suggest_archive_name(sources: &[std::path::PathBuf], date_hint: Option<&str>) -> String {
    let stem = match sources {
        [] => None,
        [single] => file_stem_of(single),
        many => {
            let parents: Vec<_> = many.iter().filter_map(|path| path.parent()).collect();
            let same_parent = parents.len() == many.len()
                && parents
                    .first()
                    .map(|first| parents.iter().all(|parent| *parent == *first))
                    .unwrap_or(false);
            if same_parent {
                parents
                    .first()
                    .and_then(|parent| file_stem_of(parent))
                    .filter(|name| !name.is_empty())
            } else {
                None
            }
        }
    };

    match stem {
        Some(stem) => format!("{stem}.zip"),
        None => match date_hint {
            Some(date) if !date.is_empty() => format!("{MULTI_SOURCE_STEM} {date}.zip"),
            _ => format!("{MULTI_SOURCE_STEM}.zip"),
        },
    }
}

/// 校验名称（不含扩展名也可以）。
///
/// 规则：非空、不含路径分隔符与 Windows 非法字符、不是 `.` / `..`、
/// 不以点或空格结尾、单段长度不超过 255。
pub fn validate_archive_name(name: &str) -> Result<()> {
    let base = archive_stem(name);
    if base.trim().is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请填写压缩包名称。",
        ));
    }
    if let Some(ch) = base.chars().find(|ch| ILLEGAL_NAME_CHARS.contains(ch)) {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            format!("名称不能包含“{ch}”，请修改。"),
        ));
    }
    if base.chars().any(char::is_control) {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "名称不能包含控制字符，请修改。",
        ));
    }
    if base == "." || base == ".." {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请使用更有意义的名称。",
        ));
    }
    if base.ends_with([' ', '.']) {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "名称不能以空格或点结尾，请修改。",
        ));
    }
    if base.chars().count() > 255 {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "名称过长，请缩短到 255 个字符以内。",
        ));
    }
    Ok(())
}

fn file_stem_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    // 文件夹保留全名；文件去掉最后一个扩展名，避免「报告.docx.zip」。
    let stem = match path.extension() {
        Some(_) => path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or(name),
        None => name,
    };
    Some(stem).filter(|stem| !stem.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn illegal_characters_are_replaced() {
        let fix = sanitize_archive_name(r#"报告:2026*?""#);
        assert_eq!(fix.name, "报告_2026___");
        assert!(fix.replaced);
    }

    #[test]
    fn clean_name_is_left_alone() {
        let fix = sanitize_archive_name("照片集");
        assert_eq!(fix.name, "照片集");
        assert!(!fix.replaced);
    }

    #[test]
    fn trailing_dots_and_spaces_are_trimmed() {
        let fix = sanitize_archive_name("备份. ");
        assert_eq!(fix.name, "备份");
        assert!(fix.replaced);
    }

    #[test]
    fn extension_follows_zip() {
        assert_eq!(ensure_zip_extension("照片"), "照片.zip");
        assert_eq!(ensure_zip_extension("照片.ZIP"), "照片.ZIP");
        assert_eq!(archive_stem("照片.zip"), "照片");
        assert_eq!(archive_stem("照片"), "照片");
        assert_eq!(archive_stem(".zip"), ".zip");
    }

    #[test]
    fn extension_follows_chosen_format() {
        assert_eq!(ensure_extension("照片", "7z"), "照片.7z");
        assert_eq!(ensure_extension("照片.7z", "7z"), "照片.7z");
        // 切换格式时替换旧后缀，不叠加（AC-01：扩展名与真实格式一致）。
        assert_eq!(ensure_extension("照片.zip", "7z"), "照片.7z");
        assert_eq!(ensure_extension("照片.7z", "zip"), "照片.zip");
        assert_eq!(ensure_extension("备份 2026", "zip"), "备份 2026.zip");
    }

    #[test]
    fn single_folder_uses_its_own_name() {
        let sources = vec![PathBuf::from("/tmp/照片")];
        assert_eq!(suggest_archive_name(&sources, None), "照片.zip");
    }

    #[test]
    fn single_file_drops_its_extension() {
        let sources = vec![PathBuf::from("/tmp/报告.docx")];
        assert_eq!(suggest_archive_name(&sources, None), "报告.zip");
    }

    #[test]
    fn same_folder_selection_uses_parent_name() {
        let sources = vec![
            PathBuf::from("/tmp/项目资料/a.txt"),
            PathBuf::from("/tmp/项目资料/b.txt"),
        ];
        assert_eq!(suggest_archive_name(&sources, None), "项目资料.zip");
    }

    #[test]
    fn cross_folder_selection_uses_archive_prefix_and_date() {
        let sources = vec![PathBuf::from("/tmp/a/x.txt"), PathBuf::from("/tmp/b/y.txt")];
        assert_eq!(
            suggest_archive_name(&sources, Some("2026-12-17")),
            "归档 2026-12-17.zip"
        );
        assert_eq!(suggest_archive_name(&sources, None), "归档.zip");
    }

    #[test]
    fn empty_selection_falls_back_to_prefix() {
        assert_eq!(suggest_archive_name(&[], None), "归档.zip");
    }

    #[test]
    fn validation_rejects_unsafe_names() {
        assert!(validate_archive_name("").is_err());
        assert!(validate_archive_name("   ").is_err());
        assert!(validate_archive_name("..").is_err());
        assert!(validate_archive_name("a/b").is_err());
        assert!(validate_archive_name("a:b").is_err());
        assert!(validate_archive_name("备份.").is_err());
    }

    #[test]
    fn validation_accepts_normal_names() {
        assert!(validate_archive_name("照片集").is_ok());
        assert!(validate_archive_name("照片集.zip").is_ok());
        assert!(validate_archive_name("2026 年度 归档-01").is_ok());
    }

    #[test]
    fn validation_errors_use_create_code() {
        let err = validate_archive_name("").expect_err("should fail");
        assert_eq!(err.code(), ErrorCode::CreateInvalidName);
    }
}
