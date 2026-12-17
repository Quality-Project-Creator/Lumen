//! 用户设置（规格 6.11 的 v0.1 子集）。
//!
//! - 只做数据模型与 JSON 编解码；文件位置、写盘时机由 `lumen-platform` + 应用层决定。
//! - `#[serde(default)]` 保证旧版本配置文件可被新版本读取（缺字段取默认值）。
//! - 未知字段忽略，避免降级运行时因新字段直接失败。

use serde::{Deserialize, Serialize};

use crate::format::ArchiveFormat;
use crate::preset::{CompressionLevel, OverwritePolicy, PurposePreset};

/// 视图模式（v0.1 只有图标/列表，分栏 v0.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    Icons,
    List,
}

/// 列表排序键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Size,
    Modified,
}

/// 解压目标默认值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractDestination {
    Ask,
    SameAsArchive,
    Downloads,
    LastUsed,
}

/// 图标尺寸（规格 6.11.4：卡宽 88 / 112 / 136）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IconSize {
    Small,
    Medium,
    Large,
}

impl IconSize {
    pub const fn card_width(self) -> f32 {
        match self {
            Self::Small => 88.0,
            Self::Medium => 112.0,
            Self::Large => 136.0,
        }
    }
}

/// 列表行高。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowHeight {
    Compact,
    Standard,
    Comfortable,
}

impl RowHeight {
    pub const fn pixels(self) -> f32 {
        match self {
            Self::Compact => 26.0,
            Self::Standard => 32.0,
            Self::Comfortable => 38.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    /// 关闭最后一个窗口时退出；macOS 默认为 false，其余平台 true。
    pub quit_when_last_window_closed: bool,
    pub confirm_quit_with_tasks: bool,
    pub task_center_always_on_top: bool,
    pub notify_on_finish: bool,
    pub max_parallel_tasks: usize,
    pub thumbnail_enabled: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            quit_when_last_window_closed: !cfg!(target_os = "macos"),
            confirm_quit_with_tasks: true,
            task_center_always_on_top: true,
            notify_on_finish: true,
            max_parallel_tasks: crate::task::TaskQueue::DEFAULT_MAX_PARALLEL,
            thumbnail_enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressSettings {
    pub default_format: ArchiveFormat,
    pub default_level: CompressionLevel,
    pub default_preset: PurposePreset,
    pub overwrite: OverwritePolicy,
    pub clean_macos_metadata: bool,
    /// 排除规则：v0.1 只支持固定后缀匹配，v0.3 扩展通配符。
    pub exclude_patterns: Vec<String>,
}

impl Default for CompressSettings {
    fn default() -> Self {
        Self {
            default_format: ArchiveFormat::Zip,
            default_level: CompressionLevel::Balanced,
            default_preset: PurposePreset::Share,
            overwrite: OverwritePolicy::Ask,
            clean_macos_metadata: true,
            exclude_patterns: vec![
                ".DS_Store".to_string(),
                "Thumbs.db".to_string(),
                "__MACOSX/".to_string(),
                ".git/".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtractSettings {
    pub destination: ExtractDestination,
    pub create_subfolder: bool,
    pub overwrite: OverwritePolicy,
    pub open_when_done: bool,
    pub preserve_timestamps: bool,
}

impl Default for ExtractSettings {
    fn default() -> Self {
        Self {
            destination: ExtractDestination::LastUsed,
            create_subfolder: true,
            overwrite: OverwritePolicy::Ask,
            open_when_done: false,
            preserve_timestamps: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub view_mode: ViewMode,
    pub icon_size: IconSize,
    pub row_height: RowHeight,
    pub show_inspector: bool,
    pub reduce_motion: bool,
    pub sort_key: SortKey,
    pub sort_ascending: bool,
    pub folders_first: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            view_mode: ViewMode::Icons,
            icon_size: IconSize::Medium,
            row_height: RowHeight::Standard,
            show_inspector: true,
            reduce_motion: false,
            sort_key: SortKey::Name,
            sort_ascending: true,
            folders_first: true,
        }
    }
}

/// 全部设置的根。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub general: GeneralSettings,
    pub compress: CompressSettings,
    pub extract: ExtractSettings,
    pub appearance: AppearanceSettings,
}

impl Settings {
    /// 序列化为带缩进的 JSON，便于用户排障时直接查看。
    pub fn to_json(&self) -> crate::Result<String> {
        serde_json::to_string_pretty(self).map_err(|err| {
            crate::LumenError::new(crate::ErrorCode::AppInternal, "设置序列化失败").with_source(err)
        })
    }

    /// 从 JSON 读取；字段缺失取默认值。
    pub fn from_json(text: &str) -> crate::Result<Self> {
        serde_json::from_str(text).map_err(|err| {
            crate::LumenError::new(crate::ErrorCode::AppInternal, "设置解析失败").with_source(err)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let settings = Settings::default();
        assert_eq!(settings.compress.default_format, ArchiveFormat::Zip);
        assert_eq!(settings.compress.default_preset, PurposePreset::Share);
        assert_eq!(settings.extract.overwrite, OverwritePolicy::Ask);
        assert_eq!(settings.general.max_parallel_tasks, 3);
        assert!(settings.appearance.show_inspector);
    }

    #[test]
    fn json_round_trip_is_stable() {
        let settings = Settings::default();
        let json = settings.to_json().expect("serialize");
        let parsed = Settings::from_json(&json).expect("parse");
        assert_eq!(settings, parsed);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let parsed =
            Settings::from_json(r#"{"general":{"notify_on_finish":false}}"#).expect("parse");
        assert!(!parsed.general.notify_on_finish);
        assert_eq!(parsed.compress.default_format, ArchiveFormat::Zip);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let parsed =
            Settings::from_json(r#"{"future_field":42,"general":{"future":1}}"#).expect("parse");
        assert_eq!(parsed.general.max_parallel_tasks, 3);
    }

    #[test]
    fn macos_keeps_app_alive_by_default() {
        let expected = !cfg!(target_os = "macos");
        assert_eq!(
            GeneralSettings::default().quit_when_last_window_closed,
            expected
        );
    }
}
