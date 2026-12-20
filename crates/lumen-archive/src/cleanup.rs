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
/// 空间预检探针文件前缀。
pub const PROBE_PREFIX: &str = ".lumen-probe-";
/// `.tar.xz` 物化文件前缀（放在系统临时目录，不再写压缩包旁边）。
pub const TARXZ_PREFIX: &str = "lumen-tarxz-";
/// 「双击文件 → 解压到临时目录并用默认程序打开」的临时目录前缀。
pub const OPEN_PREFIX: &str = "lumen-open-";
/// 应用内打开内层压缩包时物化出来的临时文件前缀。
pub const NESTED_PREFIX: &str = "lumen-nested-";
/// 残留多久之后才允许清理。
pub const STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// `tempfile` 生成的随机段长度是 6，这里放宽到 6..=16 以兼容库的调整。
const RANDOM_MIN: usize = 6;
const RANDOM_MAX: usize = 16;

/// 条目属于哪类残留，决定允许的形态（文件/目录/扩展名）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArtifactKind {
    /// 创建压缩包的临时文件：`<前缀><随机>.zip|.7z`。
    CreateFile,
    /// 空间预检探针：`<前缀><随机>`。
    ProbeFile,
    /// 解压暂存目录：`<前缀><随机>`，必须是目录。
    StageDir,
    /// 系统临时目录里的物化文件/目录：`<前缀><随机>`。
    LooseTemp,
}

/// 清理某个目录下我们自己的、超过 24 小时的残留，返回清理数量。
///
/// 只处理 [`STAGE_PREFIX`] / [`CREATE_PREFIX`] / [`PROBE_PREFIX`] 开头、
/// 且名字符合 `tempfile` 随机命名模式的条目；其余内容一律不碰（LS-10）。
pub fn cleanup_stale_artifacts(dir: &Path) -> usize {
    cleanup_in(
        dir,
        &[
            (STAGE_PREFIX, ArtifactKind::StageDir),
            (CREATE_PREFIX, ArtifactKind::CreateFile),
            (PROBE_PREFIX, ArtifactKind::ProbeFile),
        ],
    )
}

/// 清理系统临时目录里的 `.tar.xz` 物化残留，返回清理数量。
pub fn cleanup_stale_temp_files() -> usize {
    cleanup_in(
        &std::env::temp_dir(),
        &[
            (TARXZ_PREFIX, ArtifactKind::LooseTemp),
            (OPEN_PREFIX, ArtifactKind::LooseTemp),
            (NESTED_PREFIX, ArtifactKind::LooseTemp),
        ],
    )
}

/// 为「双击文件 → 用默认程序打开」创建一个临时目录。
///
/// 目录留在系统临时目录（不随进程退出删除，否则外部程序可能刚拿到路径就失效），
/// 由下次启动时的 [`cleanup_stale_temp_files`] 清理超过 24 小时的残留。
pub fn open_temp_dir() -> std::io::Result<tempfile::TempDir> {
    let temp = std::env::temp_dir();
    cleanup_in(&temp, &[(OPEN_PREFIX, ArtifactKind::LooseTemp)]);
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

fn cleanup_in(dir: &Path, prefixes: &[(&str, ArtifactKind)]) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(metadata) = entry.metadata().ok() else {
            continue;
        };
        let is_ours = prefixes.iter().any(|(prefix, kind)| {
            name.starts_with(prefix) && looks_like_artifact(&name, prefix, *kind, &metadata)
        });
        if !is_ours {
            continue;
        }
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

/// 名字与形态是否真的像我们自己留下的残留。
///
/// 只靠前缀会误删用户自己命名的文件（例如 `.lumen-create-notes.zip`）。
/// 这里要求前缀后是 `tempfile` 的随机段（6..=16 个 ASCII 字母数字），
/// 并核对文件/目录形态与扩展名。
fn looks_like_artifact(
    name: &str,
    prefix: &str,
    kind: ArtifactKind,
    metadata: &std::fs::Metadata,
) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    let (stem, extension) = match kind {
        ArtifactKind::CreateFile => match rest.rsplit_once('.') {
            Some((stem, extension)) => (stem, Some(extension)),
            None => return false,
        },
        _ => (rest, None),
    };
    if !(RANDOM_MIN..=RANDOM_MAX).contains(&stem.len())
        || !stem.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        return false;
    }
    match kind {
        ArtifactKind::CreateFile => {
            // 只认我们自己写出的两种扩展名，并且必须是普通文件。
            matches!(extension, Some("zip" | "7z"))
                && metadata.is_file()
                && hard_link_count_is_one(metadata)
        }
        ArtifactKind::ProbeFile => metadata.is_file() && hard_link_count_is_one(metadata),
        ArtifactKind::StageDir => metadata.is_dir(),
        ArtifactKind::LooseTemp => metadata.is_dir() || metadata.is_file(),
    }
}

