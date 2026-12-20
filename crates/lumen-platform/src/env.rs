//! 常用目录解析。
//!
//! 统一走 `dirs`（XDG / Known Folders / NSSearchPath），缺失时回退到 `$HOME` 下的惯用名，
//! 保证无桌面环境（CI、容器）也能跑通。

use std::path::{Path, PathBuf};

use lumen_core::looks_like_archive;

/// 家目录；极端情况下回退到当前目录。
pub fn home_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// 下载目录。
pub fn downloads_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| home_dir().join("Downloads"))
}

/// 桌面目录。
pub fn desktop_dir() -> PathBuf {
    dirs::desktop_dir().unwrap_or_else(|| home_dir().join("Desktop"))
}

/// 文档目录。
pub fn documents_dir() -> PathBuf {
    dirs::document_dir().unwrap_or_else(|| home_dir().join("Documents"))
}

/// 创建压缩包时的默认保存位置（规格：默认「下载」）。
pub fn default_create_dir() -> PathBuf {
    downloads_dir()
}

/// 日志目录：Windows `%LOCALAPPDATA%\Lumen\logs`、macOS `~/Library/Logs/Lumen`、
/// Linux `$XDG_STATE_HOME/lumen/logs`（报告 §5.1：发布版不再弹控制台，日志写文件）。
pub fn log_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        return dirs::data_local_dir()
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"))
            .join("Lumen")
            .join("logs");
    }
    if cfg!(target_os = "macos") {
        return home_dir().join("Library").join("Logs").join("Lumen");
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("state"))
        .join("lumen")
        .join("logs")
}

/// 解压默认目标（规格 6.7：首次为「压缩包所在文件夹」）。
pub fn default_extract_dir(archive_path: &Path) -> PathBuf {
    archive_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(downloads_dir)
}

/// 配置目录（v0.2.0）：
///
/// - Windows：`%APPDATA%\Lumen`
/// - macOS：`~/Library/Application Support/Lumen`
/// - Linux：`$XDG_CONFIG_HOME/lumen`（未设置时 `~/.config/lumen`）
///
/// `dirs::config_dir()` 已经覆盖前两者的平台惯例，这里只在缺失时回退到 `$HOME`。
pub fn config_dir() -> PathBuf {
    // 测试/便携场景可显式指定配置目录（E2E 用它隔离每次运行，不影响日志位置）。
    if let Some(custom) = std::env::var_os("LUMEN_CONFIG_DIR") {
        let custom = PathBuf::from(custom);
        if custom.is_absolute() {
            return custom;
        }
    }
    let base = dirs::config_dir().unwrap_or_else(|| {
        if cfg!(target_os = "windows") {
            home_dir().join("AppData").join("Roaming")
        } else {
            home_dir().join(".config")
        }
    });
    if cfg!(target_os = "linux") {
        base.join("lumen")
    } else {
        base.join("Lumen")
    }
}

/// 设置文件路径（`<配置目录>/settings.json`）。
pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// 「打开 / 保存到」面板里的快捷位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickLocation {
    pub label: String,
    pub path: PathBuf,
}

/// 快捷位置列表（规格 6.7 的三个胶囊 + 其余常用目录）。
///
/// `archive_dir` 为当前压缩包所在目录：解压时它排在最前，对应「压缩包所在文件夹」。
pub fn quick_locations(archive_dir: Option<&Path>) -> Vec<QuickLocation> {
    let mut locations = Vec::with_capacity(5);
    if let Some(dir) = archive_dir {
        locations.push(QuickLocation {
            label: "压缩包所在文件夹".to_string(),
            path: dir.to_path_buf(),
        });
    }
    for (label, path) in [
        ("下载", downloads_dir()),
        ("桌面", desktop_dir()),
        ("文档", documents_dir()),
        ("主目录", home_dir()),
    ] {
        if !locations.iter().any(|existing| existing.path == path) {
            locations.push(QuickLocation {
                label: label.to_string(),
                path,
            });
        }
    }
    locations
}

/// 列出目录下看起来是压缩包的文件（用于应用内「打开压缩包」面板）。
///
/// 只做一次浅扫描，按名称排序，限制条数避免大目录卡顿。
pub fn list_archives(dir: &Path, limit: usize) -> Vec<PathBuf> {
    list_directory(dir, limit).archives
}

