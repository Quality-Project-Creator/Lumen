//! 展示用格式化（规格 9.4）。
//!
//! 体积统一十进制（1 KB = 1000 B），一位小数、数字与单位之间空格；
//! 与资源管理器的 1024 进制不同，这是产品有意选择，避免「为什么显示不一样」的来回解释。

/// `523200000` → `"523.2 MB"`；小于 1 KB 显示整数字节。
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `1234` → `"1,234"`。
pub fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `0.621` → `"62%"`（整数百分比，不显示小数）。
pub fn format_percent(fraction: f32) -> String {
    let clamped = fraction.clamp(0.0, 1.0);
    format!("{:.0}%", clamped * 100.0)
}

/// 中间省略：保留首尾，路径类文案用（规格 9.4「中间省略」）。
pub fn ellipsize_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 3 {
        return text.to_string();
    }
    let keep = max_chars - 1;
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// Unix 时间戳 → `2026-10-12 17:04`（规格 9.4）。
///
/// v0.1 不做本地时区换算（标准库没有时区信息）：ZIP 的 DOS 时间本身就是
/// 「录制时的墙上时间」，按同样口径展示即与原文件一致；TAR/7Z 显示的是 UTC，
/// 时区换算排在 v0.2（见 `docs/architecture.md` 已知限制）。
pub fn format_datetime(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let secs_of_day = seconds.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    if year <= 0 {
        return "—".to_string();
    }
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// 只显示日期，用于空间紧张的位置。
pub fn format_date(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    if year <= 0 {
        return "—".to_string();
    }
    format!("{year:04}-{month:02}-{day:02}")
}

/// 「剩余约 5 秒」「即将完成」「剩余约 1 小时 20 分钟」（规格 9.3）。
pub fn format_eta(seconds: Option<u64>) -> String {
    match seconds {
        None => "正在计算…".to_string(),
        Some(secs) if secs < 10 => "即将完成".to_string(),
        Some(secs) if secs < 60 => format!("剩余约 {secs} 秒"),
        Some(secs) if secs < 3_600 => {
            format!("剩余约 {} 分钟", secs.div_ceil(60).max(1))
        }
        Some(secs) => {
            let hours = secs / 3_600;
            let minutes = (secs % 3_600) / 60;
            if minutes == 0 {
                format!("剩余约 {hours} 小时")
            } else {
                format!("剩余约 {hours} 小时 {minutes} 分钟")
            }
        }
    }
}

/// 速度文案：`42.1 MB/s`；样本不足时返回 `None`，由 UI 显示「正在计算…」。
pub fn format_speed(bytes_per_second: Option<f64>) -> Option<String> {
    let speed = bytes_per_second.filter(|speed| *speed > 0.0)?;
    Some(format!("{}/s", format_bytes(speed as u64)))
}

/// 进度数据行：`324.5 MB / 523.2 MB`；总量未知时只显示已处理量。
pub fn format_bytes_pair(processed: u64, total: Option<u64>) -> String {
    match total.filter(|total| *total > 0) {
        Some(total) => format!("{} / {}", format_bytes(processed), format_bytes(total)),
        None => format_bytes(processed),
    }
}

/// 由「年月日时分秒」得到 Unix 时间戳（按 UTC 解释）。
///
/// ZIP 的 DOS 时间没有时区，读取时按同一口径换算，展示出来即原始墙上时间。
pub fn timestamp_from_parts(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> i64 {
    days_from_civil(year, month, day) * 86_400
        + (hour as i64) * 3_600
        + (minute as i64) * 60
        + second as i64
}

/// Unix 时间戳 → `(年, 月, 日, 时, 分, 秒)`（UTC）。
///
/// 写入 ZIP 条目时间时需要把文件系统时间换算回 DOS 的「年月日时分秒」，
/// 与 [`timestamp_from_parts`] 互为逆运算。
pub fn utc_parts(seconds: i64) -> (i64, u32, u32, u32, u32, u32) {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let secs_of_day = seconds.rem_euclid(86_400);
    (
        year,
        month,
        day,
        (secs_of_day / 3_600) as u32,
        ((secs_of_day % 3_600) / 60) as u32,
        (secs_of_day % 60) as u32,
    )
}

/// Howard Hinnant 的 civil_from_days 算法（UTC，无闰秒）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

/// `civil_from_days` 的逆运算。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_use_decimal_units_with_one_decimal() {
        assert_eq!(format_bytes(523_200_000), "523.2 MB");
        assert_eq!(format_bytes(1000), "1.0 KB");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_200_000_000), "1.2 GB");
    }

    #[test]
    fn count_uses_thousand_separators() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1234), "1,234");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn percent_is_integer_and_clamped() {
        assert_eq!(format_percent(0.0), "0%");
        assert_eq!(format_percent(0.621), "62%");
        assert_eq!(format_percent(1.4), "100%");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        assert_eq!(ellipsize_middle("abc", 10), "abc");
        let shortened = ellipsize_middle("D:/下载/照片集/2026/城市", 12);
        assert!(shortened.contains('…'));
        assert_eq!(shortened.chars().count(), 12);
        assert!(shortened.starts_with("D:/"));
        assert!(shortened.ends_with("城市"));
    }

    #[test]
    fn datetime_uses_iso_like_layout() {
        // 2026-10-12 17:04:00 UTC
        assert_eq!(format_datetime(1_791_824_640), "2026-10-12 17:04");
        assert_eq!(format_datetime(0), "1970-01-01 00:00");
        assert_eq!(format_date(1_791_824_640), "2026-10-12");
    }

    #[test]
    fn eta_text_follows_spec() {
        assert_eq!(format_eta(None), "正在计算…");
        assert_eq!(format_eta(Some(3)), "即将完成");
        assert_eq!(format_eta(Some(42)), "剩余约 42 秒");
        assert_eq!(format_eta(Some(120)), "剩余约 2 分钟");
        assert_eq!(format_eta(Some(4_800)), "剩余约 1 小时 20 分钟");
        assert_eq!(format_eta(Some(7_200)), "剩余约 2 小时");
    }

    #[test]
    fn speed_needs_a_positive_sample() {
        assert_eq!(format_speed(None), None);
        assert_eq!(format_speed(Some(0.0)), None);
        assert_eq!(
            format_speed(Some(42_100_000.0)),
            Some("42.1 MB/s".to_string())
        );
    }

    #[test]
    fn progress_pair_hides_unknown_total() {
        assert_eq!(format_bytes_pair(1_500, Some(3_000)), "1.5 KB / 3.0 KB");
        assert_eq!(format_bytes_pair(1_500, None), "1.5 KB");
        assert_eq!(format_bytes_pair(0, Some(0)), "0 B");
    }
}
