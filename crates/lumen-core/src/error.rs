//! 统一错误模型。
//!
//! 设计目标（对应产品规格 10.1）：
//! 1. **稳定错误码**：`OPEN-02`、`EX-03` 这类码同时用于日志、测试断言与问题反馈分类；
//! 2. **三要素文案**：发生了什么、为什么、下一步做什么，由 UI 层按 `ErrorCode::title`
//!    与 `LumenError::detail` 组装；
//! 3. **可脱敏**：`diagnostic()` 输出不含密码与完整用户路径，供「查看详情」复制。
//!
//! 错误码是契约，新增可以，改名/改语义必须走 ADR。

use std::fmt;

/// 错误严重级别，决定日志级别与 UI 呈现（Toast / 内联 / 汇总）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// 正常分支，例如「需要密码」「同名冲突」。
    Info,
    /// 已拦截但不致命，例如路径穿越、源包被移动。
    Warning,
    /// 任务失败但应用可继续。
    Error,
}

/// 产品规格 10.1 的错误码表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    // 打开
    OpenNotFound,
    OpenCorrupted,
    OpenUnsupportedFormat,
    OpenPasswordRequired,
    OpenVolumeMissing,
    /// 打开阶段的资源上限被触发（层数/条目数/解压体积），见 LS-02、LS-03。
    OpenTooComplex,
    // 解压
    ExtractDiskFull,
    ExtractPermissionDenied,
    ExtractPathUnsafe,
    ExtractEntryCorrupted,
    ExtractConflict,
    ExtractSourceMissing,
    ExtractPathTooLong,
    /// 解压输出超过总量/单条/比例上限，见 LS-04。
    ExtractSizeLimit,
    // 创建
    CreateInvalidName,
    CreateTargetExists,
    CreateNotEnoughSpace,
    /// 加密参数无效（空密码、确认不一致、长度不足、格式不支持该加密），见 v0.2.0 范围 3.7。
    CreateInvalidPassword,
    /// 创建后自检失败：临时文件未通过校验，不产生成品。
    CreateVerifyFailed,
    /// 待压缩内容过于复杂（条目数/层级超上限）。
    CreateTooComplex,
    // 校验
    /// 校验发现损坏条目。
    VerifyCorrupted,
    // 任务 / 应用
    TaskCancelled,
    AppInternal,
}

