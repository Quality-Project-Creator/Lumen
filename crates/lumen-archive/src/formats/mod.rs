//! 各格式后端。
//!
//! 每个后端只暴露三件事：列目录、流式读取单个条目、创建时的写入。
//! 统一在此层把底层库错误翻译成 [`lumen_core::LumenError`]，上层看不到 `zip::result::ZipError` 之类。

pub(crate) mod sevenz;
pub(crate) mod stream;
pub(crate) mod tar;
pub(crate) mod zip;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use lumen_core::{ArchiveFormat, ErrorCode, LumenError, Result};

/// 读取文件头部用于格式识别（ISO 需要 32 KiB 偏移，因此读 40 KiB）。
const MAGIC_PROBE_LEN: u64 = 40 * 1024;

pub(crate) fn detect_format(path: &Path) -> Result<ArchiveFormat> {
    let file = File::open(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => {
            LumenError::new(ErrorCode::OpenNotFound, "文件不存在或已被移动").with_source(err)
        }
        _ => LumenError::from_io(&err, "无法读取文件").with_source(err),
    })?;
    let mut magic = Vec::with_capacity(MAGIC_PROBE_LEN as usize);
    file.take(MAGIC_PROBE_LEN)
        .read_to_end(&mut magic)
        .map_err(|err| LumenError::from_io(&err, "无法读取文件头").with_source(err))?;
    Ok(ArchiveFormat::detect(path, &magic))
}

/// 把 `std::io::Error` 映射成解压/写入类错误。
pub(crate) fn io_error(context: &'static str) -> impl FnOnce(std::io::Error) -> LumenError {
    move |err| LumenError::from_io(&err, context).with_source(err)
}

/// 未找到指定条目。
pub(crate) fn entry_not_found(path: &str) -> LumenError {
    LumenError::new(
        ErrorCode::ExtractEntryCorrupted,
        format!("压缩包内已找不到“{path}”，可能已被移动或损坏。"),
    )
}

/// 归一化包内路径：统一 `/`、去掉前导 `./` 与末尾 `/`。
pub(crate) fn normalize_entry_path(raw: &str) -> String {
    let unified = raw.replace('\\', "/");
    let trimmed = unified.trim_start_matches("./").trim_end_matches('/');
    trimmed.to_string()
}
