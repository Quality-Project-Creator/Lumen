//! ZIP 写入器：明文 Deflate 与 AES-256 加密共用条目规划与时间戳逻辑。
//!
//! 加密相关约束（v0.2.0 范围 3.4、SC-04）：
//! - 只提供 AES-256（AE-1/AE-2 由 `zip` 按条目大小选择，两者都是 AES-256 强度）；
//! - 目录条目不加密；
//! - 不提供 ZipCrypto（Windows 资源管理器兼容性另有提示，不靠降级算法解决）。

use std::fs;
use std::io::{BufWriter, Write};

use lumen_core::units::utc_parts;
use lumen_core::{CompressionLevel, ErrorCode, LumenError, Result};
use zip::write::FullFileOptions;
use zip::{AesMode, CompressionMethod, ZipWriter};

use super::plan::PlannedEntry;
use super::{copy_with_progress, ProgressTracker};
use crate::CancelToken;

/// 写 ZIP 到 `file`（已按事务要求建好的目标目录内临时文件）。
pub(crate) fn write_zip<W: Write + std::io::Seek>(
    writer: W,
    entries: &[PlannedEntry],
    level: CompressionLevel,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<()> {
    let mut writer = ZipWriter::new(BufWriter::new(writer));
    let deflate_level = level.deflate_level();
    let mut processed = 0u64;

    for (index, entry) in entries.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(crate::cancelled());
        }

        let mut options = FullFileOptions::default()
            .compression_method(if entry.is_dir {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            })
            .compression_level(if entry.is_dir {
                None
            } else {
                Some(deflate_level)
            });
        if let Some(time) = entry.modified.and_then(unix_seconds).and_then(zip_datetime) {
            options = options.last_modified_time(time);
        }
        if !entry.is_dir {
            if let Some(password) = password {
                options = options.with_aes_encryption(AesMode::Aes256, password);
            }
        }

        if entry.is_dir {
            writer
                .add_directory(format!("{}/", entry.name), options)
                .map_err(|err| zip_error("无法写入目录条目", err))?;
        } else {
            writer
                .start_file(entry.name.clone(), options)
                .map_err(|err| zip_error("无法写入文件条目", err))?;
            let source = fs::File::open(&entry.source).map_err(|err| {
                LumenError::from_io(&err, format!("无法读取“{}”", entry.source.display()))
            })?;
            let copied = copy_with_progress(
                source,
                &mut writer,
                &entry.name,
                tracker,
                cancel,
                &mut processed,
            )?;
            let _ = copied;
        }

        tracker.report_item(index + 1, Some(&entry.name), processed);
    }

    if cancel.is_cancelled() {
        return Err(crate::cancelled());
    }

    let mut buffered = writer
        .finish()
        .map_err(|err| zip_error("完成压缩包失败", err))?;
    buffered
        .flush()
        .map_err(|err| LumenError::from_io(&err, "写入压缩包失败"))?;
    Ok(())
}

fn unix_seconds(time: std::time::SystemTime) -> Option<i64> {
    time.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs() as i64)
}

/// Unix 时间 → ZIP 的 DOS 时间（本地墙上时间，读取端同口径）。
///
/// 1980 年之前的时间无法用 DOS 时间表示，返回 `None` 由 zip 使用默认值。
fn zip_datetime(unix: i64) -> Option<zip::DateTime> {
    let (year, month, day, hour, minute, second) = utc_parts(unix);
    if !(1980..=2107).contains(&year) {
        return None;
    }
    zip::DateTime::from_date_and_time(
        year as u16,
        month as u8,
        day as u8,
        hour as u8,
        minute as u8,
        second as u8,
    )
    .ok()
}

pub(crate) fn zip_error(context: &'static str, err: zip::result::ZipError) -> LumenError {
    match err {
        zip::result::ZipError::Io(io) if io.kind() == std::io::ErrorKind::StorageFull => {
            LumenError::new(
                ErrorCode::CreateNotEnoughSpace,
                "磁盘空间不足，压缩包未能写入。",
            )
            .with_source(io)
        }
        other => LumenError::new(ErrorCode::AppInternal, context).with_source(other),
    }
}
