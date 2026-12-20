//! 7Z 写入器：LZMA2、有界固实块、时间戳、目录条目、取消与进度。
//!
//! 内存约束（PC-01、范围 3.3 第 3 条）：
//! - 按**未压缩字节**把文件分组成固实块（默认 64 MiB/块），组间 flush；
//! - 绝不把整个输入读进内存，也不把整个归档缓冲起来；
//! - 字典大小不超过单个块（见 `CompressionLevel::lzma2_dictionary`）。
//!
//! 加密（范围 3.3 第 7 条）：使用 `AesEncoderOptions` + `set_encrypt_header`；
//! 空密码视为无效，未加密时不会误用头部加密。

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

use lumen_core::{CompressionLevel, ErrorCode, LumenError, Result};
use sevenz_rust2::encoder_options::{AesEncoderOptions, EncoderOptions, Lzma2Options};
use sevenz_rust2::{
    ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, Error as SevenZError, NtTime,
    Password, SourceReader,
};

use super::plan::PlannedEntry;
use super::ProgressTracker;
use crate::{cancelled, CancelToken};

/// 单个固实块允许的未压缩字节数（Q1：默认 64 MiB）。
pub(crate) const SOLID_BLOCK_BYTES: u64 = 64 * 1024 * 1024;

/// 7Z AES-256 的密钥派生轮数（`2^19` 轮 SHA-256，与 7-Zip 默认一致）。
///
/// `sevenz-rust2` 的 `AesEncoderOptions` 默认只有 `2^8`（256 轮），
/// 对离线爆破几乎没有阻力（SEC-01）。库允许的上限是 24，这里取 7-Zip 的默认值 19。
pub(crate) const AES_CYCLES_POWER: u8 = 19;

/// 写 7Z 到 `file`（目标目录内的临时文件）。
pub(crate) fn write_sevenz<W: Write + std::io::Seek>(
    file: W,
    entries: &[PlannedEntry],
    level: CompressionLevel,
    encryption: Option<(&str, bool)>,
    tracker: &ProgressTracker<'_>,
    cancel: &CancelToken,
) -> Result<()> {
    let mut writer = ArchiveWriter::new(file).map_err(|err| sz_error("无法创建 7Z 压缩包", err))?;

    let mut methods: Vec<EncoderConfiguration> = Vec::new();
    if let Some((password, _)) = encryption {
        if password.is_empty() {
            return Err(LumenError::new(
                ErrorCode::CreateInvalidPassword,
                "7Z 加密需要非空密码。",
            ));
        }
        // 解码顺序：先 AES 再 LZMA2 → 写入顺序：先压缩后加密。
        let mut aes = AesEncoderOptions::new(Password::new(password));
        // 库默认只有 2^8 轮；显式抬到 7-Zip 默认的 2^19（SEC-01）。
        aes.num_cycles_power = AES_CYCLES_POWER;
        methods.push(EncoderConfiguration::from(aes));
    }
    let mut lzma2 = Lzma2Options::from_level(level.lzma2_level());
    lzma2.set_dictionary_size(level.lzma2_dictionary());
    methods.push(
        EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(EncoderOptions::Lzma2(lzma2)),
    );
    writer.set_content_methods(methods);
    // 未加密时显式关闭头部加密，避免「默认 true」造成误用。
    writer.set_encrypt_header(encryption.map(|(_, header)| header).unwrap_or(false));

    let processed = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let mut pending: Vec<PlannedEntry> = Vec::new();
    let mut pending_bytes = 0u64;
    let mut done_items = 0usize;

    for entry in entries {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if entry.is_dir {
            // 目录没有数据流，独立推送，保证「空目录」在包里真实存在。
            flush_block(
                &mut writer,
                &mut pending,
                &mut pending_bytes,
                tracker,
                cancel,
                &processed,
                &mut done_items,
            )?;
            writer
                .push_archive_entry::<fs::File>(archive_entry(entry), None)
                .map_err(|err| map_write_error(err, cancel))?;
            done_items += 1;
            tracker.report_item(done_items, Some(&entry.name), processed.get());
            continue;
        }

        // 块上限用「未压缩字节」判定：单个大文件会独占一块并流式写入。
        if pending_bytes + entry.size > SOLID_BLOCK_BYTES && !pending.is_empty() {
            flush_block(
                &mut writer,
                &mut pending,
                &mut pending_bytes,
                tracker,
                cancel,
                &processed,
                &mut done_items,
            )?;
        }
        pending_bytes += entry.size;
        pending.push(entry.clone());
        if pending_bytes >= SOLID_BLOCK_BYTES {
            flush_block(
                &mut writer,
                &mut pending,
                &mut pending_bytes,
                tracker,
                cancel,
                &processed,
                &mut done_items,
            )?;
        }
    }

    flush_block(
        &mut writer,
        &mut pending,
        &mut pending_bytes,
        tracker,
        cancel,
        &processed,
        &mut done_items,
    )?;

    if cancel.is_cancelled() {
        return Err(cancelled());
    }

    let mut file = writer.finish().map_err(|err| {
        if cancel.is_cancelled() {
            cancelled()
        } else {
            LumenError::new(ErrorCode::AppInternal, "完成 7Z 压缩包失败").with_source(err)
        }
    })?;
    file.flush()
        .map_err(|err| LumenError::from_io(&err, "写入 7Z 压缩包失败"))?;
    Ok(())
}

