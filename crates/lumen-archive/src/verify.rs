//! 手动校验：与解压共享读取后端，但**不写盘**。
//!
//! 约束（v0.2.0 范围 3.5）：
//! 1. 逐条目读取到 [`std::io::sink`]，ZIP/7Z 依赖库的 CRC 校验；
//! 2. 按条目序号遍历，不依赖「名称 → 索引」映射（重复条目也要逐条校验）；
//! 3. 缺密码返回 `OPEN-04`，密码错误同样 `OPEN-04`，内容损坏才是 `VF-01`；
//! 4. 条目数 / 单条体积 / 总量 / 层级沿用解压侧的硬上限，超限立即停止；
//! 5. 取消在条目边界与读取回调中检查，取消后不留下任何文件（本模块不建文件）；
//! 6. 结果只包含条目名、失败类型与计数，不含密码；日志同样不写密码。

use std::io::Write;
use std::path::Path;

use lumen_core::{ArchiveFormat, ErrorCode, LumenError, Result, TaskProgress};

use crate::archive::{Archive, OpenOptions, MAX_ENTRY_DEPTH};
use crate::create::SecretPassword;
use crate::extract::{MAX_ENTRY_OUTPUT, MAX_OUTPUT_RATIO, MAX_TOTAL_OUTPUT, RATIO_BASE_FLOOR};
use crate::formats::sevenz::{self, StreamDecision};
use crate::{cancelled, CancelToken, ProgressSink};

/// 校验失败条目最多保留多少条（避免恶意包把失败列表撑爆内存）。
pub const MAX_VERIFY_FAILURES: usize = 100;

/// 校验上限：默认与解压侧一致（SC-05）。
#[derive(Debug, Clone)]
pub struct VerifyLimits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
    pub max_depth: usize,
}

impl Default for VerifyLimits {
    fn default() -> Self {
        Self {
            max_entries: crate::archive::MAX_OPEN_ENTRIES,
            max_entry_bytes: MAX_ENTRY_OUTPUT,
            // 总量上限仍按「包大小 × 200 或 32 GiB」在运行时收窄，这里只是绝对上限。
            max_total_bytes: MAX_TOTAL_OUTPUT,
            max_depth: MAX_ENTRY_DEPTH,
        }
    }
}

/// 校验参数。
///
/// 密码用 [`SecretPassword`] 承载：不 `Clone`、析构清零、`Debug` 只打印 `***`
/// （P2：`VerifyOptions` 不再持有可被日志打印的明文）。
#[derive(Debug, Default)]
pub struct VerifyOptions {
    pub password: Option<SecretPassword>,
    pub limits: VerifyLimits,
}

impl VerifyOptions {
    pub fn new(password: Option<SecretPassword>) -> Self {
        Self {
            password,
            limits: VerifyLimits::default(),
        }
    }
}

/// 一个损坏条目。
#[derive(Debug, Clone)]
pub struct VerifyFailure {
    pub path: String,
    /// 失败原因（稳定错误码，便于 UI 显示 `VF-01` 与具体条目）。
    pub code: ErrorCode,
    pub detail: String,
}

/// 校验结论。
#[derive(Debug, Clone, Default)]
pub struct VerifyOutcome {
    /// 实际读取校验过的条目数（目录不计）。
    pub entries: usize,
    pub bytes: u64,
    pub failures: Vec<VerifyFailure>,
    /// 失败条目总数可能大于 `failures.len()`（列表有上限）。
    pub failure_count: usize,
}

impl VerifyOutcome {
    pub fn is_ok(&self) -> bool {
        self.failure_count == 0
    }

    pub fn first_failure(&self) -> Option<&VerifyFailure> {
        self.failures.first()
    }
}