/// 打开面板里的一层目录内容：文件夹 + 可识别的压缩包（报告 §4.6）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DirListing {
    pub dirs: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
}

/// 列出目录下的子文件夹与压缩包文件，均按名称升序、各自截断到 `limit`。
pub fn list_directory(dir: &Path, limit: usize) -> DirListing {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return DirListing::default();
    };
    let mut dirs = Vec::new();
    let mut archives = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            // 跳过隐藏目录，避免打开面板被 .git 之类的目录淹没。
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if !hidden {
                dirs.push(path);
            }
        } else if kind.is_file()
            && path
                .file_name()
                .map(|name| looks_like_archive(&name.to_string_lossy()))
                .unwrap_or(false)
        {
            archives.push(path);
        }
    }
    let by_name = |a: &PathBuf, b: &PathBuf| {
        a.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
            .cmp(
                &b.file_name()
                    .map(|name| name.to_string_lossy().to_lowercase())
                    .unwrap_or_default(),
            )
    };
    dirs.sort_by(by_name);
    archives.sort_by(by_name);
    dirs.truncate(limit);
    archives.truncate(limit);
    DirListing { dirs, archives }
}

/// 上一级目录（根目录返回 `None`）。
pub fn parent_dir(dir: &Path) -> Option<PathBuf> {
    dir.parent().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_dir_is_absolute_or_fallback() {
        let home = home_dir();
        assert!(!home.as_os_str().is_empty());
    }

    #[test]
    fn extract_dir_defaults_to_archive_parent() {
        let archive = Path::new("/tmp/下载/照片集.zip");
        assert_eq!(default_extract_dir(archive), PathBuf::from("/tmp/下载"));
    }

    #[test]
    fn quick_locations_start_with_archive_folder() {
        let archive_dir = Path::new("/tmp/照片");
        let locations = quick_locations(Some(archive_dir));
        assert_eq!(locations[0].label, "压缩包所在文件夹");
        assert_eq!(locations[0].path, archive_dir);
        assert!(locations.len() >= 2);
        // 不重复加入同一目录。
        let unique: std::collections::BTreeSet<_> =
            locations.iter().map(|location| &location.path).collect();
        assert_eq!(unique.len(), locations.len());
    }

    /// 环境变量是进程级的：两个读 `LUMEN_CONFIG_DIR` 的用例必须串行。
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn config_dir_can_be_overridden_for_tests() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        // E2E 用 `LUMEN_CONFIG_DIR` 隔离设置；只接受绝对路径，避免相对路径跟着 cwd 漂。
        let temp = tempfile::tempdir().expect("tempdir");
        std::env::set_var("LUMEN_CONFIG_DIR", temp.path());
        assert_eq!(config_dir(), temp.path());
        assert_eq!(settings_path(), temp.path().join("settings.json"));
        std::env::set_var("LUMEN_CONFIG_DIR", "relative/dir");
        assert!(config_dir().is_absolute(), "相对路径必须被忽略");
        std::env::remove_var("LUMEN_CONFIG_DIR");
    }

    #[test]
    fn config_dir_follows_platform_convention() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let dir = config_dir();
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if cfg!(target_os = "linux") {
            assert_eq!(name, "lumen");
        } else {
            assert_eq!(name, "Lumen");
        }
        // 配置目录必须在同一个家目录体系内，不能是相对路径。
        assert!(dir.is_absolute(), "{dir:?} 应为绝对路径");
        assert_eq!(settings_path().file_name().unwrap(), "settings.json");
        assert_eq!(settings_path().parent(), Some(dir.as_path()));
    }

    #[test]
    fn list_archives_filters_and_sorts() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(temp.path().join("b.zip"), b"x").expect("write");
        std::fs::write(temp.path().join("a.tar.gz"), b"x").expect("write");
        std::fs::write(temp.path().join("说明.txt"), b"x").expect("write");

        let found = list_archives(temp.path(), 10);
        let names: Vec<_> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.tar.gz", "b.zip"]);

        assert_eq!(list_archives(temp.path(), 1).len(), 1);
        assert!(list_archives(&temp.path().join("不存在"), 10).is_empty());
    }
}