impl ErrorCode {
    /// 稳定的机器可读编码，写日志、写测试都依赖它，不要改动。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenNotFound => "OPEN-01",
            Self::OpenCorrupted => "OPEN-02",
            Self::OpenUnsupportedFormat => "OPEN-03",
            Self::OpenPasswordRequired => "OPEN-04",
            Self::OpenVolumeMissing => "OPEN-05",
            Self::OpenTooComplex => "OPEN-06",
            Self::ExtractDiskFull => "EX-01",
            Self::ExtractPermissionDenied => "EX-02",
            Self::ExtractPathUnsafe => "EX-03",
            Self::ExtractEntryCorrupted => "EX-04",
            Self::ExtractConflict => "EX-05",
            Self::ExtractSourceMissing => "EX-06",
            Self::ExtractPathTooLong => "EX-07",
            Self::ExtractSizeLimit => "EX-08",
            Self::CreateInvalidName => "CP-01",
            Self::CreateTargetExists => "CP-02",
            Self::CreateNotEnoughSpace => "CP-03",
            Self::CreateInvalidPassword => "CP-04",
            Self::CreateVerifyFailed => "CP-05",
            Self::CreateTooComplex => "CP-06",
            Self::VerifyCorrupted => "VF-01",
            Self::TaskCancelled => "TASK-01",
            Self::AppInternal => "APP-01",
        }
    }

    /// 用户可见标题（中文 v0.1）。
    pub const fn title(self) -> &'static str {
        match self {
            Self::OpenNotFound => "找不到这个压缩包",
            Self::OpenCorrupted => "无法打开这个压缩包",
            Self::OpenUnsupportedFormat => "暂不支持这种格式",
            Self::OpenPasswordRequired => "此压缩包已加密",
            Self::OpenVolumeMissing => "找不到分卷",
            Self::OpenTooComplex => "压缩包内容过于复杂",
            Self::ExtractDiskFull => "磁盘空间不足",
            Self::ExtractPermissionDenied => "无法写入目标位置",
            Self::ExtractPathUnsafe => "已阻止不安全路径",
            Self::ExtractEntryCorrupted => "部分内容已损坏",
            Self::ExtractConflict => "已存在同名项目",
            Self::ExtractSourceMissing => "原压缩包已被移动或删除",
            Self::ExtractPathTooLong => "文件路径过长，无法创建",
            Self::ExtractSizeLimit => "内容超出安全上限",
            Self::CreateInvalidName => "名称包含不允许的字符",
            Self::CreateTargetExists => "已存在同名压缩包",
            Self::CreateNotEnoughSpace => "磁盘空间不足",
            Self::CreateInvalidPassword => "密码不符合要求",
            Self::CreateVerifyFailed => "压缩包未通过自检",
            Self::CreateTooComplex => "待压缩内容过于复杂",
            Self::VerifyCorrupted => "压缩包有损坏内容",
            Self::TaskCancelled => "已取消",
            Self::AppInternal => "出了点问题",
        }
    }

    /// 规格 10.1「恢复动作」：告诉用户下一步能做什么，避免只有错误没有出路。
    pub const fn recovery_zh(self) -> &'static str {
        match self {
            Self::OpenNotFound => "重新选择压缩包，或确认文件是否被移动。",
            Self::OpenCorrupted => "重试，或换一个压缩包。",
            Self::OpenUnsupportedFormat => "先用系统自带的解压工具打开。",
            Self::OpenPasswordRequired => "输入密码后再试。",
            Self::OpenVolumeMissing => "把全部分卷放到同一文件夹并保留原文件名。",
            Self::OpenTooComplex => "用系统自带工具打开，或向压缩包提供者确认内容。",
            Self::ExtractDiskFull => "换一个位置，或释放磁盘空间。",
            Self::ExtractPermissionDenied => "换一个位置，或修改该文件夹的权限。",
            Self::ExtractPathUnsafe => "跳过该项目，其余内容会正常解压。",
            Self::ExtractEntryCorrupted => "跳过该项目，其余内容会正常解压。",
            Self::ExtractConflict => "选择替换、保留两者或跳过。",
            Self::ExtractSourceMissing => "重新定位压缩包后再试。",
            Self::ExtractPathTooLong => "缩短文件夹或文件名，或更换目标位置。",
            Self::ExtractSizeLimit => "用系统自带工具解压，或只解压其中一部分。",
            Self::CreateInvalidName => "修改名称后重新创建。",
            Self::CreateTargetExists => "选择替换或保留两者。",
            Self::CreateNotEnoughSpace => "换一个位置，或释放磁盘空间。",
            Self::CreateInvalidPassword => "修改密码，或改用支持该加密方式的格式。",
            Self::CreateVerifyFailed => "重试；若仍然失败，换一种格式或复制诊断信息反馈。",
            Self::CreateTooComplex => "分批压缩，或减少目录层级后重试。",
            Self::VerifyCorrupted => "重新获取压缩包，或只解压未损坏的部分。",
            Self::TaskCancelled => "需要时重新开始任务。",
            Self::AppInternal => "重试；若仍然失败，请复制诊断信息反馈。",
        }
    }

    pub const fn severity(self) -> Severity {
        match self {
            Self::OpenPasswordRequired | Self::ExtractConflict | Self::CreateTargetExists => {
                Severity::Info
            }
            Self::ExtractPathUnsafe | Self::ExtractSourceMissing | Self::OpenTooComplex => {
                Severity::Warning
            }
            _ => Severity::Error,
        }
    }

    /// 是否值得给用户「重试」入口。
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::OpenCorrupted
                | Self::ExtractDiskFull
                | Self::ExtractEntryCorrupted
                | Self::ExtractSourceMissing
                | Self::CreateVerifyFailed
                | Self::VerifyCorrupted
                | Self::AppInternal
        )
    }
}