/// 校验一个压缩包（只读）。
pub fn verify_archive(
    path: &Path,
    options: &VerifyOptions,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<VerifyOutcome> {
    let archive_bytes = std::fs::metadata(path)
        .map(|meta| meta.len())
        .unwrap_or_default();
    let total_limit = options.limits.max_total_bytes.min(
        archive_bytes
            .max(RATIO_BASE_FLOOR)
            .saturating_mul(MAX_OUTPUT_RATIO),
    );

    let open = || -> Result<Archive> {
        match options.password.as_ref().map(SecretPassword::expose) {
            Some(password) if !password.is_empty() => {
                Archive::open_with(path, OpenOptions::with_password(password.to_string()))
            }
            _ => Archive::open(path),
        }
    };
    let mut archive = open().map_err(|error| match error.code() {
        // 缺密码/密码错误的压缩包，校验与打开同语义（OPEN-04）。
        ErrorCode::OpenPasswordRequired => error,
        // 头部都解不开的包：校验结论就是「损坏」（VF-01），不是「打不开」。
        ErrorCode::OpenCorrupted => LumenError::new(
            ErrorCode::VerifyCorrupted,
            "压缩包头部无法解析，内容已损坏。",
        )
        .with_source(error),
        _ => error,
    })?;

    let encrypted = archive.entries().iter().any(|entry| entry.encrypted);
    if encrypted
        && options
            .password
            .as_ref()
            .map(|password| password.is_empty())
            .unwrap_or(true)
    {
        return Err(LumenError::new(
            ErrorCode::OpenPasswordRequired,
            "此压缩包已加密，需要密码才能校验。",
        ));
    }

    let entries = archive.entries().to_vec();
    if entries.len() > options.limits.max_entries {
        return Err(LumenError::new(
            ErrorCode::OpenTooComplex,
            format!(
                "压缩包包含超过 {} 个条目，超出校验上限。",
                options.limits.max_entries
            ),
        ));
    }
    if entries
        .iter()
        .any(|entry| entry.path.split('/').count() > options.limits.max_depth)
    {
        return Err(LumenError::new(
            ErrorCode::OpenTooComplex,
            "压缩包内的路径层级超过校验上限。",
        ));
    }

    // 7Z 必须单次打开、按固实块顺序单遍解码：逐条目按名读回会让每条都从块 0
    // 重新解码（自检默认开启，多条目 7Z 会退化成 O(N²) 而「卡死」）。
    if archive.format() == ArchiveFormat::SevenZ {
        let password = options.password.as_ref().map(SecretPassword::expose);
        return verify_sevenz(
            path,
            password,
            options,
            progress,
            cancel,
            &entries,
            total_limit,
        );
    }

    let total_entries = entries.len() as u64;
    // 声明的解压总量只用于进度条分母；真正的上限由 `total_limit` 收口。
    let declared_total = entries
        .iter()
        .map(|entry| entry.size)
        .sum::<u64>()
        .min(total_limit)
        .max(1);
    let mut verified = 0usize;
    let mut bytes = 0u64;
    let mut failures = Vec::new();
    let mut failure_count = 0usize;

    for (position, entry) in entries.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if entry.path.split('/').count() > options.limits.max_depth {
            return Err(LumenError::new(
                ErrorCode::OpenTooComplex,
                "压缩包内的路径层级超过校验上限。",
            ));
        }
        if entry.is_dir() {
            progress.report(TaskProgress {
                processed_items: position as u64 + 1,
                total_items: Some(total_entries),
                processed_bytes: bytes,
                total_bytes: Some(declared_total),
                current_item: Some(entry.path.clone()),
                bytes_per_second: None,
            });
            continue;
        }

        let mut sink = LimitedSink::new(options.limits.max_entry_bytes, cancel.clone());
        let result = archive.read_entry_at(position, &mut sink);
        bytes += sink.total;
        if bytes > total_limit {
            return Err(LumenError::new(
                ErrorCode::ExtractSizeLimit,
                "校验时解出内容超过安全上限，已停止。",
            ));
        }

        match result {
            Ok(_) => verified += 1,
            Err(error) if error.code() == ErrorCode::TaskCancelled => return Err(error),
            Err(error) if error.code() == ErrorCode::OpenPasswordRequired => return Err(error),
            Err(error) if error.code() == ErrorCode::ExtractSizeLimit => return Err(error),
            Err(error) => {
                failure_count += 1;
                if failures.len() < MAX_VERIFY_FAILURES {
                    failures.push(VerifyFailure {
                        path: entry.path.clone(),
                        code: ErrorCode::VerifyCorrupted,
                        detail: format!("{}：{}", error.code().as_str(), error.detail()),
                    });
                }
            }
        }

        progress.report(TaskProgress {
            processed_items: position as u64 + 1,
            total_items: Some(total_entries),
            processed_bytes: bytes,
            total_bytes: Some(declared_total),
            current_item: Some(entry.path.clone()),
            bytes_per_second: None,
        });
    }

    Ok(VerifyOutcome {
        entries: verified,
        bytes,
        failures,
        failure_count,
    })
}

