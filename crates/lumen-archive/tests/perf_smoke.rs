//! 性能冒烟：7Z 创建的有界内存（PC-01 / R1）。
//!
//! 默认 `#[ignore]`：512 MiB 样本在 debug 下太慢，由 CI 的 Linux `perf-smoke` job
//! 用 release 构建显式执行：
//!
//! ```bash
//! cargo test --release -p lumen-archive --test perf_smoke --locked -- --ignored --nocapture
//! ```
//!
//! 判据：峰值 RSS（`/proc/self/status` 的 `VmHWM`）≤ 384 MiB。

use std::fs;
use std::io::Write;
use std::path::Path;

use lumen_archive::{create_archive, CancelToken, CreateOptions, NullProgress};
use lumen_core::ArchiveFormat;

const INPUT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PEAK_RSS_KIB: u64 = 384 * 1024;

/// 生成 `size` 字节的半随机内容（可压缩，但不会退化成全零）。分块写，避免自身吃内存。
fn write_pattern(path: &Path, size: u64) {
    let mut file = fs::File::create(path).expect("create sample");
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut written = 0u64;
    let mut state = 0x1234_5678_9abc_def0u64;
    while written < size {
        for chunk in buffer.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let bytes = state.to_le_bytes();
            let take = chunk.len().min(8);
            chunk[..take].copy_from_slice(&bytes[..take]);
        }
        let take = (size - written).min(buffer.len() as u64) as usize;
        file.write_all(&buffer[..take]).expect("write sample");
        written += take as u64;
    }
    file.sync_all().expect("sync sample");
}

fn peak_rss_kib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmHWM:") {
            return value
                .trim()
                .trim_end_matches(" kB")
                .trim()
                .parse::<u64>()
                .ok();
        }
    }
    None
}

#[test]
#[ignore = "512 MiB 样本：由 CI perf-smoke job 以 release 显式执行"]
fn create_512mib_7z_stays_under_memory_budget() {
    if !cfg!(target_os = "linux") {
        eprintln!("仅 Linux 采样 VmHWM，跳过");
        return;
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("大样本");
    fs::create_dir_all(&source).expect("mkdir");
    write_pattern(&source.join("data.bin"), INPUT_BYTES);

    let baseline = peak_rss_kib().unwrap_or(0);
    let target = temp.path().join("perf.7z");
    let started = std::time::Instant::now();
    let outcome = create_archive(
        &CreateOptions::new(target.clone(), vec![source]).with_format(ArchiveFormat::SevenZ),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create 512 MiB 7z");
    let elapsed = started.elapsed();
    let peak = peak_rss_kib().unwrap_or(baseline);

    println!(
        "512 MiB 7z：输入 {} 字节，输出 {} 字节，耗时 {:.1}s，峰值 RSS {} MiB（基线 {} MiB）",
        outcome.bytes_in,
        outcome.bytes_out,
        elapsed.as_secs_f64(),
        peak / 1024,
        baseline / 1024
    );

    assert!(outcome.verified, "创建后自检必须通过");
    assert!(
        peak <= MAX_PEAK_RSS_KIB,
        "峰值 RSS {peak} KiB 超过预算 {MAX_PEAK_RSS_KIB} KiB（PC-01）"
    );
}
