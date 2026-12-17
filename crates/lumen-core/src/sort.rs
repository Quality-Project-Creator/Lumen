//! 目录排序（规格 6.2.2 / BR-06）。
//!
//! 排序是「浏览」的纯逻辑：不读磁盘、不认识 GPUI，UI 与未来的 CLI 共用同一份规则。
//! 规则要点：
//! - 文件夹是否置顶可关闭；关闭后与文件一起参与比较；
//! - 名称比较不区分大小写，名称相同时用原始字节序兜底，保证结果稳定；
//! - 目录条目可能带结尾 `/`，比较前统一去掉。

use serde::{Deserialize, Serialize};

use crate::item::EntryMeta;
use crate::settings::SortKey;

/// 一次排序设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortOrder {
    pub key: SortKey,
    pub ascending: bool,
    pub folders_first: bool,
}

impl Default for SortOrder {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
            folders_first: true,
        }
    }
}

impl SortOrder {
    pub fn new(key: SortKey) -> Self {
        Self {
            key,
            ..Self::default()
        }
    }

    /// 点击同一列：切换升降序；点击其他列：换列并回到升序。
    ///
    /// 「大小」「修改时间」默认从大到小更符合直觉，因此换列时按列取默认方向。
    pub fn with_key(self, key: SortKey) -> Self {
        if self.key == key {
            Self {
                ascending: !self.ascending,
                ..self
            }
        } else {
            Self {
                key,
                // 名称默认升序（A→Z），大小与时间默认降序（大/新在前）。
                ascending: key == SortKey::Name,
                ..self
            }
        }
    }

    pub fn toggle_folders_first(self) -> Self {
        Self {
            folders_first: !self.folders_first,
            ..self
        }
    }

    /// 按当前设置排序（原地）。
    pub fn apply(&self, entries: &mut [&EntryMeta]) {
        entries.sort_by(|a, b| self.compare(a, b));
    }

    /// 比较两个条目，返回 `Ordering`。
    pub fn compare(&self, a: &EntryMeta, b: &EntryMeta) -> std::cmp::Ordering {
        use std::cmp::Ordering;

        if self.folders_first {
            match (a.is_dir(), b.is_dir()) {
                (true, false) => return Ordering::Less,
                (false, true) => return Ordering::Greater,
                _ => {}
            }
        }

        let primary = match self.key {
            SortKey::Name => compare_names(a.name(), b.name()),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Modified => a
                .modified_unix
                .unwrap_or(i64::MIN)
                .cmp(&b.modified_unix.unwrap_or(i64::MIN)),
        };
        let primary = if self.ascending {
            primary
        } else {
            primary.reverse()
        };

        // 主键相同时用名称兜底，避免相同大小的文件顺序抖动。
        primary.then_with(|| compare_names(a.name(), b.name()))
    }

    /// 列表表头要显示的箭头（`None` 表示该列未参与排序）。
    pub fn indicator(&self, key: SortKey) -> Option<bool> {
        (self.key == key).then_some(self.ascending)
    }
}

/// 不区分大小写的名称比较，同优先级时用原始字节序保证稳定。
fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    let folded = a.to_lowercase().cmp(&b.to_lowercase());
    folded.then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::EntryKind;

    fn entry(path: &str, kind: EntryKind, size: u64, modified: Option<i64>) -> EntryMeta {
        EntryMeta {
            path: path.to_string(),
            kind,
            size,
            compressed_size: None,
            modified_unix: modified,
            encrypted: false,
            crc32: None,
        }
    }

    fn sample() -> Vec<EntryMeta> {
        vec![
            entry("b.txt", EntryKind::File, 30, Some(100)),
            entry("A.txt", EntryKind::File, 10, Some(300)),
            entry("文件夹", EntryKind::Directory, 0, None),
            entry("c.txt", EntryKind::File, 20, Some(200)),
        ]
    }

    fn names(order: SortOrder) -> Vec<String> {
        let entries = sample();
        let mut refs: Vec<&EntryMeta> = entries.iter().collect();
        order.apply(&mut refs);
        refs.iter().map(|entry| entry.name().to_string()).collect()
    }

    #[test]
    fn default_is_name_ascending_with_folders_first() {
        let order = SortOrder::default();
        assert_eq!(
            names(order),
            vec!["文件夹", "A.txt", "b.txt", "c.txt"],
            "文件夹置顶，名称不区分大小写"
        );
    }

    #[test]
    fn folders_first_can_be_disabled() {
        let order = SortOrder::default().toggle_folders_first();
        assert_eq!(names(order), vec!["A.txt", "b.txt", "c.txt", "文件夹"]);
    }

    #[test]
    fn clicking_same_key_toggles_direction() {
        let order = SortOrder::default();
        let toggled = order.with_key(SortKey::Name);
        assert!(!toggled.ascending);
        assert_eq!(names(toggled), vec!["文件夹", "c.txt", "b.txt", "A.txt"]);
    }

    #[test]
    fn switching_key_resets_to_column_default_direction() {
        let order = SortOrder::default().with_key(SortKey::Size);
        assert_eq!(order.key, SortKey::Size);
        assert!(!order.ascending, "大小列默认从大到小");

        let modified = order.with_key(SortKey::Modified);
        assert_eq!(modified.key, SortKey::Modified);
        assert!(!modified.ascending);
        assert_eq!(names(modified), vec!["文件夹", "A.txt", "c.txt", "b.txt"]);
    }

    #[test]
    fn size_sort_within_files() {
        let order = SortOrder::new(SortKey::Size);
        assert_eq!(names(order), vec!["文件夹", "A.txt", "c.txt", "b.txt"]);
    }

    #[test]
    fn indicator_only_for_active_column() {
        let order = SortOrder::default();
        assert_eq!(order.indicator(SortKey::Name), Some(true));
        assert_eq!(order.indicator(SortKey::Size), None);
    }
}
