//! 压缩包门面：打开一次，缓存目录与后端句柄。
//!
//! 设计取舍：
//! - ZIP / 7Z 在打开时保留后端句柄，浏览与解压不用重复解析目录；
//! - TAR 家族与单文件流按需重新打开（v0.1 足够，v0.2 再考虑缓存解析结果）；
//! - 所有条目路径均为包内路径（`/` 分隔），不在此层做平台路径转换。

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_core::{
    ArchiveFormat, ArchiveSummary, EntryKind, EntryMeta, ErrorCode, LumenError, Result,
};
use tempfile::NamedTempFile;

use crate::formats::{self, sevenz, stream, tar, zip};

/// 打开阶段允许的最大条目数（含隐式目录）。超出即拒绝，避免海量条目拖垮界面。
pub const MAX_OPEN_ENTRIES: usize = 100_000;

/// 打开阶段允许的最大路径层级。超出即拒绝（LS-02）。
pub const MAX_ENTRY_DEPTH: usize = 64;

/// 打开选项。
#[derive(Clone, Default)]
pub struct OpenOptions {
    /// 加密压缩包的密码；`None` 表示尚未提供。
    pub password: Option<String>,
}

impl OpenOptions {
    pub fn with_password(password: impl Into<String>) -> Self {
        Self {
            password: Some(password.into()),
        }
    }
}

/// 手写 `Debug`：密码一律显示为 `***`（LS-09）。
impl std::fmt::Debug for OpenOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenOptions")
            .field("password", &self.password.as_ref().map(|_| "***"))
            .finish()
    }
}

/// 压缩包静态信息（检查器「压缩包详情」直接消费）。
#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    pub path: PathBuf,
    pub format: ArchiveFormat,
    pub summary: ArchiveSummary,
    /// 压缩包文件本身的字节数（不是解压后总量）。
    pub file_size: u64,
}

enum Backend {
    Zip(zip::ZipBackend),
    /// 7Z 解析器体积明显大于其他后端，装箱避免整个 `Archive` 被撑大。
    SevenZ(Box<sevenz::SevenZBackend>),
    TarLike {
        format: ArchiveFormat,
        /// `.tar.xz` 的中间产物，随 Archive 生命周期回收。
        materialized: Option<NamedTempFile>,
    },
    Stream {
        format: ArchiveFormat,
    },
}

/// 已打开的压缩包。
pub struct Archive {
    info: ArchiveInfo,
    entries: Vec<EntryMeta>,
    /// 每个条目在后端里的原始序号（ZIP 用于逐序号校验；其他格式为 `None`）。
    backend_positions: Vec<Option<usize>>,
    backend: Backend,
    password: Option<String>,
}

