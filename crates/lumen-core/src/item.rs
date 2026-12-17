//! 压缩包条目模型与目录导航辅助。
//!
//! 条目路径统一用 `/` 分隔、不带前导 `/`，与 ZIP 规范一致；
//! 平台路径转换只发生在解压落盘阶段，避免 UI 与核心层被 `\` 污染。

use serde::{Deserialize, Serialize};

use crate::format::ArchiveFormat;

/// 条目类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    Directory,
    File,
    /// 符号链接：v0.1 不跟随、不落盘（解压时按 `EX-03` 拦截）。
    Symlink,
    Other,
}

/// 压缩包内的一个条目（只读元信息，不含内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryMeta {
    /// 包内路径，`/` 分隔，例如 `照片/城市/a.jpg`。
    pub path: String,
    pub kind: EntryKind,
    /// 解压后大小（字节）；目录为 0。
    pub size: u64,
    /// 压缩后大小；部分格式不提供。
    pub compressed_size: Option<u64>,
    /// 修改时间（Unix 秒，UTC）；未知为 `None`。
    pub modified_unix: Option<i64>,
    pub encrypted: bool,
    pub crc32: Option<u32>,
}

impl EntryMeta {
    /// 去掉目录条目可能带有的结尾 `/`。
    fn trimmed_path(&self) -> &str {
        self.path.trim_end_matches('/')
    }

    /// 末段名称，用于列表展示。
    pub fn name(&self) -> &str {
        match self.trimmed_path().rsplit_once('/') {
            Some((_, name)) => name,
            None => self.trimmed_path(),
        }
    }

    /// 父目录路径；根目录条目返回 `None`。
    pub fn parent(&self) -> Option<&str> {
        self.trimmed_path()
            .rsplit_once('/')
            .map(|(parent, _)| parent)
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, EntryKind::Directory)
    }

    /// 归一化后的父路径：根用空串表示。
    pub fn parent_or_root(&self) -> &str {
        self.parent().unwrap_or("")
    }

    pub fn depth(&self) -> usize {
        self.trimmed_path().matches('/').count()
    }
}

/// 压缩包概览，用于检查器「压缩包详情」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSummary {
    pub path: String,
    pub format: ArchiveFormat,
    pub entry_count: usize,
    pub file_count: usize,
    pub dir_count: usize,
    pub total_uncompressed: u64,
    pub encrypted: bool,
}

impl ArchiveSummary {
    pub fn from_entries(
        path: impl Into<String>,
        format: ArchiveFormat,
        entries: &[EntryMeta],
    ) -> Self {
        let file_count = entries.iter().filter(|e| !e.is_dir()).count();
        let dir_count = entries.len() - file_count;
        Self {
            path: path.into(),
            format,
            entry_count: entries.len(),
            file_count,
            dir_count,
            total_uncompressed: entries.iter().map(|e| e.size).sum(),
            encrypted: entries.iter().any(|e| e.encrypted),
        }
    }
}

/// 列出某目录下的直接子项（不递归），目录优先、名称升序。
///
/// `dir` 使用包内路径，根目录传 `""`。
pub fn direct_children<'a>(entries: &'a [EntryMeta], dir: &str) -> Vec<&'a EntryMeta> {
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{}/", dir.trim_end_matches('/'))
    };

    let mut children: Vec<&EntryMeta> = entries
        .iter()
        .filter(|entry| {
            let path = entry.path.trim_end_matches('/');
            if !path.starts_with(&prefix) || path.len() == prefix.len() {
                return false;
            }
            let rest = &path[prefix.len()..];
            !rest.contains('/')
        })
        .collect();

    children.sort_by(|a, b| match (a.is_dir(), b.is_dir()) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name().to_lowercase().cmp(&b.name().to_lowercase()),
    });
    children
}

/// 条目是否位于某个目录之下（含更深层级），用于「解压所选文件夹」时展开后代。
pub fn is_descendant(entry_path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    if dir.is_empty() {
        return true;
    }
    let path = entry_path.trim_end_matches('/');
    path.len() > dir.len() && path.starts_with(dir) && path[dir.len()..].starts_with('/')
}

/// 目录汇总（检查器「文件夹」详情、多选合计）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderStats {
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
}

