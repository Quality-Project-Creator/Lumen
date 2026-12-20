//! 快捷键与键帽文案（规格 8.3）。
//!
//! 只有「修饰键与键帽写法」随平台变化，动作语义三端一致。

/// 快捷键动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Open,
    NewArchive,
    CloseWindow,
    Extract,
    ExtractTo,
    Preview,
    Search,
    ToggleInspector,
    TaskCenter,
    Settings,
    /// 校验当前压缩包（v0.2.0，Q4 建议 `Ctrl/Cmd+Shift+T`）。
    VerifyArchive,
}

/// 一条快捷键：macOS 与 Windows/Linux 的写法。
#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    pub action: ShortcutAction,
    pub mac: &'static str,
    pub other: &'static str,
}

/// 规格 8.3 的 v0.1 子集。
pub const SHORTCUTS: &[Shortcut] = &[
    Shortcut {
        action: ShortcutAction::Open,
        mac: "⌘O",
        other: "Ctrl+O",
    },
    Shortcut {
        action: ShortcutAction::NewArchive,
        mac: "⌘N",
        other: "Ctrl+N",
    },
    Shortcut {
        action: ShortcutAction::CloseWindow,
        mac: "⌘W",
        other: "Ctrl+W",
    },
    Shortcut {
        action: ShortcutAction::Extract,
        mac: "⏎",
        other: "Enter",
    },
    Shortcut {
        action: ShortcutAction::ExtractTo,
        mac: "⌘E",
        other: "Ctrl+E",
    },
    Shortcut {
        action: ShortcutAction::Preview,
        mac: "空格",
        other: "Space",
    },
    Shortcut {
        action: ShortcutAction::Search,
        mac: "⌘F",
        other: "Ctrl+F",
    },
    Shortcut {
        action: ShortcutAction::ToggleInspector,
        mac: "⌥⌘I",
        other: "Ctrl+Alt+I",
    },
    Shortcut {
        action: ShortcutAction::TaskCenter,
        mac: "⌘T",
        other: "Ctrl+T",
    },
    Shortcut {
        action: ShortcutAction::Settings,
        mac: "⌘,",
        other: "Ctrl+,",
    },
    Shortcut {
        action: ShortcutAction::VerifyArchive,
        mac: "⇧⌘T",
        other: "Ctrl+Shift+T",
    },
];

/// 主修饰键的键帽写法。
pub const fn primary_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    }
}

/// 取得某个动作在当前平台的键帽文案。
pub fn keycap(action: ShortcutAction) -> &'static str {
    SHORTCUTS
        .iter()
        .find(|shortcut| shortcut.action == action)
        .map(|shortcut| {
            if cfg!(target_os = "macos") {
                shortcut.mac
            } else {
                shortcut.other
            }
        })
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycaps_match_platform() {
        let open = keycap(ShortcutAction::Open);
        if cfg!(target_os = "macos") {
            assert_eq!(open, "⌘O");
            assert_eq!(primary_modifier(), "⌘");
        } else {
            assert_eq!(open, "Ctrl+O");
            assert_eq!(primary_modifier(), "Ctrl");
        }
    }

    #[test]
    fn all_actions_have_entries() {
        for action in [
            ShortcutAction::Open,
            ShortcutAction::NewArchive,
            ShortcutAction::Extract,
            ShortcutAction::Preview,
            ShortcutAction::TaskCenter,
            ShortcutAction::VerifyArchive,
        ] {
            assert!(!keycap(action).is_empty());
        }
    }

    #[test]
    fn verify_shortcut_is_shift_primary_t() {
        let keycap = keycap(ShortcutAction::VerifyArchive);
        if cfg!(target_os = "macos") {
            assert_eq!(keycap, "⇧⌘T");
        } else {
            assert_eq!(keycap, "Ctrl+Shift+T");
        }
    }
}
