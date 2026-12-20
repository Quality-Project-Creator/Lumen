//! 性能与资源回归：**有阈值**的 benchmark，超阈值直接失败并打印实测值。
//!
//! 与 `perf_smoke.rs`（512 MiB 7Z 创建的峰值内存）互补，这里盯住三条用户能感知的路径：
//!
//! | 用例 | 指标 | 为什么值得盯 |
//! | --- | --- | --- |
//! | `tar.xz` 打开 | 峰值 RSS + 耗时 | `.tar.xz` 必须先解到临时文件才能建索引；实现若改成「整包读进内存」，界面会在大包上被 OOM 杀掉 |
//! | 1500 条目打开 | 耗时 | E2E 里的真实样本规模，决定「双击后要等多久」 |
//! | 10000 条目打开 | 耗时 | 接近 `MAX_OPEN_ENTRIES`，防止目录解析退化成 O(n²)（隐式目录补齐曾经就是） |
//!
//! 运行方式（与 CI 一致，release 构建，否则耗时没有参考意义）：
//!
//! ```bash
//! cargo test --release -p lumen-archive --test perf_regression --locked -- --ignored --nocapture
//! ```
//!
//! **平台**：只在 Linux 上跑。峰值内存取自 `/proc/self/status` 的 `VmHWM`，
//! 且 GitHub 的 macOS/Windows runner 单核性能与内存压力差异大，耗时阈值会变成噪音；
//! 因此 CI 的 `perf` job 固定 `ubuntu-latest`。非 Linux 上执行时显式打印「跳过原因」并返回，
//! 不会伪装成通过（CI 里根本不会走到这条分支）。
//!
//! **阈值口径**：按「用户可感知上限」定，而不是按实测值乘一个倍数。
//! 基准是 2026-12-20 本机（Linux x86_64，5 vCPU / 9 GB，release）实测：
//! `tar.xz` 0.45s / 4.5 MiB、1500 条目 0.008s、10000 条目 0.014s。
//! 阈值比实测宽 10–300 倍，但都落在「用户会抱怨」的边界内：
//! 真正的回归（例如隐式目录补齐退回 O(n²)、把整包读进内存）会成百上千倍地超。
//! 实测值每次都会打印；要收紧就改常量，并在 PR 里写明依据。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lumen_archive::Archive;
use tempfile::TempDir;

/// `tar.xz` 打开：允许的峰值内存增量（MiB）。
///
/// 实现是「xz 解码 → 临时 tar → 顺序建索引」，内存应与条目数线性相关且很小（实测 4.5 MiB）。
/// 128 MiB 是为了挡住「整包读进内存」这类退化：32 GiB 上限的包会直接 OOM。
const TAR_XZ_MAX_PEAK_MIB: u64 = 128;

/// `tar.xz` 打开：允许的耗时上限（秒）。实测 0.45s；超过 5s 用户会明显感到「没反应」。
const TAR_XZ_MAX_SECONDS: f64 = 5.0;

/// 1500 条目打开：允许的耗时上限（秒）。实测 0.008s；3s 是「双击后仍然空白」的体验红线。
const OPEN_1500_MAX_SECONDS: f64 = 3.0;

/// 10000 条目打开：允许的耗时上限（秒）。实测 0.014s；8s 是接近 `MAX_OPEN_ENTRIES` 的上限预算。
const OPEN_10000_MAX_SECONDS: f64 = 8.0;

/// `tar.xz` 样本：文件数与单文件大小（总计约 6 MiB，压缩后约 1–2 MiB）。
const TAR_XZ_FILES: usize = 400;
const TAR_XZ_FILE_BYTES: usize = 16 * 1024;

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

/// 重置 `VmHWM`（内核允许写入 `5` 清除峰值），让「打开阶段」的峰值不被样本生成阶段污染。
///
/// 返回是否重置成功；失败时调用方改用「基线差」口径。
fn reset_peak_rss() -> bool {
    fs::write("/proc/self/clear_refs", "5").is_ok()
}

fn rss_mib(kib: u64) -> f64 {
    kib as f64 / 1024.0
}

fn linux_only(name: &str) -> bool {
    if cfg!(target_os = "linux") {
        return true;
    }
    eprintln!("[跳过] {name}：峰值 RSS 依赖 /proc，且耗时阈值只在 Linux runner 校准");
    false
}

/// 生成一份可压缩但不会退化成全零的内容（避免 xz 压缩率极端导致样本过小）。
fn payload(seed: usize, size: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ seed as u64;
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(size);
    out
}

/// 用 `tar` + 系统 `xz` 造一个真实的 `.tar.xz`。
///
/// 只用于**生成样本**：被测路径是 Lumen 自己的 `Archive::open`。
/// 用 `xz` 而不是仓库里的编码器，是因为 workspace 的 `lzma-rust2` 只开了解码特性
/// （`std` + `xz`），给测试单独开编码器会把产品构建也带胖，不划算。
fn make_tar_xz(dir: &Path, files: usize, file_bytes: usize) -> PathBuf {
    let xz = which("xz")
        .expect("需要系统 xz（ubuntu-latest 自带；本地请安装 xz-utils）才能生成 .tar.xz 样本");
    let tar_path = dir.join("perf.tar");
    let file = fs::File::create(&tar_path).expect("create tar");
    let mut builder = tar::Builder::new(file);
    for index in 0..files {
        let name = format!("批量/第{:03}批/文件{:03}.bin", index / 50, index);
        let data = payload(index, file_bytes);
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        header.set_cksum();
        builder
            .append_data(&mut header, &name, data.as_slice())
            .expect("append entry");
    }
    builder.finish().expect("finish tar");
    let file = builder.into_inner().expect("unwrap tar");
    file.sync_all().expect("sync tar");

    let status = std::process::Command::new(&xz)
        .current_dir(dir)
        .args(["--check=crc32", "-0", "-k", "-f", "perf.tar"])
        .status()
        .expect("run xz");
    assert!(status.success(), "xz 压缩失败：{status:?}");
    let path = dir.join("perf.tar.xz");
    assert!(path.exists(), "xz 没有产出 {}", path.display());
    path
}

