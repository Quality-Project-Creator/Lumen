//! 用户设置（规格 6.11 的 v0.2.0 子集）。
//!
//! - 只做数据模型与 JSON 编解码；文件位置、写盘时机由 `lumen-platform` + 应用层决定。
//! - `#[serde(default)]` 保证旧版本配置文件可被新版本读取（缺字段取默认值）。
//! - 未知字段忽略，避免降级运行时因新字段直接失败。
//!
//! 安全约束（v0.2.0 范围 3.6 第 5 条）：**设置里永远不存密码**；
//! 这里也不接受任何「密钥/salt」字段，密码只存在于创建/校验任务的局部变量中。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::format::ArchiveFormat;
use crate::preset::{CompressionLevel, OverwritePolicy, PurposePreset};

/// 当前设置文件的结构版本。
///
/// 读取时若文件版本更高（用户降级运行），只读加载、不覆盖写回，避免丢字段。
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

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
    /// 创建后自检（v0.2.0 新增）：默认开启，大包可在面板里关闭。
    pub verify_after_create: bool,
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
            clean_macos_metadata: false,
            verify_after_create: true,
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 结构版本：本版 = [`CURRENT_SCHEMA_VERSION`]。高于当前版本时只读加载。
    pub schema_version: u32,
    pub general: GeneralSettings,
    pub compress: CompressSettings,
    pub extract: ExtractSettings,
    pub appearance: AppearanceSettings,
    /// 上次创建压缩包的位置（重启后恢复）。
    pub last_create_dir: Option<PathBuf>,
    /// 上次解压的目标位置（重启后恢复）。
    pub last_extract_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            general: GeneralSettings::default(),
            compress: CompressSettings::default(),
            extract: ExtractSettings::default(),
            appearance: AppearanceSettings::default(),
            last_create_dir: None,
            last_extract_dir: None,
        }
    }
}

impl Settings {
    /// 文件的 schema 是否比当前程序更新（此时只读，不回写）。
    pub fn is_future_schema(&self) -> bool {
        self.schema_version > CURRENT_SCHEMA_VERSION
    }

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

    #[test]
    fn v020_defaults_include_verify_and_schema() {
        let settings = Settings::default();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(settings.compress.verify_after_create, "创建后自检默认开启");
        assert_eq!(settings.last_create_dir, None);
        assert_eq!(settings.last_extract_dir, None);
        assert!(!settings.is_future_schema());
    }

    #[test]
    fn old_json_without_new_fields_still_loads() {
        // v0.1 的设置文件没有 schema_version / verify_after_create / last_*_dir。
        let parsed = Settings::from_json(
            r#"{"general":{"notify_on_finish":false},"compress":{"default_format":"SevenZ"}}"#,
        )
        .expect("旧配置必须可读");
        assert_eq!(parsed.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(parsed.compress.verify_after_create);
        assert_eq!(parsed.compress.default_format, ArchiveFormat::SevenZ);
        assert!(!parsed.general.notify_on_finish);
        assert_eq!(parsed.last_create_dir, None);
    }

    #[test]
    fn last_dirs_survive_round_trip() {
        let settings = Settings {
            last_create_dir: Some(PathBuf::from("/tmp/照片集")),
            last_extract_dir: Some(PathBuf::from("/tmp/解压 目标")),
            ..Settings::default()
        };
        let json = settings.to_json().expect("serialize");
        let parsed = Settings::from_json(&json).expect("parse");
        assert_eq!(parsed.last_create_dir, settings.last_create_dir);
        assert_eq!(parsed.last_extract_dir, settings.last_extract_dir);
    }

    #[test]
    fn settings_never_serialize_secrets() {
        // SC-03：设置文件不得出现密码/密钥/内容字段。
        let json = Settings::default().to_json().expect("serialize");
        let lowered = json.to_ascii_lowercase();
        // 注意：不能把 "key" 当关键字——`sort_key` 是正常字段。
        for forbidden in ["password", "passwd", "secret", "salt", "cipher"] {
            assert!(
                !lowered.contains(forbidden),
                "设置 JSON 不应包含 {forbidden}：{json}"
            );
        }
    }

    #[test]
    fn future_schema_is_detected() {
        let parsed =
            Settings::from_json(r#"{"schema_version":99,"compress":{"default_format":"Zip"}}"#)
                .expect("高版本设置仍应可读");
        assert!(parsed.is_future_schema());
        assert_eq!(parsed.compress.default_format, ArchiveFormat::Zip);
    }
}
