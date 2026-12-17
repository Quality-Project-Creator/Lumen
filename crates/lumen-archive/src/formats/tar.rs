//! TAR 家族后端（只读）：TAR / TAR.GZ / TAR.BZ2 / TAR.XZ。
//!
//! `.tar.xz` 先**流式**解码到**系统临时目录**的临时文件（`lzma-rust2` 的 `XzReader`
//! 边读边写，块字典大小另受 [`MAX_XZ_DECODER_KB`] 约束），再按 TAR 读取；
//! 临时文件随 [`Archive`] 生命周期回收。
//!
//! 安全（LS-03 / 复验）：物化有硬上限（压缩包的 50 倍，不少于 16 MiB，不超过 8 GiB，
//! 见 [`MAX_XZ_OUTPUT_BYTES`]），一边解码一边计数，**超限立刻停止**，因此「打开一个
//! 91 KB、展开 600 MB 的 .tar.xz」不会把整块解到内存（复验前峰值 RSS 1.23 GB）。
//! 超限返回 `OPEN-06`。写系统临时目录而不是压缩包旁边，因此只读目录也能打开。

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;

use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use lumen_core::{ArchiveFormat, EntryKind, EntryMeta, ErrorCode, LumenError, Result};
use lzma_rust2::XzReader;
use tar::Archive as TarArchive;
use tempfile::NamedTempFile;

use super::{entry_not_found, io_error, normalize_entry_path};
use crate::cleanup::TARXZ_PREFIX;

/// `.tar.xz` 物化输出的绝对上限（8 GiB）。
pub const MAX_XZ_OUTPUT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// 物化输出相对压缩包大小的最大膨胀倍数。
pub const MAX_XZ_EXPANSION: u64 = 50;
/// 物化输出的最低预算（16 MiB）：小体积压缩包的合法内容不会被比例上限误杀。
pub const MIN_XZ_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
/// XZ 单块 LZMA2 解码器的内存上限（256 MiB，单位 KiB）。
///
/// 正常归档（`xz -9` 用 64 MiB 字典）都在范围内；恶意块声明超大字典时在分配前就被拒绝。
pub const MAX_XZ_DECODER_KB: u32 = 256 * 1024;

/// 用流式解码器把 `.tar.xz` 物化到临时文件；超限或块字典过大都返回 `OPEN-06`。
fn stream_xz_to_file(
    reader: &mut impl Read,
    writer: &mut impl Write,
    compressed_bytes: u64,
) -> Result<u64> {
    let limit = xz_output_limit(compressed_bytes);
    let mut decoder = XzReader::new_mem_limit(&mut *reader, false, MAX_XZ_DECODER_KB);
    let mut capped = CappedWriter {
        inner: writer,
        written: 0,
        limit,
    };
    let copied = std::io::copy(&mut decoder, &mut capped);
    let written = capped.written;

    if written > limit {
        return Err(LumenError::new(
            ErrorCode::OpenTooComplex,
            format!(
                "这个 .tar.xz 打开后需要约 {written} 字节，超过安全上限（压缩包的 {MAX_XZ_EXPANSION} 倍，最多 8 GiB）；为安全起见不会打开。"
            ),
        ));
    }

    match copied {
        Ok(_) => {
            capped.inner.flush().map_err(io_error("写入临时文件失败"))?;
            Ok(written)
        }
        Err(err) if err.kind() == std::io::ErrorKind::OutOfMemory => Err(LumenError::new(
            ErrorCode::OpenTooComplex,
            format!(
                "这个 .tar.xz 的某个数据块声明需要超过 {} MiB 的解码内存；为安全起见不会打开。",
                MAX_XZ_DECODER_KB / 1024
            ),
        )),
        Err(err) => Err(corrupt("XZ 解压失败").with_source(err)),
    }
}

/// 打开 TAR 家族：返回可选的临时实体（仅 `.tar.xz` 需要）与条目列表。
pub(crate) fn open(
    path: &Path,
    format: ArchiveFormat,
) -> Result<(Option<NamedTempFile>, Vec<EntryMeta>)> {
    let materialized = if matches!(format, ArchiveFormat::TarXz) {
        Some(materialize_xz(path)?)
    } else {
        None
    };

    let entries = with_archive(
        path,
        format,
        materialized.as_ref().map(|temp| temp.path()),
        |archive| {
            let mut entries = Vec::new();
            let reader = archive
                .entries()
                .map_err(|err| corrupt("读取 TAR 目录失败").with_source(err))?;
            for entry in reader {
                let entry = entry.map_err(|err| corrupt("TAR 条目损坏").with_source(err))?;
                let header = entry.header();
                let entry_type = header.entry_type();
                let kind = if entry_type.is_dir() {
                    EntryKind::Directory
                } else if entry_type.is_symlink() || entry_type.is_hard_link() {
                    EntryKind::Symlink
                } else {
                    EntryKind::File
                };
                let size = header.size().unwrap_or(0);
                let modified_unix = header.mtime().ok().map(|time| time as i64);
                let entry_path = entry
                    .path()
                    .map_err(|err| corrupt("TAR 条目路径非法").with_source(err))?
                    .to_string_lossy()
                    .into_owned();
                let path = normalize_entry_path(&entry_path);
                if path.is_empty() {
                    continue;
                }
                entries.push(EntryMeta {
                    path,
                    kind,
                    size,
                    compressed_size: None,
                    modified_unix,
                    encrypted: false,
                    crc32: None,
                });
            }
            Ok(entries)
        },
    )?;

    Ok((materialized, entries))
}

