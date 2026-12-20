//! ZIP 后端（读写）。
//!
//! 选型说明见 `docs/adr/0003-archive-backends.md`：
//! `zip` crate 纯 Rust（deflate 走 `flate2` 的 rust_backend），支持 ZIP64 与 UTF-8 文件名。

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::Path;

use lumen_core::{EntryKind, EntryMeta, ErrorCode, LumenError, Result};
use zip::read::ZipReadOptions;
use zip::ZipArchive;

use super::{entry_not_found, io_error, normalize_entry_path};

pub(crate) struct ZipBackend {
    archive: ZipArchive<BufReader<File>>,
    index: HashMap<String, usize>,
    /// 可见条目序号 → ZIP 内部序号（跳过空名称条目后两者会错位）。
    pub(crate) indices: Vec<usize>,
}

pub(crate) fn open(path: &Path) -> Result<(ZipBackend, Vec<EntryMeta>)> {
    let file = File::open(path).map_err(io_error("无法打开压缩包"))?;
    let archive = ZipArchive::new(BufReader::new(file)).map_err(|err| {
        LumenError::new(
            ErrorCode::OpenCorrupted,
            "这个文件不是有效的 ZIP 压缩包，或已损坏。",
        )
        .with_source(err)
    })?;

    let mut entries = Vec::with_capacity(archive.len());
    let mut index = HashMap::with_capacity(archive.len());
    let mut indices = Vec::with_capacity(archive.len());

    for index_in_zip in 0..archive.len() {
        let entry = archive.by_index_data(index_in_zip).map_err(|err| {
            LumenError::new(ErrorCode::OpenCorrupted, "读取目录项失败").with_source(err)
        })?;

        let raw_name = match entry.name() {
            Ok(name) => name.into_owned(),
            Err(_) => String::from_utf8_lossy(entry.name_raw()).into_owned(),
        };
        let path = normalize_entry_path(&raw_name);
        if path.is_empty() {
            continue;
        }

        let kind = if entry.is_symlink() {
            EntryKind::Symlink
        } else if entry.is_dir() || raw_name.ends_with('/') {
            EntryKind::Directory
        } else {
            EntryKind::File
        };

        index.insert(path.clone(), index_in_zip);
        indices.push(index_in_zip);
        entries.push(EntryMeta {
            path,
            kind,
            size: entry.size(),
            compressed_size: Some(entry.compressed_size()),
            // ZIP 的 DOS 时间是不带时区的「墙上时间」，按同口径换算成时间戳展示，
            // 保证看到的日期时间与打包时一致（本地时区换算见 docs/architecture.md）。
            modified_unix: entry.last_modified().map(|dt| {
                lumen_core::units::timestamp_from_parts(
                    i64::from(dt.year()),
                    u32::from(dt.month()),
                    u32::from(dt.day()),
                    u32::from(dt.hour()),
                    u32::from(dt.minute()),
                    u32::from(dt.second()),
                )
            }),
            encrypted: entry.encrypted(),
            crc32: Some(entry.crc32()),
        });
    }

    Ok((
        ZipBackend {
            archive,
            index,
            indices,
        },
        entries,
    ))
}

/// 按**ZIP 内部序号**读取（校验用：重复条目也能逐条读到，不经过名称索引）。
pub(crate) fn read_zip_index<W: Write>(
    backend: &mut ZipBackend,
    index: usize,
    encrypted: bool,
    password: Option<&str>,
    writer: &mut W,
) -> Result<u64> {
    if encrypted && password.is_none() {
        return Err(LumenError::new(
            ErrorCode::OpenPasswordRequired,
            "此压缩包已加密，需要密码才能校验。",
        ));
    }
    let options = ZipReadOptions::new().password(password.map(str::as_bytes));
    let mut file = backend
        .archive
        .by_index_with_options(index, options)
        .map_err(map_read_error)?;
    std::io::copy(&mut file, writer).map_err(io_error("读取压缩包内容失败"))
}

fn map_read_error(err: zip::result::ZipError) -> LumenError {
    match err {
        // 密码错误与内容损坏必须区分（OPEN-04 vs EX-04/VF-01，R10）。
        zip::result::ZipError::InvalidPassword => {
            LumenError::new(ErrorCode::OpenPasswordRequired, "密码不正确，请重试。")
        }
        other => {
            LumenError::new(ErrorCode::ExtractEntryCorrupted, "无法解压该条目").with_source(other)
        }
    }
}

pub(crate) fn read<W: Write>(
    backend: &mut ZipBackend,
    entry_path: &str,
    encrypted: bool,
    password: Option<&str>,
    writer: &mut W,
) -> Result<u64> {
    if encrypted && password.is_none() {
        return Err(LumenError::new(
            ErrorCode::OpenPasswordRequired,
            "此压缩包已加密，需要密码才能读取。",
        ));
    }

    let index = *backend
        .index
        .get(entry_path)
        .ok_or_else(|| entry_not_found(entry_path))?;

    let options = ZipReadOptions::new().password(password.map(str::as_bytes));
    let mut file = backend
        .archive
        .by_index_with_options(index, options)
        .map_err(map_read_error)?;

    std::io::copy(&mut file, writer).map_err(io_error("写入目标文件失败"))
}
