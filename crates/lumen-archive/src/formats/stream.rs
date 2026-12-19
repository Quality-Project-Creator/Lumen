//! 单文件压缩流：GZ / BZ2 / XZ。
//!
//! 这三个格式没有目录结构，界面上表现为「一个成员」。
//! 成员名由文件名去掉压缩后缀得到（例如 `report.csv.gz` → `report.csv`）。

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use lumen_core::{ArchiveFormat, EntryKind, EntryMeta, ErrorCode, LumenError, Result};
use lzma_rust2::XzReader;

use super::{io_error, normalize_entry_path};

pub(crate) fn list(path: &Path, format: ArchiveFormat) -> Vec<EntryMeta> {
    let name = normalize_entry_path(&format.stream_member_name(path));
    // GZ 的尾部 4 字节是原始大小的低 32 位（ISIZE），能直接给出准确值；
    // BZ2 / XZ 头部不声明解压后大小，标记为 0 由界面显示「—」，不再假装是 0 B（报告 §4.2）。
    let size = match format {
        ArchiveFormat::Gzip => gzip_member_size(path).unwrap_or(0),
        _ => 0,
    };
    vec![EntryMeta {
        path: name,
        kind: EntryKind::File,
        size,
        compressed_size: std::fs::metadata(path).ok().map(|meta| meta.len()),
        modified_unix: None,
        encrypted: false,
        crc32: None,
    }]
}

/// 读取 GZ 尾部 ISIZE（解压后大小的低 32 位）。
fn gzip_member_size(path: &Path) -> Option<u64> {
    let len = std::fs::metadata(path).ok()?.len();
    // 头部最少 10 字节 + 尾部 8 字节；太小的文件直接放弃。
    if len < 18 {
        return None;
    }
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::End(-4)).ok()?;
    let mut buf = [0u8; 4];
    file.read_exact(&mut buf).ok()?;
    Some(u64::from(u32::from_le_bytes(buf)))
}

pub(crate) fn read<W: Write>(path: &Path, format: ArchiveFormat, writer: &mut W) -> Result<u64> {
    let file = File::open(path).map_err(io_error("无法打开压缩包"))?;
    let reader = BufReader::new(file);

    match format {
        ArchiveFormat::Gzip => {
            let mut decoder = GzDecoder::new(reader);
            std::io::copy(&mut decoder, writer).map_err(io_error("写入目标文件失败"))
        }
        ArchiveFormat::Bzip2 => {
            let mut decoder = BzDecoder::new(reader);
            std::io::copy(&mut decoder, writer).map_err(io_error("写入目标文件失败"))
        }
        ArchiveFormat::Xz => {
            // 流式解码：边解边写，内存只跟块字典大小有关（上限见 MAX_XZ_DECODER_KB）。
            let mut decoder = XzReader::new_mem_limit(reader, false, super::tar::MAX_XZ_DECODER_KB);
            let mut counting = CountingWriter::new(writer);
            std::io::copy(&mut decoder, &mut counting).map_err(|err| {
                if err.kind() == std::io::ErrorKind::OutOfMemory {
                    LumenError::new(
                        ErrorCode::OpenTooComplex,
                        format!(
                            "这个 .xz 声明需要超过 {} MiB 的解码内存；为安全起见不会打开。",
                            super::tar::MAX_XZ_DECODER_KB / 1024
                        ),
                    )
                } else {
                    LumenError::new(ErrorCode::ExtractEntryCorrupted, "XZ 解压失败")
                        .with_source(err)
                }
            })?;
            Ok(counting.written())
        }
        other => Err(LumenError::new(
            ErrorCode::AppInternal,
            format!("{other:?} 不是单文件压缩流"),
        )),
    }
}

/// 统计写入字节数（`io::copy` 的返回值在带缓冲时不够精确，这里自己计数）。
struct CountingWriter<'a, W: Write> {
    inner: &'a mut W,
    written: u64,
}

impl<'a, W: Write> CountingWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self { inner, written: 0 }
    }

    fn written(&self) -> u64 {
        self.written
    }
}

impl<W: Write> Write for CountingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let count = self.inner.write(buf)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
