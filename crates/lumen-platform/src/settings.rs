//! 设置文件读写：原子写、0600、损坏备份回退、高版本 schema 只读（v0.2.0 范围 3.6）。
//!
//! 边界：这里只负责「设置 ↔ 磁盘」，不认识 GPUI；加载/保存时机由应用层决定。
//!
//! 安全约束：
//! - Unix 上文件权限 0600（设置里虽然没有密码，但可能有用户目录名）；
//! - 写入走「同目录临时文件 + `sync_all` + rename」，断电不会留下半个 JSON；
//! - 解析失败时把原文件改名为 `settings.bad.json` 并用默认值启动，不向用户弹错误；
//! - `schema_version` 高于当前程序时只读加载，不覆盖写回（避免降级丢字段）。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_core::settings::CURRENT_SCHEMA_VERSION;
use lumen_core::{LumenError, Result, Settings};

/// 损坏备份的文件名（与设置同目录）。
pub const BAD_SETTINGS_FILE: &str = "settings.bad.json";

/// 一次加载的结论（供应用层写日志，不向用户弹窗）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadStatus {
    /// 正常读到设置文件。
    Loaded,
    /// 文件不存在：使用默认值（首次启动）。
    Missing,
    /// 文件损坏：已备份为 `settings.bad.json`，本次使用默认值。
    Recovered { backup: PathBuf, reason: String },
    /// 文件的 schema 比当前程序新：只读加载，不覆盖写回。
    ReadOnlyFutureSchema { version: u32 },
}

impl LoadStatus {
    pub fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnlyFutureSchema { .. })
    }
}

/// 加载结果。
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    pub settings: Settings,
    pub status: LoadStatus,
}