impl Archive {
    /// 打开压缩包（无密码）。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, OpenOptions::default())
    }

    /// 打开压缩包，可携带密码。
    pub fn open_with(path: impl AsRef<Path>, options: OpenOptions) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let format = formats::detect_format(&path)?;
        let password = options.password;

        let (backend, entries) = match format {
            ArchiveFormat::Zip => {
                let (backend, entries) = zip::open(&path)?;
                (Backend::Zip(backend), entries)
            }
            ArchiveFormat::SevenZ => {
                let (backend, entries) = sevenz::open(&path, password.as_deref())?;
                (Backend::SevenZ(Box::new(backend)), entries)
            }
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarBz2
            | ArchiveFormat::TarXz => {
                let (materialized, entries) = tar::open(&path, format)?;
                (
                    Backend::TarLike {
                        format,
                        materialized,
                    },
                    entries,
                )
            }
            ArchiveFormat::Gzip | ArchiveFormat::Bzip2 | ArchiveFormat::Xz => {
                (Backend::Stream { format }, stream::list(&path, format))
            }
            ArchiveFormat::Rar => {
                return Err(LumenError::new(
                    ErrorCode::OpenUnsupportedFormat,
                    "RAR 压缩包暂未支持；可先用系统自带工具解压。",
                ))
            }
            ArchiveFormat::Iso => {
                return Err(LumenError::new(
                    ErrorCode::OpenUnsupportedFormat,
                    "ISO 映像将在后续版本支持。",
                ))
            }
            ArchiveFormat::Unknown => {
                return Err(LumenError::new(
                    ErrorCode::OpenUnsupportedFormat,
                    "无法识别这个文件的格式，可能不是压缩包。",
                ))
            }
        };

        // 后端序号映射：ZIP 的「可见条目序号 → 压缩包内部序号」，
        // 补齐隐式目录时必须同步插入 `None`，否则按序号校验会错位（v0.2.0）。
        let mut backend_positions: Vec<Option<usize>> = match &backend {
            Backend::Zip(zip) => zip.indices.iter().copied().map(Some).collect(),
            _ => vec![None; entries.len()],
        };
        let mut entries = entries;
        // 有些工具写 ZIP 时不写目录条目（只有 `src/a.txt`），
        // 这里补齐隐式目录，保证面包屑、图标视图、「解压所选文件夹」都能工作。
        ensure_implicit_dirs(&mut entries, &mut backend_positions)?;

        let summary =
            ArchiveSummary::from_entries(path.to_string_lossy().into_owned(), format, &entries);
        // 包级「大小」是压缩包文件本身的体积，不是解压后总量（QA-019）。
        let file_size = std::fs::metadata(&path)
            .map(|meta| meta.len())
            .unwrap_or_default();
        let info = ArchiveInfo {
            path,
            format,
            summary,
            file_size,
        };

        Ok(Self {
            info,
            entries,
            backend_positions,
            backend,
            password,
        })
    }

    pub fn info(&self) -> &ArchiveInfo {
        &self.info
    }

    pub fn format(&self) -> ArchiveFormat {
        self.info.format
    }

    pub fn path(&self) -> &Path {
        &self.info.path
    }

    pub fn entries(&self) -> &[EntryMeta] {
        &self.entries
    }

    /// 打开时使用的密码（用于手动校验复用，不用于日志/展示）。
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn entry(&self, path: &str) -> Option<&EntryMeta> {
        self.entries.iter().find(|entry| entry.path == path)
    }

    /// 流式读取单个条目到 `writer`，返回写入字节数。
    ///
    /// 目录条目返回 0；加密条目且未提供密码返回 `OPEN-04`。
    pub fn read_entry<W: Write>(&mut self, entry_path: &str, writer: &mut W) -> Result<u64> {
        let Some(entry) = self.entries.iter().find(|entry| entry.path == entry_path) else {
            return Err(formats::entry_not_found(entry_path));
        };
        if matches!(entry.kind, EntryKind::Directory) {
            return Ok(0);
        }
        if matches!(entry.kind, EntryKind::Symlink) {
            return Err(LumenError::new(
                ErrorCode::ExtractPathUnsafe,
                "符号链接条目不会解压。",
            ));
        }
        let encrypted = entry.encrypted;

        match &mut self.backend {
            Backend::Zip(backend) => zip::read(
                backend,
                entry_path,
                encrypted,
                self.password.as_deref(),
                writer,
            ),
            Backend::SevenZ(backend) => sevenz::read(backend.as_mut(), entry_path, writer),
            Backend::TarLike {
                format,
                materialized,
            } => tar::read(
                &self.info.path,
                *format,
                materialized.as_ref().map(|temp| temp.path()),
                entry_path,
                writer,
            ),
            Backend::Stream { format } => stream::read(&self.info.path, *format, writer),
        }
    }

    /// 按**条目序号**读取（校验用）。
    ///
    /// 与 [`Self::read_entry`] 的区别：不经过「名称 → 索引」映射，重复条目也能逐条读到
    /// （为 LS-11 留余地，v0.2.0 范围 3.5 第 2 条）。
    pub fn read_entry_at<W: Write>(&mut self, position: usize, writer: &mut W) -> Result<u64> {
        let Some(entry) = self.entries.get(position) else {
            return Err(LumenError::new(
                ErrorCode::AppInternal,
                "校验时条目序号越界。",
            ));
        };
        let path = entry.path.clone();
        let kind = entry.kind;
        let encrypted = entry.encrypted;
        if matches!(kind, EntryKind::Directory) {
            return Ok(0);
        }
        if matches!(kind, EntryKind::Symlink) {
            return Err(LumenError::new(
                ErrorCode::ExtractPathUnsafe,
                "符号链接条目不会读取。",
            ));
        }

        match &mut self.backend {
            Backend::Zip(backend) => {
                match self.backend_positions.get(position).copied().flatten() {
                    Some(index) => zip::read_zip_index(
                        backend,
                        index,
                        encrypted,
                        self.password.as_deref(),
                        writer,
                    ),
                    None => self.read_entry(&path, writer),
                }
            }
            // 7Z 是「按块顺序解码 + 末尾补零长度条目」的遍历顺序，与目录表顺序不同；
            // 这里按条目名读回（7Z 规范不允许重复名，`create` 侧也会去重）。
            // ZIP 的逐序号读取仍保留，重复条目也能逐条校验（为 LS-11 留余地）。
            _ => self.read_entry(&path, writer),
        }
    }

    /// 读取条目开头，供预览使用（规格 6.10：文本最长 2 MB）。
    pub fn read_preview(&mut self, entry_path: &str, limit: usize) -> Result<PreviewData> {
        let mut sink = LimitedVec::new(limit);
        let total = self.read_entry(entry_path, &mut sink)?;
        Ok(PreviewData {
            bytes: sink.bytes,
            truncated: total > limit as u64,
            total_bytes: total,
        })
    }
}