pub(crate) fn read<W: Write>(
    path: &Path,
    format: ArchiveFormat,
    materialized: Option<&Path>,
    entry_path: &str,
    writer: &mut W,
) -> Result<u64> {
    with_archive(path, format, materialized, |archive| {
        let entries = archive
            .entries()
            .map_err(|err| corrupt("读取 TAR 目录失败").with_source(err))?;
        let mut found = None;
        for entry in entries {
            let entry = entry.map_err(|err| corrupt("TAR 条目损坏").with_source(err))?;
            let path = normalize_entry_path(
                &entry
                    .path()
                    .map_err(|err| corrupt("TAR 条目路径非法").with_source(err))?
                    .to_string_lossy(),
            );
            if path == entry_path {
                found = Some(entry);
                break;
            }
        }
        let mut entry = found.ok_or_else(|| entry_not_found(entry_path))?;
        std::io::copy(&mut entry, writer).map_err(io_error("写入目标文件失败"))
    })
}

/// 以「打开 → 读 → 关闭」的形态持有解码链，避免把生命周期泄漏给调用方。
fn with_archive<T>(
    path: &Path,
    format: ArchiveFormat,
    materialized: Option<&Path>,
    action: impl FnOnce(&mut TarArchive<Box<dyn Read + Send>>) -> Result<T>,
) -> Result<T> {
    let source: Box<dyn Read + Send> = match format {
        ArchiveFormat::Tar => Box::new(BufReader::new(open_file(path)?)),
        ArchiveFormat::TarGz => Box::new(GzDecoder::new(BufReader::new(open_file(path)?))),
        ArchiveFormat::TarBz2 => Box::new(BzDecoder::new(BufReader::new(open_file(path)?))),
        ArchiveFormat::TarXz => {
            let temp_path = materialized.ok_or_else(|| {
                LumenError::new(ErrorCode::AppInternal, "TAR.XZ 尚未解压到临时文件")
            })?;
            Box::new(BufReader::new(open_file(temp_path)?))
        }
        other => {
            return Err(LumenError::new(
                ErrorCode::AppInternal,
                format!("{other:?} 不是 TAR 家族格式"),
            ))
        }
    };

    let mut archive = TarArchive::new(source);
    action(&mut archive)
}

fn open_file(path: &Path) -> Result<File> {
    File::open(path).map_err(io_error("无法打开压缩包"))
}

fn materialize_xz(path: &Path) -> Result<NamedTempFile> {
    let file = open_file(path)?;
    let compressed_bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);

    // 临时文件放系统临时目录：只读的压缩包目录也能打开，且不污染用户目录。
    let mut temp = tempfile::Builder::new()
        .prefix(TARXZ_PREFIX)
        .tempfile()
        .map_err(io_error("无法创建临时文件"))?;
    let mut reader = BufReader::new(file);
    stream_xz_to_file(&mut reader, temp.as_file_mut(), compressed_bytes)?;
    Ok(temp)
}

/// 带上限的写入器：超过上限后立即报错，阻止继续解压放大。
struct CappedWriter<W: Write> {
    inner: W,
    written: u64,
    limit: u64,
}

impl<W: Write> Write for CappedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len() as u64) > self.limit {
            self.written = self.written.saturating_add(buf.len() as u64);
            return Err(std::io::Error::other("XZ 解压输出超过安全上限"));
        }
        let written = self.inner.write(buf)?;
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn corrupt(message: &'static str) -> LumenError {
    LumenError::new(ErrorCode::ExtractEntryCorrupted, message)
}

/// `.tar.xz` 物化允许的输出字节数。
///
/// 公式：`min(max(压缩包大小 × 50, 16 MiB), 8 GiB)`。
/// 16 MiB 底噪保证正常小包不被误杀；审计样本（9,968 B → 67 MB，约 6900 倍）
/// 会在写出 16 MiB 时被拒绝。
fn xz_output_limit(compressed_bytes: u64) -> u64 {
    compressed_bytes
        .saturating_mul(MAX_XZ_EXPANSION)
        .clamp(MIN_XZ_OUTPUT_BYTES, MAX_XZ_OUTPUT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xz_limit_rejects_audit_bomb_sample() {
        // 审计样本：9,968 字节的 .tar.xz 解压出 67 MB。
        let limit = xz_output_limit(9_968);
        assert_eq!(limit, MIN_XZ_OUTPUT_BYTES);
        assert!(limit < 67 * 1024 * 1024, "67 MB 的输出必须被上限拒绝");
    }

    #[test]
    fn xz_limit_scales_for_large_archives_but_stays_capped() {
        // 1 MiB 压缩包 → 50 MiB 预算（大于 16 MiB 底噪）。
        assert_eq!(xz_output_limit(1024 * 1024), 50 * 1024 * 1024);
        // 极大压缩包 → 8 GiB 绝对上限。
        assert_eq!(
            xz_output_limit(1024 * 1024 * 1024 * 1024),
            MAX_XZ_OUTPUT_BYTES
        );
        // 空文件：仍给 16 MiB 底噪。
        assert_eq!(xz_output_limit(0), MIN_XZ_OUTPUT_BYTES);
    }

    #[test]
    fn capped_writer_stops_at_limit() {
        let mut writer = CappedWriter {
            inner: Vec::new(),
            written: 0,
            limit: 4,
        };
        writer.write_all(b"abcd").expect("未超限");
        let error = writer.write(b"e").expect_err("应超限");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(writer.written > writer.limit);
    }
}
