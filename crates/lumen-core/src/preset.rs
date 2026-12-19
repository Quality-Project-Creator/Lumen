//! 用途预设、压缩强度与覆盖策略。
//!
//! 预设是「产品概念」，不是 UI 概念：格式/强度/勾选项的映射只在这里定义一次，
//! 创建面板、设置页、后续的 CLI 都读取同一份定义（规格 6.6.3）。

use serde::{Deserialize, Serialize};

use crate::format::ArchiveFormat;

/// 压缩强度三档（对应滑杆「更快 / 均衡 / 更小」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompressionLevel {
    Fast,
    Balanced,
    Smallest,
}

impl CompressionLevel {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Fast => "更快",
            Self::Balanced => "均衡",
            Self::Smallest => "更小",
        }
    }

    /// 映射到 deflate 级别（1–9）。
    pub const fn deflate_level(self) -> i64 {
        match self {
            Self::Fast => 1,
            Self::Balanced => 6,
            Self::Smallest => 9,
        }
    }
}

/// 同名冲突策略（解压与创建共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OverwritePolicy {
    /// 默认：询问用户，绝不自作主张。
    #[default]
    Ask,
    Replace,
    KeepBoth,
    Skip,
}

impl OverwritePolicy {
    /// 是否需要在 UI 上追问。
    pub const fn needs_prompt(self) -> bool {
        matches!(self, Self::Ask)
    }
}

/// v0.1 的三个用途预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PurposePreset {
    /// 通用分享：兼顾兼容与效率。
    #[default]
    Share,
    /// Windows 用户：额外检查非法字符、UTF-8 文件名。
    Windows,
    /// 尽可能小。
    Smallest,
}

impl PurposePreset {
    pub const ALL: [PurposePreset; 3] = [Self::Share, Self::Windows, Self::Smallest];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Share => "通用分享",
            Self::Windows => "Windows 用户",
            Self::Smallest => "尽可能小",
        }
    }

    /// 预设卡第二行说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Share => "兼顾兼容与效率",
            Self::Windows => "优化跨平台使用",
            Self::Smallest => "优先最小体积",
        }
    }

    pub const fn format(self) -> ArchiveFormat {
        // v0.1 只有 ZIP 可写；v0.3 起 Smallest 在 7Z 可用时切换为 7Z。
        ArchiveFormat::Zip
    }

    pub const fn level(self) -> CompressionLevel {
        match self {
            Self::Share | Self::Windows => CompressionLevel::Balanced,
            Self::Smallest => CompressionLevel::Smallest,
        }
    }

    /// 清理 `__MACOSX/`、`.DS_Store` 等系统辅助文件。
    ///
    /// 默认关闭（报告 §5.4）：竞品的 macOS 专属清理不该在 Windows / Linux 上默认勾选，
    /// 需要时由用户在「高级选项」里显式打开。
    pub const fn clean_macos_metadata(self) -> bool {
        false
    }

    /// 强制 UTF-8 文件名标记（Windows 用户预设需要）。
    pub const fn utf8_names(self) -> bool {
        matches!(self, Self::Windows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_map_to_deflate_levels() {
        assert_eq!(PurposePreset::Share.level().deflate_level(), 6);
        assert_eq!(PurposePreset::Smallest.level().deflate_level(), 9);
    }

    #[test]
    fn cleanup_defaults_to_off_on_every_preset() {
        assert!(!PurposePreset::Share.clean_macos_metadata());
        assert!(!PurposePreset::Windows.clean_macos_metadata());
        assert!(!PurposePreset::Smallest.clean_macos_metadata());
    }

    #[test]
    fn overwrite_default_is_ask() {
        assert_eq!(OverwritePolicy::default(), OverwritePolicy::Ask);
        assert!(OverwritePolicy::Ask.needs_prompt());
    }
}
