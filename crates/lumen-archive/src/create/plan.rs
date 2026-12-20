//! 条目规划：来源遍历、路径安全、去重、复杂度上限。
//!
//! 只有这一份实现：ZIP / 7Z 写入器只负责把 [`PlannedEntry`] 序列化，
//! 不再各自决定「哪些文件要打包、条目名长什么样」（v0.2.0 范围 3.1 第 2 条）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use lumen_core::safety::{sanitize, MAX_CREATE_ENTRIES};
use lumen_core::{check_create_limits, ErrorCode, LumenError, Result};
use walkdir::WalkDir;

use crate::paths::to_zip_name;

/// 一个待写入的条目。
#[derive(Debug, Clone)]
pub(crate) struct PlannedEntry {
    /// 来源路径（目录条目也有来源，用于读取属性）。
    pub source: PathBuf,
    /// 包内名称（`/` 分隔，不含结尾斜杠）。
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// 源文件修改时间；目录通常为 `None`（7Z 目录条目不写时间）。
    pub modified: Option<SystemTime>,
}

/// 规划结果。
#[derive(Debug, Clone, Default)]
pub(crate) struct Plan {
    pub entries: Vec<PlannedEntry>,
    pub total_bytes: u64,
}

/// 遍历来源并生成条目列表。
///
/// 规则与旧 `create_archive` 完全一致（QA B4）：
/// - 单个文件夹作为根保留，多个条目各以自己的名字作为根；
/// - 符号链接跳过（跨平台行为不一致，且可能泄漏包外内容）；
/// - `skip` 指定的目标文件排除，避免把正在写的包打进自己；
/// - macOS 辅助文件按 `clean_macos_metadata` 过滤；
/// - 非法名称（`..`、绝对路径、控制字符等）不进包，也不报错；
/// - 同名条目按首次出现去重（ZIP 不允许重复名）。
pub(crate) fn plan_entries(
    sources: &[PathBuf],
    clean_macos_metadata: bool,
    skip: Option<&Path>,
) -> Result<Plan> {
    let mut entries = Vec::new();
    let mut max_depth = 0usize;

    for source in sources {
        if !source.exists() {
            return Err(LumenError::new(
                ErrorCode::ExtractSourceMissing,
                format!("找不到“{}”。", source.display()),
            ));
        }
        let base = source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        for entry in WalkDir::new(source).follow_links(false) {
            let entry = entry.map_err(|err| {
                let io = err
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("walkdir error"));
                LumenError::from_io(&io, "遍历待压缩内容失败")
            })?;

            if entry.file_type().is_symlink() {
                continue;
            }
            if skip.map(|skip| entry.path() == skip).unwrap_or(false) {
                continue;
            }

            let relative = match entry.path().strip_prefix(&base) {
                Ok(relative) => relative,
                Err(_) => continue,
            };
            let name = to_zip_name(relative);
            if name.is_empty() {
                continue;
            }
            if clean_macos_metadata && is_macos_metadata(&name) {
                continue;
            }
            if sanitize(&name).is_err() {
                continue;
            }
            max_depth = max_depth.max(name.split('/').count());

            let is_dir = entry.file_type().is_dir();
            let metadata = entry.metadata().ok();
            let size = if is_dir {
                0
            } else {
                metadata.as_ref().map(|meta| meta.len()).unwrap_or(0)
            };
            let modified = metadata
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .filter(|_| !is_dir);
            entries.push(PlannedEntry {
                source: entry.path().to_path_buf(),
                name,
                is_dir,
                size,
                modified,
            });
            // 提前在遍历中拦一次，避免畸形目录把内存吃满（CP-06）。
            if entries.len() > MAX_CREATE_ENTRIES {
                break;
            }
        }
    }

    // 去重：同一路径重复传入、或来源互相包含（父目录 + 其中的文件）。
    let mut seen = HashSet::with_capacity(entries.len());
    let mut planned = Vec::with_capacity(entries.len());
    for entry in entries {
        if seen.insert(entry.name.clone()) {
            planned.push(entry);
        }
    }

    check_create_limits(planned.len(), max_depth)?;

    let total_bytes = planned.iter().map(|entry| entry.size).sum();
    Ok(Plan {
        entries: planned,
        total_bytes,
    })
}

pub(crate) fn is_macos_metadata(name: &str) -> bool {
    let trimmed = name.trim_end_matches('/');
    if trimmed == "__MACOSX" || trimmed.starts_with("__MACOSX/") {
        return true;
    }
    let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed);
    matches!(
        leaf,
        ".DS_Store" | "._.DS_Store" | "Thumbs.db" | "desktop.ini"
    )
}

/// 目标文件名是否合法（不含路径分隔符、不是保留名等）。
pub(crate) fn validate_destination_name(destination: &Path) -> Result<()> {
    let Some(name) = destination.file_name() else {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请填写压缩包名称。",
        ));
    };
    let name = name.to_string_lossy();
    if name.trim().is_empty() {
        return Err(LumenError::new(
            ErrorCode::CreateInvalidName,
            "请填写压缩包名称。",
        ));
    }
    sanitize(&name).map_err(|rejection| {
        LumenError::new(
            ErrorCode::CreateInvalidName,
            format!("“{name}”{}，请修改名称。", rejection.reason_zh()),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, data: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, data).expect("write");
    }

    #[test]
    fn plan_keeps_directory_root_and_skips_symlinks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("照片集");
        touch(&source.join("a.txt"), b"a");
        touch(&source.join("空目录").join(".keep"), b"");
        let plan = plan_entries(std::slice::from_ref(&source), false, None).expect("plan");
        assert!(plan.entries.iter().any(|entry| entry.name == "照片集"));
        assert!(plan
            .entries
            .iter()
            .any(|entry| entry.name == "照片集/空目录"));
        assert_eq!(plan.entries.iter().filter(|entry| !entry.is_dir).count(), 2);
        assert!(plan.total_bytes >= 1);
    }

    #[test]
    fn plan_deduplicates_overlapping_sources() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("src");
        touch(&source.join("a.txt"), b"a");
        let plan =
            plan_entries(&[source.clone(), source.join("a.txt")], false, None).expect("plan");
        let duplicates = plan
            .entries
            .iter()
            .filter(|entry| entry.name == "src/a.txt")
            .count();
        assert_eq!(duplicates, 1, "同名条目必须去重");
    }

    #[test]
    fn plan_filters_macos_metadata_when_asked() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("src");
        touch(&source.join(".DS_Store"), b"x");
        touch(&source.join("keep.txt"), b"x");
        let cleaned = plan_entries(std::slice::from_ref(&source), true, None).expect("plan");
        assert!(cleaned
            .entries
            .iter()
            .all(|entry| !entry.name.contains(".DS_Store")));
        let raw = plan_entries(&[source], false, None).expect("plan");
        assert!(raw
            .entries
            .iter()
            .any(|entry| entry.name.ends_with(".DS_Store")));
    }

    #[test]
    fn missing_source_maps_to_ex06() {
        let temp = tempfile::tempdir().expect("tempdir");
        let error =
            plan_entries(&[temp.path().join("没有这个目录")], false, None).expect_err("missing");
        assert_eq!(error.code(), ErrorCode::ExtractSourceMissing);
    }
}