/// 把一个固实块写进归档。
fn flush_block<W: Write + std::io::Seek>(
    writer: &mut ArchiveWriter<W>,
    pending: &mut Vec<PlannedEntry>,
    pending_bytes: &mut u64,
    tracker: &ProgressTracker<'_>,
    cancel: &CancelToken,
    processed: &std::rc::Rc<std::cell::Cell<u64>>,
    done_items: &mut usize,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let mut archive_entries = Vec::with_capacity(pending.len());
    let mut readers = Vec::with_capacity(pending.len());
    for entry in pending.iter() {
        archive_entries.push(archive_entry(entry));
        // 不在规划阶段 `File::open`：1500 个小文件同处一个固实块时，那会同时占用
        // 1500 个 fd（macOS GUI 进程上限 256）。`LazyFile` 读到才打开、EOF 立即关闭，
        // 块内同时打开的 fd 恒为 1。
        readers.push(SourceReader::new(CountingReader {
            inner: LazyFile::new(entry.source.clone()),
            name: entry.name.clone(),
            tracker,
            cancel,
            processed: processed.clone(),
        }));
    }

    writer
        .push_archive_entries(archive_entries, readers)
        .map_err(|err| {
            if cancel.is_cancelled() {
                cancelled()
            } else {
                sz_error("写入 7Z 条目失败", err)
            }
        })?;

    *done_items += pending.len();
    tracker.report_item(
        *done_items,
        pending.last().map(|entry| entry.name.as_str()),
        processed.get(),
    );
    pending.clear();
    *pending_bytes = 0;
    Ok(())
}

fn archive_entry(entry: &PlannedEntry) -> ArchiveEntry {
    let mut result = ArchiveEntry {
        name: entry.name.clone(),
        has_stream: !entry.is_dir,
        is_directory: entry.is_dir,
        ..Default::default()
    };
    if let Some(modified) = entry.modified {
        if let Ok(time) = NtTime::try_from(modified) {
            result.last_modified_date = time;
            result.has_last_modified_date = true;
        }
    }
    result
}

/// 把底层 7Z 错误映射成 [`LumenError`]，不把库错误泄漏到 UI。
fn sz_error(context: &'static str, err: SevenZError) -> LumenError {
    match &err {
        SevenZError::Io(io, _) if io.kind() == std::io::ErrorKind::StorageFull => LumenError::new(
            ErrorCode::CreateNotEnoughSpace,
            "磁盘空间不足，压缩包未能写入。",
        )
        .with_source(err),
        // 来源文件在读取时才打开（`LazyFile`）：保留「来源缺失」的可诊断错误码。
        SevenZError::Io(io, _) if io.kind() == std::io::ErrorKind::NotFound => {
            LumenError::new(ErrorCode::ExtractSourceMissing, format!("{context}：{io}"))
                .with_source(err)
        }
        _ => LumenError::new(ErrorCode::AppInternal, context).with_source(err),
    }
}

fn map_write_error(err: SevenZError, cancel: &CancelToken) -> LumenError {
    if cancel.is_cancelled() {
        return cancelled();
    }
    if let SevenZError::Io(io, _) = &err {
        if io.kind() == std::io::ErrorKind::Interrupted {
            return cancelled();
        }
    }
    sz_error("写入 7Z 条目失败", err)
}

/// 计数 + 取消 + 进度合一的读取包装器。
struct CountingReader<'a, 't> {
    inner: LazyFile,
    name: String,
    tracker: &'a ProgressTracker<'t>,
    cancel: &'a CancelToken,
    processed: std::rc::Rc<std::cell::Cell<u64>>,
}

