//! 7Z 只读后端。
//!
//! v0.1 只读（创建排到 v0.3）。使用纯 Rust 的 `sevenz-rust2`，
//! 避免捆绑 7-Zip 二进制与其许可问题（见 `docs/adr/0003-archive-backends.md`）。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use lumen_core::{EntryKind, EntryMeta, ErrorCode, LumenError, Result};
use sevenz_rust2::{ArchiveReader, EntryDecision, Password};

use super::{entry_not_found, normalize_entry_path};

pub(crate) struct SevenZBackend {
    reader: ArchiveReader<File>,
    index: HashMap<String, usize>,
}

/// 7Z 解析默认允许占用的元数据内存（256 MiB）。
///
/// 库的默认值是「无限」（`usize::MAX`），恶意头可以声明极大的元数据规模；
/// 这里显式设上限（LS-06），超限时库会返回错误而不是继续分配。
pub const MAX_MEMORY_KB: usize = 256 * 1024;

fn open_reader(path: &Path, password: Option<&str>) -> Result<ArchiveReader<File>> {
    let password = password.map(Password::new).unwrap_or_else(Password::empty);
    let file = File::open(path).map_err(|err| {
        LumenError::new(ErrorCode::OpenNotFound, "文件不存在或已被移动").with_source(err)
    })?;
    ArchiveReader::new_with_memory_limit(file, password, MAX_MEMORY_KB).map_err(map_open_error)
}

pub(crate) fn open(path: &Path, password: Option<&str>) -> Result<(SevenZBackend, Vec<EntryMeta>)> {
    let reader = open_reader(path, password)?;

    let mut entries = Vec::new();
    let mut index = HashMap::new();
    for (position, file) in reader.archive().files.iter().enumerate() {
        let path = normalize_entry_path(&file.name);
        if path.is_empty() {
            continue;
        }
        let kind = if file.is_directory {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        index.insert(path.clone(), position);
        entries.push(EntryMeta {
            path,
            kind,
            size: file.size,
            compressed_size: Some(file.compressed_size),
            modified_unix: if file.has_last_modified_date {
                std::time::SystemTime::from(file.last_modified_date)
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|elapsed| elapsed.as_secs() as i64)
            } else {
                None
            },
            // 内容加密的条目要在解压时再给一次密码（报告 §3.4）；
            // 头部加密时这里同样能判定，因为打开时头部已经用密码解出来了。
            encrypted: reader.archive().is_file_encrypted(position),
            crc32: file.has_crc.then_some(file.crc as u32),
        });
    }

    Ok((SevenZBackend { reader, index }, entries))
}

pub(crate) fn read<W: Write>(
    backend: &mut SevenZBackend,
    entry_path: &str,
    writer: &mut W,
) -> Result<u64> {
    if !backend.index.contains_key(entry_path) {
        return Err(entry_not_found(entry_path));
    }

    let target = entry_path.to_string();
    let mut written: Option<u64> = None;
    let mut write_error: Option<LumenError> = None;

    backend
        .reader
        .for_each_entries(|entry, reader| {
            if normalize_entry_path(&entry.name) != target {
                return Ok(true);
            }
            match std::io::copy(reader, &mut *writer) {
                Ok(count) => {
                    written = Some(count);
                    Ok(false)
                }
                Err(err) => {
                    write_error = Some(LumenError::from_io(&err, "写入目标文件失败"));
                    Ok(false)
                }
            }
        })
        .map_err(map_read_error)?;

    if let Some(err) = write_error {
        return Err(err);
    }
    written.ok_or_else(|| entry_not_found(entry_path))
}

/// 校验时对单个条目的处置。
pub(crate) enum StreamDecision {
    /// 读完且正常，继续下一个条目。
    Continue,
    /// 本条目失败：跳过同一个固实块的剩余条目（块已解坏），继续后面的块。
    SkipBlock,
}

/// 单次打开、按块顺序单遍解码所有条目（校验专用）。
///
/// 逐条目 `for_each_entries` 每次都会从块 0 重新解码，N 个条目就是 O(N²)；
/// 这里只打开一次、顺着固实块读下去，整体是 O(N)（VF 性能）。
pub(crate) fn verify_stream<F>(path: &Path, password: Option<&str>, mut each: F) -> Result<()>
where
    F: FnMut(&str, bool, u64, &mut dyn Read) -> Result<StreamDecision>,
{
    let mut reader = open_reader(path, password)?;
    let mut abort: Option<LumenError> = None;
    let outcome = reader.for_each_entries_with_decision(|entry, stream| {
        if abort.is_some() {
            return Ok(EntryDecision::Stop);
        }
        match each(&entry.name, entry.is_directory, entry.size, stream) {
            Ok(StreamDecision::Continue) => Ok(EntryDecision::Continue),
            Ok(StreamDecision::SkipBlock) => Ok(EntryDecision::SkipBlock),
            Err(error) => {
                abort = Some(error);
                Ok(EntryDecision::Stop)
            }
        }
    });
    if let Some(error) = abort {
        return Err(error);
    }
    outcome.map_err(map_read_error)
}

fn map_open_error(err: sevenz_rust2::Error) -> LumenError {
    use sevenz_rust2::Error as Sz;
    let mapped = match &err {
        Sz::PasswordRequired | Sz::MaybeBadPassword(_) => LumenError::new(
            ErrorCode::OpenPasswordRequired,
            "此 7Z 压缩包已加密，需要密码才能打开。",
        ),
        Sz::BadSignature(_) => {
            LumenError::new(ErrorCode::OpenCorrupted, "这个文件不是有效的 7Z 压缩包。")
        }
        Sz::UnsupportedVersion { .. } => LumenError::new(
            ErrorCode::OpenUnsupportedFormat,
            "7Z 格式版本较新，当前版本暂不支持。",
        ),
        Sz::MaxMemLimited { max_kb, .. } => LumenError::new(
            ErrorCode::OpenTooComplex,
            format!(
                "这个 7Z 压缩包的元数据需要超过 {} MiB 内存，超出当前版本的安全上限。",
                max_kb / 1024
            ),
        ),
        _ => LumenError::new(ErrorCode::OpenCorrupted, "无法读取 7Z 压缩包，可能已损坏。"),
    };
    mapped.with_source(err)
}

fn map_read_error(err: sevenz_rust2::Error) -> LumenError {
    use sevenz_rust2::Error as Sz;
    let mapped = match &err {
        Sz::PasswordRequired | Sz::MaybeBadPassword(_) => {
            LumenError::new(ErrorCode::OpenPasswordRequired, "密码不正确，请重试。")
        }
        Sz::ChecksumVerificationFailed | Sz::NextHeaderCrcMismatch => LumenError::new(
            ErrorCode::ExtractEntryCorrupted,
            "部分内容已损坏，校验失败。",
        ),
        _ => LumenError::new(ErrorCode::ExtractEntryCorrupted, "解压 7Z 条目失败。"),
    };
    mapped.with_source(err)
}