/// 预览结果。
#[derive(Debug, Clone)]
pub struct PreviewData {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub total_bytes: u64,
}

/// 只保留前 `limit` 字节，但继续统计总量（避免大文件占内存）。
struct LimitedVec {
    bytes: Vec<u8>,
    limit: usize,
    total: u64,
}

/// 补齐缺失的目录条目（有些工具只写文件条目 `src/a.txt`）。
///
/// 复杂度（LS-02）：每个条目只**顺序拼接一次前缀**，总代价 O(总路径长度)；
/// 旧实现每级都 `join` + `sanitize` 全前缀，对 8192 层路径是 O(n²)。
///
/// 上限：条目数超过 [`MAX_OPEN_ENTRIES`] 或单条路径超过 [`MAX_ENTRY_DEPTH`] 层时
/// 返回 `OPEN-06`，避免「打开」被畸形压缩包拖死。
fn ensure_implicit_dirs(
    entries: &mut Vec<EntryMeta>,
    backend_positions: &mut Vec<Option<usize>>,
) -> Result<()> {
    if entries.len() > MAX_OPEN_ENTRIES {
        return Err(LumenError::new(
            ErrorCode::OpenTooComplex,
            format!(
                "这个压缩包包含超过 {} 个条目，超出当前版本的安全上限。",
                MAX_OPEN_ENTRIES
            ),
        ));
    }

    let mut known: HashSet<String> = entries
        .iter()
        .map(|entry| entry.path.trim_end_matches('/').to_string())
        .collect();
    let mut added = Vec::new();
    let mut prefix = String::new();

    for entry in entries.iter() {
        let path = entry.path.trim_end_matches('/');
        let mut parts = path.split('/');
        let depth = parts.clone().count();
        if depth > MAX_ENTRY_DEPTH {
            return Err(LumenError::new(
                ErrorCode::OpenTooComplex,
                format!(
                    "压缩包内的路径超过 {} 层，超出当前版本的安全上限；为安全起见不会打开。",
                    MAX_ENTRY_DEPTH
                ),
            ));
        }
        // 不安全的路径（`..`、绝对路径）不生成目录条目：
        // 它们应当在解压阶段作为失败项报出来，而不是变成可浏览的目录。
        if lumen_core::sanitize_entry_path(path).is_err() {
            continue;
        }

        prefix.clear();
        let mut first = true;
        // 只处理到倒数第二级：最后一级是条目自身。
        for part in parts.by_ref().take(depth.saturating_sub(1)) {
            if !first {
                prefix.push('/');
            }
            first = false;
            prefix.push_str(part);
            if known.contains(prefix.as_str()) {
                continue;
            }
            known.insert(prefix.clone());
            added.push(EntryMeta {
                path: prefix.clone(),
                kind: EntryKind::Directory,
                size: 0,
                compressed_size: None,
                modified_unix: None,
                encrypted: false,
                crc32: None,
            });
        }

        if added.len() + entries.len() > MAX_OPEN_ENTRIES {
            return Err(LumenError::new(
                ErrorCode::OpenTooComplex,
                format!(
                    "这个压缩包展开后的条目数超过 {}，超出当前版本的安全上限。",
                    MAX_OPEN_ENTRIES
                ),
            ));
        }
    }

    if !added.is_empty() {
        let added_count = added.len();
        entries.extend(added);
        backend_positions.extend(std::iter::repeat_n(None, added_count));
        // 排序时必须把「后端序号」一起带走，否则 ZIP 的逐序号校验会按到别的条目上。
        let mut pairs: Vec<(EntryMeta, Option<usize>)> =
            entries.drain(..).zip(backend_positions.drain(..)).collect();
        pairs.sort_by(|(a, _), (b, _)| {
            a.path
                .to_lowercase()
                .cmp(&b.path.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        for (entry, position) in pairs {
            entries.push(entry);
            backend_positions.push(position);
        }
    }
    Ok(())
}

/// 单测入口：不需要后端序号映射。
#[cfg(test)]
fn ensure_implicit_dirs_only(entries: &mut Vec<EntryMeta>) -> Result<()> {
    let mut positions = vec![None; entries.len()];
    ensure_implicit_dirs(entries, &mut positions)
}

impl LimitedVec {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(limit.min(64 * 1024)),
            limit,
            total: 0,
        }
    }
}

impl Write for LimitedVec {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.total += buf.len() as u64;
        if self.bytes.len() < self.limit {
            let remaining = self.limit - self.bytes.len();
            let take = remaining.min(buf.len());
            self.bytes.extend_from_slice(&buf[..take]);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl std::fmt::Debug for Archive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Archive")
            .field("path", &self.info.path)
            .field("format", &self.info.format)
            .field("entries", &self.entries.len())
            .finish()
    }
}

/// 关闭压缩包时尽力清零密码（LS-09，规格 10.2）。
impl Drop for Archive {
    fn drop(&mut self) {
        if let Some(password) = self.password.as_mut() {
            lumen_core::wipe_secret(password);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_entry(path: &str) -> EntryMeta {
        EntryMeta {
            path: path.to_string(),
            kind: EntryKind::File,
            size: 1,
            compressed_size: Some(1),
            modified_unix: None,
            encrypted: false,
            crc32: None,
        }
    }

    fn directory_entry(path: &str) -> EntryMeta {
        EntryMeta {
            path: path.to_string(),
            kind: EntryKind::Directory,
            size: 0,
            compressed_size: None,
            modified_unix: None,
            encrypted: false,
            crc32: None,
        }
    }

    #[test]
    fn synthesizes_missing_parent_directories() {
        let mut entries = vec![file_entry("照片/城市/a.txt")];
        ensure_implicit_dirs_only(&mut entries).expect("ok");
        let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
        assert!(paths.contains(&"照片"));
        assert!(paths.contains(&"照片/城市"));
        assert_eq!(entries[0].path, "照片");
        assert!(matches!(entries[0].kind, EntryKind::Directory));
    }

    #[test]
    fn skips_unsafe_prefixes() {
        let mut entries = vec![file_entry("../etc/passwd")];
        ensure_implicit_dirs_only(&mut entries).expect("ok");
        assert_eq!(entries.len(), 1, "不安全的路径不应生成目录条目");
    }

    #[test]
    fn rejects_paths_deeper_than_limit() {
        let deep = vec!["层"; MAX_ENTRY_DEPTH + 1].join("/");
        let mut entries = vec![file_entry(&format!("{deep}/a.txt"))];
        let error = ensure_implicit_dirs_only(&mut entries).expect_err("应当拒绝");
        assert_eq!(error.code(), ErrorCode::OpenTooComplex);
    }

    #[test]
    fn rejects_archives_with_too_many_entries() {
        let mut entries: Vec<EntryMeta> = (0..=MAX_OPEN_ENTRIES)
            .map(|index| file_entry(&format!("a{index}.txt")))
            .collect();
        let error = ensure_implicit_dirs_only(&mut entries).expect_err("应当拒绝");
        assert_eq!(error.code(), ErrorCode::OpenTooComplex);
    }

    #[test]
    fn deep_path_within_limit_is_linear_and_kept() {
        // 64 层：不应报错，也不应产生重复目录。
        let deep = vec!["层"; MAX_ENTRY_DEPTH - 1].join("/");
        let mut entries = vec![file_entry(&format!("{deep}/a.txt"))];
        ensure_implicit_dirs_only(&mut entries).expect("ok");
        let directories = entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Directory))
            .count();
        assert_eq!(directories, MAX_ENTRY_DEPTH - 1);
        assert!(entries.iter().any(|entry| entry.path == deep));
        assert!(entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Directory))
            .all(|entry| !entry.path.ends_with('/')));
    }

    #[test]
    fn keeps_existing_directory_entries_without_duplicates() {
        let mut entries = vec![
            directory_entry("照片"),
            file_entry("照片/a.txt"),
            file_entry("照片/b.txt"),
        ];
        ensure_implicit_dirs_only(&mut entries).expect("ok");
        let photos = entries.iter().filter(|entry| entry.path == "照片").count();
        assert_eq!(photos, 1);
    }
}