impl Read for CountingReader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "已取消",
            ));
        }
        let read = self.inner.read(buf)?;
        if read > 0 {
            let processed = self.processed.get() + read as u64;
            self.processed.set(processed);
            self.tracker.maybe_report(processed, Some(&self.name));
        }
        Ok(read)
    }
}

/// 按需打开、读到 EOF 立即关闭的源文件。
///
/// 固实块里的小文件如果一开始就全部 `open`，fd 数量等于块内条目数；
/// macOS GUI 进程的软上限是 256，1500 个小文件会直接 `EMFILE`。
struct LazyFile {
    path: PathBuf,
    file: Option<fs::File>,
    finished: bool,
}

impl LazyFile {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            finished: false,
        }
    }
}

impl Read for LazyFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        if self.file.is_none() {
            let file = fs::File::open(&self.path).map_err(|err| {
                std::io::Error::new(
                    err.kind(),
                    format!("无法读取“{}”：{err}", self.path.display()),
                )
            })?;
            self.file = Some(file);
        }
        let read = self
            .file
            .as_mut()
            .map(|file| file.read(buf))
            .unwrap_or(Ok(0))?;
        if read == 0 {
            // 读完立刻释放 fd，块内其它条目还没开始读。
            self.file = None;
            self.finished = true;
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_block_limit_is_bounded() {
        // PC-01 的前提：块大小必须是有限的常数，且不超过 128 MiB。
        const { assert!(SOLID_BLOCK_BYTES > 0) };
        const { assert!(SOLID_BLOCK_BYTES <= 128 * 1024 * 1024) };
    }

    #[test]
    fn aes_kdf_matches_7zip_default() {
        // SEC-01：库默认 2^8（256 轮）对离线爆破几乎没有阻力。
        assert_eq!(AES_CYCLES_POWER, 19);
        // 库上限 24：超过会被拒绝/回退，这个约束在编译期即可保证。
        const { assert!(AES_CYCLES_POWER <= 24) };
    }

    /// 构造 `count` 个小文件，返回（目录守卫, 路径列表）。
    ///
    /// 只被 Linux 的 fd 用例使用；按实际使用范围收窄，避免 Windows/macOS 测试目标
    /// 把它当死代码（clippy `-D dead-code`）。
    #[cfg(target_os = "linux")]
    fn small_files(count: usize) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut paths = Vec::with_capacity(count);
        for index in 0..count {
            let path = dir.path().join(format!("f{index:04}.txt"));
            std::fs::write(&path, vec![b'x'; 512]).expect("write");
            paths.push(path);
        }
        (dir, paths)
    }

    /// 只统计指向本用例临时目录的 fd。
    ///
    /// 进程里还有其它并行测试打开的文件，数 `/proc/self/fd` 的总量会被干扰；
    /// 按 `readlink` 的目标路径过滤后，断言才稳定且仍然严格。
    #[cfg(target_os = "linux")]
    fn open_fds_in(dir: &std::path::Path) -> usize {
        let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
            return 0;
        };
        let prefix = dir.to_string_lossy().into_owned();
        entries
            .flatten()
            .filter(|entry| {
                std::fs::read_link(entry.path())
                    .map(|target| target.to_string_lossy().starts_with(prefix.as_str()))
                    .unwrap_or(false)
            })
            .count()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lazy_reader_keeps_at_most_one_fd_open() {
        // P1 回归：1500 个来源同处一个固实块时，不得同时持有 1500 个 fd。
        let (dir, paths) = small_files(64);
        let mut readers: Vec<LazyFile> = paths.into_iter().map(LazyFile::new).collect();
        assert_eq!(open_fds_in(dir.path()), 0, "构造阶段不应打开任何文件");

        let mut buffer = [0u8; 256];
        for reader in readers.iter_mut() {
            let mut total = 0;
            loop {
                let read = reader.read(&mut buffer).expect("read");
                if read == 0 {
                    break;
                }
                total += read;
                assert_eq!(
                    open_fds_in(dir.path()),
                    1,
                    "读取期间同一时刻只应有一个来源 fd"
                );
            }
            assert_eq!(total, 512);
            assert_eq!(open_fds_in(dir.path()), 0, "读完一个文件后应立即关闭句柄");
        }
        assert_eq!(open_fds_in(dir.path()), 0, "全部读完后不应残留来源 fd");
    }
}