/// 设置读写器（绑定一个具体路径，便于单测）。
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
    read_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            read_only: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// 默认位置（`<配置目录>/settings.json`）。
    pub fn default_path() -> Self {
        Self::new(crate::env::settings_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 本次会话是否只读（高版本 schema 或写入失败后由调用方决定）。
    pub fn is_read_only(&self) -> bool {
        self.read_only.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 读设置。任何失败都回退到默认值，并把原因放进 `LoadStatus`。
    pub fn load(&self) -> LoadOutcome {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return LoadOutcome {
                    settings: Settings::default(),
                    status: LoadStatus::Missing,
                };
            }
            Err(err) => {
                return LoadOutcome {
                    settings: Settings::default(),
                    status: LoadStatus::Recovered {
                        backup: self.path.clone(),
                        reason: format!("无法读取设置文件：{err}"),
                    },
                };
            }
        };

        match Settings::from_json(&text) {
            Ok(settings) if settings.is_future_schema() => {
                self.read_only
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let version = settings.schema_version;
                LoadOutcome {
                    settings,
                    status: LoadStatus::ReadOnlyFutureSchema { version },
                }
            }
            Ok(settings) => LoadOutcome {
                settings,
                status: LoadStatus::Loaded,
            },
            Err(error) => {
                let backup = self.backup_corrupt();
                LoadOutcome {
                    settings: Settings::default(),
                    status: LoadStatus::Recovered {
                        backup,
                        reason: error.detail().to_string(),
                    },
                }
            }
        }
    }

    /// 原子保存。失败只返回错误（调用方记录日志，不阻断用户操作）。
    pub fn save(&self, settings: &Settings) -> Result<()> {
        if self.is_read_only() {
            return Err(LumenError::new(
                lumen_core::ErrorCode::AppInternal,
                "设置文件来自更高版本，本次运行不会覆盖它。",
            ));
        }
        let parent = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&parent).map_err(|err| LumenError::from_io(&err, "无法创建设置目录"))?;

        let text = settings.to_json()?;
        // 同目录临时文件：rename 才是原子的；跨目录 rename 可能变成复制。
        let temp_path = parent.join(format!(".settings-{}-{}.tmp", std::process::id(), nanos()));
        let write = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(text.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write {
            let _ = fs::remove_file(&temp_path);
            return Err(LumenError::from_io(&err, "无法写入设置文件"));
        }

        // Windows 的 `fs::rename` 会替换已存在文件；Unix 同理（rename(2)）。
        if let Err(err) = fs::rename(&temp_path, &self.path) {
            let _ = fs::remove_file(&temp_path);
            return Err(LumenError::from_io(&err, "无法保存设置文件"));
        }
        Ok(())
    }

    /// 把损坏文件改名备份，返回备份路径（失败时返回原路径用于日志）。
    fn backup_corrupt(&self) -> PathBuf {
        let backup = self
            .path
            .parent()
            .map(|parent| parent.join(BAD_SETTINGS_FILE))
            .unwrap_or_else(|| PathBuf::from(BAD_SETTINGS_FILE));
        // 已有备份时先删掉，保证 `settings.bad.json` 始终是「最近一次损坏的原文」。
        let _ = fs::remove_file(&backup);
        match fs::rename(&self.path, &backup) {
            Ok(()) => backup,
            // 备份也失败（权限/占用）：至少保留原文件，调用方会记录原因。
            Err(_) => self.path.clone(),
        }
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default()
}

/// 当前 schema 版本（给应用层打日志/测试用）。
pub fn current_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_core::{ArchiveFormat, CompressionLevel};

    fn store(dir: &Path) -> SettingsStore {
        SettingsStore::new(dir.join("settings.json"))
    }

    #[test]
    fn missing_file_uses_defaults() {
        let temp = tempfile::tempdir().expect("tempdir");
        let outcome = store(temp.path()).load();
        assert_eq!(outcome.status, LoadStatus::Missing);
        assert_eq!(outcome.settings, Settings::default());
    }

    #[test]
    fn save_then_load_round_trips() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = store(temp.path());
        let mut settings = Settings::default();
        settings.compress.default_format = ArchiveFormat::SevenZ;
        settings.compress.default_level = CompressionLevel::Smallest;
        settings.compress.verify_after_create = false;
        settings.last_create_dir = Some(PathBuf::from("/tmp/创建"));
        settings.last_extract_dir = Some(PathBuf::from("/tmp/解压"));
        store.save(&settings).expect("save");

        let loaded = store.load();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.settings, settings);
        // 原子写不应留下临时文件。
        let leftovers: Vec<_> = fs::read_dir(temp.path())
            .expect("read_dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "残留临时文件：{leftovers:?}");
    }

    #[test]
    fn corrupt_file_is_backed_up_and_defaults_are_used() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = store(temp.path());
        fs::write(store.path(), b"{ not json").expect("write");

        let outcome = store.load();
        match &outcome.status {
            LoadStatus::Recovered { backup, reason } => {
                assert!(backup.ends_with(BAD_SETTINGS_FILE));
                assert!(!reason.is_empty());
            }
            other => panic!("应识别为损坏：{other:?}"),
        }
        assert_eq!(outcome.settings, Settings::default());
        assert!(temp.path().join(BAD_SETTINGS_FILE).exists());
        assert!(!store.path().exists(), "损坏文件应被移走");
    }

    #[test]
    fn future_schema_loads_read_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = store(temp.path());
        fs::write(
            store.path(),
            br#"{"schema_version": 99, "compress": {"default_format": "SevenZ"}}"#,
        )
        .expect("write");

        let outcome = store.load();
        assert_eq!(
            outcome.status,
            LoadStatus::ReadOnlyFutureSchema { version: 99 }
        );
        assert_eq!(
            outcome.settings.compress.default_format,
            ArchiveFormat::SevenZ
        );
        assert!(store.is_read_only());
        let error = store
            .save(&Settings::default())
            .expect_err("只读时不得覆盖");
        assert_eq!(error.code(), lumen_core::ErrorCode::AppInternal);
        let text = fs::read_to_string(store.path()).expect("read");
        assert!(text.contains("\"schema_version\": 99"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().expect("tempdir");
        let store = store(temp.path());
        store.save(&Settings::default()).expect("save");
        let mode = fs::metadata(store.path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "设置文件应为 0600，实际 {mode:o}");
    }

    #[test]
    fn schema_version_constant_is_current() {
        assert_eq!(current_schema_version(), CURRENT_SCHEMA_VERSION);
        const { assert!(CURRENT_SCHEMA_VERSION >= 1) };
    }
}