impl FolderStats {
    /// 合计条目数（不含被统计的目录自身）。
    pub fn items(&self) -> usize {
        self.files + self.dirs
    }
}

/// 统计某目录下的全部后代（递归）。
pub fn folder_stats(entries: &[EntryMeta], dir: &str) -> FolderStats {
    let mut stats = FolderStats::default();
    for entry in entries {
        if !is_descendant(&entry.path, dir) {
            continue;
        }
        if entry.is_dir() {
            stats.dirs += 1;
        } else {
            stats.files += 1;
            stats.bytes += entry.size;
        }
    }
    stats
}

/// 预览方式（规格 6.10 的 v0.1 子集：文本可预览，图片排到 v0.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Text,
    Image,
    Unsupported,
}

/// 依扩展名判断预览方式。
pub fn preview_kind(entry: &EntryMeta) -> PreviewKind {
    if entry.is_dir() {
        return PreviewKind::Unsupported;
    }
    let ext = extension_of(entry.name()).to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "md" | "json" | "toml" | "yaml" | "yml" | "xml" | "csv" | "log" | "ini" | "cfg"
        | "conf" | "sh" | "bat" | "ps1" | "rs" | "py" | "js" | "ts" | "html" | "css" | "c"
        | "h" | "cpp" | "hpp" | "java" | "go" | "rb" | "php" | "sql" | "gitignore" => {
            PreviewKind::Text
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "heic" | "avif" => {
            PreviewKind::Image
        }
        _ => PreviewKind::Unsupported,
    }
}

/// 检查器「类型」行：`文件夹` / `JPEG 图像` / `ZIP 压缩包`。
pub fn type_label(entry: &EntryMeta) -> String {
    if entry.is_dir() {
        return "文件夹".to_string();
    }
    let ext = extension_of(entry.name()).to_ascii_lowercase();
    if ext.is_empty() {
        return "文件".to_string();
    }
    let label = match ext.as_str() {
        "jpg" | "jpeg" => "JPEG 图像",
        "png" => "PNG 图像",
        "gif" => "GIF 图像",
        "webp" => "WebP 图像",
        "svg" => "SVG 矢量图",
        "bmp" => "BMP 图像",
        "heic" => "HEIC 图像",
        "txt" => "纯文本",
        "md" => "Markdown 文档",
        "pdf" => "PDF 文档",
        "doc" | "docx" => "Word 文档",
        "xls" | "xlsx" => "Excel 表格",
        "ppt" | "pptx" => "演示文稿",
        "json" => "JSON 文件",
        "xml" => "XML 文件",
        "zip" => "ZIP 压缩包",
        "7z" => "7Z 压缩包",
        "rar" => "RAR 压缩包",
        "tar" => "TAR 归档",
        "gz" | "tgz" => "GZip 压缩流",
        "bz2" | "tbz2" => "BZip2 压缩流",
        "xz" | "txz" => "XZ 压缩流",
        "iso" => "ISO 映像",
        "mp4" | "mov" | "mkv" | "avi" | "webm" => "视频文件",
        "mp3" | "flac" | "wav" | "m4a" | "aac" => "音频文件",
        "exe" | "msi" => "可执行文件",
        _ => "",
    };
    if label.is_empty() {
        format!("{} 文件", ext.to_uppercase())
    } else {
        label.to_string()
    }
}

/// 扩展名（`a.tar.gz` → `gz`）。
pub fn extension_of(name: &str) -> &str {
    name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}

/// 是否为可打开的压缩包扩展名（拖入窗口时区分「打开」与「创建」）。
pub fn looks_like_archive(name: &str) -> bool {
    matches!(
        extension_of(name).to_ascii_lowercase().as_str(),
        "zip"
            | "7z"
            | "rar"
            | "tar"
            | "gz"
            | "tgz"
            | "bz2"
            | "tbz2"
            | "xz"
            | "txz"
            | "jar"
            | "apk"
            | "iso"
    )
}