/// Lumen 的统一错误类型。
///
/// 刻意不暴露 `source()` 给 UI：底层库错误文本可能包含完整路径，
/// 需要展示时必须经 [`LumenError::diagnostic`] 脱敏。
#[derive(Debug)]
pub struct LumenError {
    code: ErrorCode,
    detail: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl LumenError {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            source: None,
        }
    }

    /// 附加底层错误。只保留用于诊断，不直接展示给用户。
    pub fn with_source(mut self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    pub fn is_retryable(&self) -> bool {
        self.code.is_retryable()
    }

    /// 面向用户的说明，不含底层堆栈。
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// 供「查看详情」复制的诊断文本：错误码 + 说明 + 脱敏后的底层错误。
    ///
    /// `detail` 与 `source` 都会脱敏（LS-08）：两者都可能包含完整用户路径。
    pub fn diagnostic(&self) -> String {
        let mut out = format!("{} {}", self.code.as_str(), self.code.title());
        if !self.detail.is_empty() {
            out.push('：');
            out.push_str(&redact_paths(&self.detail));
        }
        if let Some(source) = &self.source {
            out.push_str("\n底层错误：");
            out.push_str(&redact_paths(&source.to_string()));
        }
        out
    }

    /// 常见 IO 错误到错误码的映射，避免每个调用点重复 match。
    pub fn from_io(err: &std::io::Error, context: impl Into<String>) -> Self {
        let code = match err.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::ExtractSourceMissing,
            std::io::ErrorKind::PermissionDenied => ErrorCode::ExtractPermissionDenied,
            std::io::ErrorKind::StorageFull => ErrorCode::ExtractDiskFull,
            _ => ErrorCode::AppInternal,
        };
        Self::new(code, context)
    }
}

impl fmt::Display for LumenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code.as_str(), self.code.title())?;
        if !self.detail.is_empty() {
            write!(f, "：{}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for LumenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|s| &**s as &(dyn std::error::Error + 'static))
    }
}

/// 把绝对用户路径压缩成 `~/…`，满足规格 10.1「路径可脱敏」。
///
/// 这是纯字符串处理，刻意不查家目录，避免领域层依赖平台信息；
/// 调用方可传入自己的家目录前缀。
pub fn redact_paths_with(text: &str, home: Option<&str>) -> String {
    match home {
        Some(home) if !home.is_empty() => text.replace(home, "~"),
        _ => text.to_string(),
    }
}

fn redact_paths(text: &str) -> String {
    // 兜底：把形如 /home/<user>/...、/Users/<user>/...、C:\Users\<user>\... 的片段
    // 压成 ~/...；`/root/...` 直接压成 `~/...`。
    //
    // 这里按「前缀出现在任意位置」替换（而不是按空格切词），因为错误文案常把路径包在
    // 中文引号里，且家目录下可能有带空格的文件夹（LS-08）。
    let mut out = text.to_string();
    for prefix in ["/home/", "/Users/", "C:\\Users\\"] {
        out = redact_home_prefix(&out, prefix);
    }
    if out.contains("/root/") {
        out = out.replace("/root/", "~/");
    }
    out
}

/// 把 `prefix + <用户名>` 替换成 `~`，保留其后的路径分隔符与剩余内容。
fn redact_home_prefix(text: &str, prefix: &str) -> String {
    let mut out = text.to_string();
    let mut search_from = 0usize;
    while let Some(found) = out[search_from..].find(prefix) {
        let start = search_from + found;
        let after = start + prefix.len();
        // 用户名段在下一个分隔符（或引号/空白/结束）处终止。
        let user_end = out[after..]
            .find(['/', '\\', '"', '“', '”', ' ', '\n', '\t'])
            .map(|offset| after + offset)
            .unwrap_or(out.len());
        if user_end == after {
            // 形如 `/home//x` 或只是前缀本身：不处理，跳过以免死循环。
            search_from = after;
            continue;
        }
        out.replace_range(start..user_end, "~");
        search_from = start + '~'.len_utf8();
    }
    out
}

