//! 崩溃/断电残留的清理（LS-10、规格 7.6）。
//!
//! 正常路径与取消路径都由 `tempfile` 的析构清理；只有被 `SIGKILL` 或断电打断时
//! 才会留下 `.lumen-stage-*`（暂存目录）、`.lumen-create-*`（创建中的压缩包）、
//! `.lumen-tarxz-*`（`.tar.xz` 物化文件）。
//!
//! 策略：只清理**超过 24 小时**未修改的残留，避免误删另一个正在运行的实例的中间产物。

use std::path::Path;
use std::time::{Duration, SystemTime};

/// 暂存目录前缀（与 `extract` 保持一致）。
pub const STAGE_PREFIX: &str = ".lumen-stage-";
/// 创建 ZIP 时的临时文件前缀。
pub const CREATE_PREFIX: &str = ".lumen-create-";
/// `.tar.xz` 物化文件前缀（放在系统临时目录，不再写压缩包旁边）。
pub const TARXZ_PREFIX: &str = "lumen-tarxz-";
/// 「双击文件 → 解压到临时目录并用默认程序打开」的临时目录前缀。
pub const OPEN_PREFIX: &str = "lumen-open-";
/// 应用内打开内层压缩包时物化出来的临时文件前缀。
pub const NESTED_PREFIX: &str = "lumen-nested-";
/// 残留多久之后才允许清理。
pub const STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// 清理某个目录下我们自己的、超过 24 小时的残留，返回清理数量。
///
/// 只处理 [`STAGE_PREFIX`] / [`CREATE_PREFIX`] 开头的条目；其余内容一律不碰。
pub fn cleanup_stale_artifacts(dir: &Path) -> usize {
    cleanup_in(dir, &[STAGE_PREFIX, CREATE_PREFIX])
}

/// 清理系统临时目录里的 `.tar.xz` 物化残留，返回清理数量。
pub fn cleanup_stale_temp_files() -> usize {
    cleanup_in(
        &std::env::temp_dir(),
        &[TARXZ_PREFIX, OPEN_PREFIX, NESTED_PREFIX],
    )
}

/// 为「双击文件 → 用默认程序打开」创建一个临时目录。
///
/// 目录留在系统临时目录（不随进程退出删除，否则外部程序可能刚拿到路径就失效），
/// 由下次启动时的 [`cleanup_stale_temp_files`] 清理超过 24 小时的残留。
pub fn open_temp_dir() -> std::io::Result<tempfile::TempDir> {
    let temp = std::env::temp_dir();
    cleanup_in(&temp, &[OPEN_PREFIX]);
    tempfile::Builder::new()
        .prefix(OPEN_PREFIX)
        .tempdir_in(temp)
}

/// 打开一个用于「设置修改时间」的句柄，目录与文件都适用。
///
/// 文件需要写句柄；目录在 Unix 上只读句柄即可 `futimens`，但 **Windows 不允许**
/// 用普通 `File::open` 打开目录（会返回 `PermissionDenied`），必须带
/// `FILE_FLAG_BACKUP_SEMANTICS` 并申请 `FILE_WRITE_ATTRIBUTES` 权限，
/// 否则 `SetFileTime` 也没有权限。
///
/// 仅给「构造陈旧残留」的测试与后续工具代码使用，不属于稳定 API。
#[doc(hidden)]
pub fn open_for_times(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    if !path.is_dir() {
        options.write(true);
        return options.open(path);
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        options.open(path)
    }
    #[cfg(not(windows))]
    {
        let _ = &mut options;
        options.read(true);
        options.open(path)
    }
}

fn cleanup_in(dir: &Path, prefixes: &[&str]) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !prefixes.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age < STALE_AGE {
            continue;
        }
        let path = entry.path();
        let result = if metadata.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if result.is_ok() {
            removed += 1;
        }
    }

    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把 mtime 设到 `age` 之前（用于构造「陈旧残留」）。
    fn backdate(path: &Path, age: Duration) {
        let when = SystemTime::now() - age;
        let file = open_for_times(path).expect("打开路径以设置时间");
        file.set_times(std::fs::FileTimes::new().set_modified(when))
            .expect("设置时间");
    }

    #[test]
    fn removes_only_old_artifacts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let stale_dir = temp.path().join(format!("{STAGE_PREFIX}old"));
        std::fs::create_dir(&stale_dir).expect("mkdir");
        backdate(&stale_dir, STALE_AGE + Duration::from_secs(60));
        let stale_file = temp.path().join(format!("{CREATE_PREFIX}old.zip"));
        std::fs::write(&stale_file, b"x").expect("write");
        backdate(&stale_file, STALE_AGE + Duration::from_secs(60));

        let fresh_dir = temp.path().join(format!("{STAGE_PREFIX}fresh"));
        std::fs::create_dir(&fresh_dir).expect("mkdir");
        let unrelated = temp.path().join("keep.txt");
        std::fs::write(&unrelated, b"x").expect("write");

        let removed = cleanup_stale_artifacts(temp.path());
        assert_eq!(removed, 2);
        assert!(!stale_dir.exists());
        assert!(!stale_file.exists());
        assert!(fresh_dir.exists(), "新残留不应被清理");
        assert!(unrelated.exists(), "非本应用的文件不应被清理");
    }

    #[test]
    fn missing_directory_is_not_an_error() {
        assert_eq!(
            cleanup_stale_artifacts(&std::env::temp_dir().join("lumen-does-not-exist")),
            0
        );
    }
}