/// 普通文件必须只有一个硬链接：多链接意味着它可能被用户接管（别删别人文件）。
#[cfg(unix)]
fn hard_link_count_is_one(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() == 1
}

#[cfg(not(unix))]
fn hard_link_count_is_one(_metadata: &std::fs::Metadata) -> bool {
    true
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
        let stale_dir = temp.path().join(format!("{STAGE_PREFIX}AbC123"));
        std::fs::create_dir(&stale_dir).expect("mkdir");
        backdate(&stale_dir, STALE_AGE + Duration::from_secs(60));
        let stale_file = temp.path().join(format!("{CREATE_PREFIX}xyZ789.zip"));
        std::fs::write(&stale_file, b"x").expect("write");
        backdate(&stale_file, STALE_AGE + Duration::from_secs(60));
        let stale_probe = temp.path().join(format!("{PROBE_PREFIX}Q1w2E3"));
        std::fs::write(&stale_probe, b"x").expect("write");
        backdate(&stale_probe, STALE_AGE + Duration::from_secs(60));

        let fresh_dir = temp.path().join(format!("{STAGE_PREFIX}fresh1"));
        std::fs::create_dir(&fresh_dir).expect("mkdir");
        let unrelated = temp.path().join("keep.txt");
        std::fs::write(&unrelated, b"x").expect("write");

        let removed = cleanup_stale_artifacts(temp.path());
        assert_eq!(removed, 3);
        assert!(!stale_dir.exists());
        assert!(!stale_file.exists());
        assert!(!stale_probe.exists());
        assert!(fresh_dir.exists(), "新残留不应被清理");
        assert!(unrelated.exists(), "非本应用的文件不应被清理");
    }

    #[test]
    fn user_files_that_only_share_the_prefix_survive() {
        // P2 回归：用户自己命名的「像残留」的文件不能被删。
        let temp = tempfile::tempdir().expect("tempdir");
        let mut kept = Vec::new();
        for name in [
            format!("{CREATE_PREFIX}notes.zip"),      // 随机段太短
            format!("{CREATE_PREFIX}my-archive.zip"), // 含非字母数字
            format!("{CREATE_PREFIX}AbC123.txt"),     // 扩展名不对
            format!("{STAGE_PREFIX}documents"),       // 随机段太短
        ] {
            let path = temp.path().join(&name);
            std::fs::write(&path, b"x").expect("write");
            backdate(&path, STALE_AGE + Duration::from_secs(60));
            kept.push(path);
        }
        assert_eq!(cleanup_stale_artifacts(temp.path()), 0);
        for path in kept {
            assert!(path.exists(), "不应删除 {}", path.display());
        }
    }

    #[test]
    fn stage_prefix_must_be_a_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file = temp.path().join(format!("{STAGE_PREFIX}AbC123"));
        std::fs::write(&file, b"x").expect("write");
        backdate(&file, STALE_AGE + Duration::from_secs(60));
        assert_eq!(cleanup_stale_artifacts(temp.path()), 0);
        assert!(file.exists());
    }

    #[test]
    fn missing_directory_is_not_an_error() {
        assert_eq!(
            cleanup_stale_artifacts(&std::env::temp_dir().join("lumen-does-not-exist")),
            0
        );
    }
}