/// crate 内统一使用的 `Result`。
pub type Result<T> = std::result::Result<T, LumenError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(ErrorCode::OpenPasswordRequired.as_str(), "OPEN-04");
        assert_eq!(ErrorCode::ExtractPathUnsafe.as_str(), "EX-03");
        assert_eq!(ErrorCode::TaskCancelled.as_str(), "TASK-01");
    }

    #[test]
    fn severity_matches_catalogue() {
        assert_eq!(ErrorCode::OpenPasswordRequired.severity(), Severity::Info);
        assert_eq!(ErrorCode::ExtractPathUnsafe.severity(), Severity::Warning);
        assert_eq!(ErrorCode::ExtractDiskFull.severity(), Severity::Error);
    }

    #[test]
    fn diag_redacts_posix_home() {
        let err = LumenError::new(ErrorCode::ExtractPermissionDenied, "写入失败").with_source(
            std::io::Error::other("cannot write /home/alice/Downloads/照片集/a.txt"),
        );
        let diag = err.diagnostic();
        assert!(diag.starts_with("EX-02 无法写入目标位置"), "{diag}");
        assert!(diag.contains("~/Downloads"), "{diag}");
        assert!(!diag.contains("alice"), "{diag}");
    }

    #[test]
    fn io_error_maps_storage_full() {
        let io = std::io::Error::new(std::io::ErrorKind::StorageFull, "no space");
        assert_eq!(
            LumenError::from_io(&io, "解压失败").code(),
            ErrorCode::ExtractDiskFull
        );
    }

    #[test]
    fn diag_redacts_detail_even_inside_quotes_and_spaces() {
        // LS-08：detail 里的完整路径同样要脱敏（含中文引号与带空格的目录）。
        let err = LumenError::new(
            ErrorCode::ExtractPermissionDenied,
            "无法写入目标文件夹“/home/alice/私人 照片/集”",
        );
        let diag = err.diagnostic();
        assert!(diag.contains("~/私人 照片/集"), "{diag}");
        assert!(!diag.contains("alice"), "{diag}");
    }

    #[test]
    fn diag_redacts_root_and_macos_homes() {
        let err = LumenError::new(ErrorCode::AppInternal, "无法写入 /root/secret/a.txt");
        assert!(
            err.diagnostic().contains("~/secret/a.txt"),
            "{}",
            err.diagnostic()
        );

        let err = LumenError::new(
            ErrorCode::AppInternal,
            "无法写入 /Users/bob/Library/LaunchAgents/x.plist",
        );
        let diag = err.diagnostic();
        assert!(diag.contains("~/Library/LaunchAgents/x.plist"), "{diag}");
        assert!(!diag.contains("bob"), "{diag}");
    }

    #[test]
    fn new_error_codes_are_stable() {
        assert_eq!(ErrorCode::OpenTooComplex.as_str(), "OPEN-06");
        assert_eq!(ErrorCode::ExtractSizeLimit.as_str(), "EX-08");
        assert_eq!(ErrorCode::OpenTooComplex.severity(), Severity::Warning);
        assert_eq!(ErrorCode::ExtractSizeLimit.severity(), Severity::Error);
    }

    #[test]
    fn creation_and_verify_codes_are_stable() {
        // v0.2.0（可信创建）：CP-04/05/06 与 VF-01 是契约，改名/改语义必须走 ADR。
        assert_eq!(ErrorCode::CreateInvalidPassword.as_str(), "CP-04");
        assert_eq!(ErrorCode::CreateVerifyFailed.as_str(), "CP-05");
        assert_eq!(ErrorCode::CreateTooComplex.as_str(), "CP-06");
        assert_eq!(ErrorCode::VerifyCorrupted.as_str(), "VF-01");
    }

    #[test]
    fn creation_and_verify_codes_have_copy_and_severity() {
        for code in [
            ErrorCode::CreateInvalidPassword,
            ErrorCode::CreateVerifyFailed,
            ErrorCode::CreateTooComplex,
            ErrorCode::VerifyCorrupted,
        ] {
            assert!(!code.title().is_empty(), "{:?} 缺标题", code);
            assert!(!code.recovery_zh().is_empty(), "{:?} 缺恢复动作", code);
            assert_eq!(code.severity(), Severity::Error, "{:?} 级别", code);
        }
    }

    #[test]
    fn invalid_password_is_not_retryable_but_verify_failure_is() {
        assert!(!ErrorCode::CreateInvalidPassword.is_retryable());
        assert!(ErrorCode::CreateVerifyFailed.is_retryable());
        assert!(ErrorCode::VerifyCorrupted.is_retryable());
        // 密码错误仍是 OPEN-04，取消仍是 TASK-01（v0.2.0 范围 3.7）。
        assert_eq!(ErrorCode::OpenPasswordRequired.as_str(), "OPEN-04");
        assert_eq!(ErrorCode::TaskCancelled.as_str(), "TASK-01");
    }
}