/// 7Z 的单遍校验：一次打开、按固实块顺序解码（O(N)）。
#[allow(clippy::too_many_arguments)]
fn verify_sevenz(
    path: &Path,
    password: Option<&str>,
    options: &VerifyOptions,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
    entries: &[lumen_core::EntryMeta],
    total_limit: u64,
) -> Result<VerifyOutcome> {
    let total_entries = entries.len() as u64;
    let declared_total = entries
        .iter()
        .map(|entry| entry.size)
        .sum::<u64>()
        .min(total_limit)
        .max(1);

    let mut verified = 0usize;
    let mut bytes = 0u64;
    let mut failures: Vec<VerifyFailure> = Vec::new();
    let mut failure_count = 0usize;
    let mut seen = 0usize;
    let mut current = String::new();
    let mut processed_items = 0u64;

    let stream = sevenz::verify_stream(path, password, |name, is_dir, _size, reader| {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        seen += 1;
        if seen > options.limits.max_entries {
            return Err(LumenError::new(
                ErrorCode::OpenTooComplex,
                format!(
                    "压缩包包含超过 {} 个条目，超出校验上限。",
                    options.limits.max_entries
                ),
            ));
        }
        if name.split('/').count() > options.limits.max_depth {
            return Err(LumenError::new(
                ErrorCode::OpenTooComplex,
                "压缩包内的路径层级超过校验上限。",
            ));
        }
        if is_dir {
            report_item(
                progress,
                &mut processed_items,
                bytes,
                total_entries,
                declared_total,
                name,
            );
            return Ok(StreamDecision::Continue);
        }

        current.clear();
        current.push_str(name);
        let mut sink = LimitedSink::new(options.limits.max_entry_bytes, cancel.clone());
        let result = std::io::copy(reader, &mut sink);
        bytes += sink.total;
        if sink.exceeded || bytes > total_limit {
            return Err(LumenError::new(
                ErrorCode::ExtractSizeLimit,
                "校验时解出内容超过安全上限，已停止。",
            ));
        }
        match result {
            Ok(_) => verified += 1,
            Err(_) if cancel.is_cancelled() => return Err(cancelled()),
            Err(error) => {
                // 条目内容损坏：记录并跳过同一固实块的剩余条目（它们已经解不出来）。
                failure_count += 1;
                if failures.len() < MAX_VERIFY_FAILURES {
                    failures.push(VerifyFailure {
                        path: name.to_string(),
                        code: ErrorCode::VerifyCorrupted,
                        detail: format!("读取条目失败：{error}"),
                    });
                }
                report_item(
                    progress,
                    &mut processed_items,
                    bytes,
                    total_entries,
                    declared_total,
                    name,
                );
                return Ok(StreamDecision::SkipBlock);
            }
        }
        report_item(
            progress,
            &mut processed_items,
            bytes,
            total_entries,
            declared_total,
            name,
        );
        Ok(StreamDecision::Continue)
    });

    match stream {
        Ok(()) => {}
        // 块尾 CRC 失败：库会在整块读完后才报错，归到当前条目上。
        Err(error) if error.code() == ErrorCode::ExtractEntryCorrupted => {
            if failure_count == 0 {
                failure_count = 1;
                failures.push(VerifyFailure {
                    path: current.clone(),
                    code: ErrorCode::VerifyCorrupted,
                    detail: format!("{}：{}", error.code().as_str(), error.detail()),
                });
            }
        }
        Err(error) => return Err(error),
    }

    Ok(VerifyOutcome {
        entries: verified,
        bytes,
        failures,
        failure_count,
    })
}

/// 单遍校验的进度上报（作为自由函数，避免闭包同时可变借走计数与字节数）。
fn report_item(
    progress: &dyn ProgressSink,
    processed_items: &mut u64,
    bytes: u64,
    total_entries: u64,
    declared_total: u64,
    item: &str,
) {
    *processed_items += 1;
    progress.report(TaskProgress {
        processed_items: *processed_items,
        total_items: Some(total_entries),
        processed_bytes: bytes,
        total_bytes: Some(declared_total),
        current_item: Some(item.to_string()),
        bytes_per_second: None,
    });
}

/// 只统计、不落盘的写入器；超过单条上限立即失败（EX-08）。
struct LimitedSink {
    total: u64,
    limit: u64,
    cancel: CancelToken,
    /// 是否因超过单条上限而失败（用于和「条目损坏的读错误」区分）。
    exceeded: bool,
}

impl LimitedSink {
    fn new(limit: u64, cancel: CancelToken) -> Self {
        Self {
            total: 0,
            limit,
            cancel,
            exceeded: false,
        }
    }
}

impl Write for LimitedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "已取消",
            ));
        }
        self.total += buf.len() as u64;
        if self.total > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "条目超过单条解压上限",
            ));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_default_to_extraction_bounds() {
        let limits = VerifyLimits::default();
        assert_eq!(limits.max_entries, crate::archive::MAX_OPEN_ENTRIES);
        assert_eq!(limits.max_entry_bytes, MAX_ENTRY_OUTPUT);
        assert_eq!(limits.max_depth, MAX_ENTRY_DEPTH);
        assert!(limits.max_total_bytes > 0);
    }

    #[test]
    fn options_debug_redacts_password() {
        // P2：`VerifyOptions` 曾经持有 `Option<String>`，`{:?}` 会直接把明文打进日志。
        let options = VerifyOptions::new(Some(SecretPassword::new("correct-horse")));
        let debug = format!("{options:?}");
        assert!(!debug.contains("correct-horse"), "{debug}");
        assert!(debug.contains("***"), "{debug}");
        let empty = format!("{:?}", VerifyOptions::new(Some(SecretPassword::new(""))));
        assert!(!empty.contains("correct-horse"));
    }

    #[test]
    fn outcome_reports_first_failure() {
        let outcome = VerifyOutcome {
            entries: 2,
            bytes: 10,
            failures: vec![VerifyFailure {
                path: "a.txt".to_string(),
                code: ErrorCode::VerifyCorrupted,
                detail: "x".to_string(),
            }],
            failure_count: 1,
        };
        assert!(!outcome.is_ok());
        assert_eq!(
            outcome.first_failure().map(|f| f.path.as_str()),
            Some("a.txt")
        );
    }
}
