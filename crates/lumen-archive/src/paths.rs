//! 少量路径工具（解压与创建共用）。

use std::path::{Path, PathBuf};

/// `照片.zip` → `照片 (1).zip`，依次递增直到不冲突。
///
/// 与规格 6.6.2「同名已存在 → 照片 2.zip」保持同一策略，只是用括号编号避免名字歧义。
pub(crate) fn unique_path(path: &Path) -> PathBuf {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名".to_string());
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned());

    for index in 1..10_000 {
        let candidate_name = match &extension {
            Some(ext) => format!("{stem} ({index}).{ext}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem} (副本)"))
}

/// 把路径组件用 `/` 连接，得到压缩包内名称。
pub(crate) fn to_zip_name(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_name_uses_forward_slashes() {
        let path = Path::new("照片").join("城市").join("a.jpg");
        assert_eq!(to_zip_name(&path), "照片/城市/a.jpg");
    }

    #[test]
    fn unique_path_keeps_extension() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("照片.zip");
        std::fs::write(&target, b"x").expect("write");
        let unique = unique_path(&target);
        assert_eq!(unique.file_name().unwrap(), "照片 (1).zip");
    }
}