/// 面包屑层级：`["", "照片", "照片/城市"]`，根为空串。
pub fn breadcrumb(path: &str) -> Vec<String> {
    let mut levels = vec![String::new()];
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        return levels;
    }
    let mut current = String::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            continue;
        }
        if !current.is_empty() {
            current.push('/');
        }
        current.push_str(segment);
        levels.push(current.clone());
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: EntryKind) -> EntryMeta {
        EntryMeta {
            path: path.to_string(),
            kind,
            size: 0,
            compressed_size: None,
            modified_unix: None,
            encrypted: false,
            crc32: None,
        }
    }

    fn sample() -> Vec<EntryMeta> {
        vec![
            entry("照片/", EntryKind::Directory),
            entry("照片/城市/", EntryKind::Directory),
            entry("照片/城市/a.jpg", EntryKind::File),
            entry("照片/b.txt", EntryKind::File),
            entry("说明.txt", EntryKind::File),
        ]
    }

    #[test]
    fn direct_children_lists_only_one_level_with_dirs_first() {
        let entries = sample();
        let root = direct_children(&entries, "");
        let names: Vec<_> = root.iter().map(|e| e.name()).collect();
        assert_eq!(names, vec!["照片", "说明.txt"]);

        let nested = direct_children(&entries, "照片");
        let names: Vec<_> = nested.iter().map(|e| e.name()).collect();
        assert_eq!(names, vec!["城市", "b.txt"]);
    }

    #[test]
    fn direct_children_on_missing_dir_is_empty() {
        let entries = sample();
        assert!(direct_children(&entries, "不存在").is_empty());
    }

    #[test]
    fn breadcrumb_builds_accumulated_paths() {
        assert_eq!(breadcrumb(""), vec![""]);
        assert_eq!(breadcrumb("照片/城市"), vec!["", "照片", "照片/城市"]);
    }

    #[test]
    fn parent_of_root_entry_is_none() {
        assert_eq!(entry("a.txt", EntryKind::File).parent(), None);
        assert_eq!(entry("a/b.txt", EntryKind::File).parent(), Some("a"));
    }

    #[test]
    fn summary_counts_files_and_dirs() {
        let summary = ArchiveSummary::from_entries("x.zip", ArchiveFormat::Zip, &sample());
        assert_eq!(summary.entry_count, 5);
        assert_eq!(summary.file_count, 3);
        assert_eq!(summary.dir_count, 2);
    }

    #[test]
    fn descendants_cover_nested_paths_only() {
        assert!(is_descendant("照片/城市/a.jpg", "照片"));
        assert!(is_descendant("照片/b.txt", "照片"));
        assert!(!is_descendant("照片集/a.jpg", "照片"));
        assert!(!is_descendant("照片", "照片"));
        assert!(is_descendant("任意.txt", ""));
    }

    #[test]
    fn folder_stats_sums_descendants() {
        let mut entries = sample();
        entries[2].size = 100;
        entries[3].size = 50;
        let stats = folder_stats(&entries, "照片");
        assert_eq!(stats.dirs, 1);
        assert_eq!(stats.files, 2);
        assert_eq!(stats.bytes, 150);
        assert_eq!(stats.items(), 3);
    }

    #[test]
    fn type_labels_are_human_readable() {
        assert_eq!(type_label(&entry("照片", EntryKind::Directory)), "文件夹");
        assert_eq!(type_label(&entry("a.jpg", EntryKind::File)), "JPEG 图像");
        assert_eq!(type_label(&entry("a.zip", EntryKind::File)), "ZIP 压缩包");
        assert_eq!(type_label(&entry("a.xyz", EntryKind::File)), "XYZ 文件");
        assert_eq!(type_label(&entry("README", EntryKind::File)), "文件");
    }

    #[test]
    fn preview_kind_follows_extension() {
        assert_eq!(
            preview_kind(&entry("a.txt", EntryKind::File)),
            PreviewKind::Text
        );
        assert_eq!(
            preview_kind(&entry("a.PNG", EntryKind::File)),
            PreviewKind::Image
        );
        assert_eq!(
            preview_kind(&entry("a.bin", EntryKind::File)),
            PreviewKind::Unsupported
        );
        assert_eq!(
            preview_kind(&entry("文件夹", EntryKind::Directory)),
            PreviewKind::Unsupported
        );
    }

    #[test]
    fn archive_detection_matches_supported_formats() {
        assert!(looks_like_archive("照片集.zip"));
        assert!(looks_like_archive("备份.7Z"));
        assert!(looks_like_archive("a.tar.gz"));
        assert!(!looks_like_archive("说明.txt"));
        assert!(!looks_like_archive("无扩展名"));
    }
}