fn which(tool: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(tool))
        .find(|candidate| candidate.is_file())
}

/// 用 `zip` crate 直接写一个 N 条目的 ZIP（**只做样本**，不走产品创建路径）。
///
/// 名称带中文与 100 个一级目录：既覆盖隐式目录补齐，也覆盖多字节名称的长度计算。
fn make_zip(dir: &Path, name: &str, files: usize) -> PathBuf {
    let path = dir.join(name);
    let file = fs::File::create(&path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    // Stored：样本生成要快，这里测的是「打开」而不是「解压」。
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for index in 0..files {
        let entry = format!("批次{:02}/文件{:05}.txt", index / 100, index);
        writer.start_file(entry, options).expect("start entry");
        writer.write_all(b"x").expect("write entry");
    }
    writer.finish().expect("finish zip");
    path
}

fn seconds(duration: Duration) -> f64 {
    duration.as_secs_f64()
}

#[test]
#[ignore = "阈值型性能用例：由 CI 的 perf job 以 release 显式执行"]
fn tar_xz_open_peak_rss_and_duration() {
    if !linux_only("tar_xz_open_peak_rss_and_duration") {
        return;
    }
    let temp = TempDir::new().expect("tempdir");
    let archive_path = make_tar_xz(temp.path(), TAR_XZ_FILES, TAR_XZ_FILE_BYTES);
    let archive_bytes = fs::metadata(&archive_path).expect("metadata").len();

    let reset = reset_peak_rss();
    let baseline = peak_rss_kib().unwrap_or(0);
    let started = Instant::now();
    let archive = Archive::open(&archive_path).expect("open tar.xz");
    let elapsed = started.elapsed();
    let peak = peak_rss_kib().unwrap_or(baseline);

    let entries = archive.entries().len();
    let uncompressed = archive.info().summary.total_uncompressed;
    let delta_kib = if reset {
        peak
    } else {
        peak.saturating_sub(baseline)
    };
    println!(
        "tar.xz 打开：{} 字节（{} 条目，解压后 {} MiB），耗时 {:.2}s，峰值 RSS {:.1} MiB（基线 {:.1} MiB，重置 {}）",
        archive_bytes,
        entries,
        uncompressed / 1024 / 1024,
        seconds(elapsed),
        rss_mib(delta_kib),
        rss_mib(baseline),
        if reset { "成功" } else { "不可用" }
    );

    // 文件名里的目录：`批量` 一层 + 每 50 个文件一个批次目录（tar 不写目录条目，
    // 由打开阶段的隐式目录补齐生成）。
    let expected_entries = TAR_XZ_FILES + 1 + TAR_XZ_FILES.div_ceil(50);
    assert_eq!(
        entries,
        expected_entries,
        "tar.xz 条目数应为 {} 个文件 + {} 个隐式目录",
        TAR_XZ_FILES,
        expected_entries - TAR_XZ_FILES
    );
    assert!(
        seconds(elapsed) <= TAR_XZ_MAX_SECONDS,
        "tar.xz 打开耗时 {:.2}s 超过阈值 {:.1}s（实测值见上一行，PC-R2）",
        seconds(elapsed),
        TAR_XZ_MAX_SECONDS
    );
    assert!(
        rss_mib(delta_kib) <= TAR_XZ_MAX_PEAK_MIB as f64,
        "tar.xz 打开峰值 RSS {:.1} MiB 超过阈值 {} MiB（实测值见上一行，PC-R2）",
        rss_mib(delta_kib),
        TAR_XZ_MAX_PEAK_MIB
    );
}

#[test]
#[ignore = "阈值型性能用例：由 CI 的 perf job 以 release 显式执行"]
fn open_1500_entries_duration() {
    check_open_duration("1500 条目", 1500, OPEN_1500_MAX_SECONDS);
}

#[test]
#[ignore = "阈值型性能用例：由 CI 的 perf job 以 release 显式执行"]
fn open_10000_entries_duration() {
    check_open_duration("10000 条目", 10000, OPEN_10000_MAX_SECONDS);
}

fn check_open_duration(label: &str, files: usize, limit_seconds: f64) {
    if !linux_only(label) {
        return;
    }
    let temp = TempDir::new().expect("tempdir");
    let archive_path = make_zip(temp.path(), "entries.zip", files);
    let archive_bytes = fs::metadata(&archive_path).expect("metadata").len();

    let started = Instant::now();
    let archive = Archive::open(&archive_path).expect("open zip");
    let elapsed = started.elapsed();
    let entries = archive.entries().len();

    println!(
        "{label} 打开：{} 字节，条目 {}（含隐式目录），耗时 {:.3}s，阈值 {:.1}s",
        archive_bytes,
        entries,
        seconds(elapsed),
        limit_seconds
    );

    assert!(
        entries >= files,
        "条目数 {entries} 少于写入的 {files} 个文件"
    );
    assert!(
        seconds(elapsed) <= limit_seconds,
        "{label} 打开耗时 {:.3}s 超过阈值 {:.1}s（实测值见上一行，PC-R3）",
        seconds(elapsed),
        limit_seconds
    );
}
