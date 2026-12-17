//! 无状态视觉零件。
//!
//! 这里只负责「长什么样」，交互（`on_click`）由 [`crate::root`] 在调用处附加，
//! 保证零件可复用且不隐含状态。

use gpui::prelude::*;
use gpui::{div, px, Div, SharedString};

use crate::theme::{sizes, Theme};

/// 键帽（⏎、空格、⌘O…）。
pub fn keycap(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(18.0))
        .px(px(5.0))
        .rounded(px(4.0))
        .bg(theme.chrome())
        .text_color(theme.tertiary_text())
        .text_size(px(11.0))
        .child(label.into())
}

/// 次级按钮（浅底描边感）。
pub fn toolbar_button(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(sizes::CONTROL_HEIGHT))
        .px(px(10.0))
        .rounded(px(sizes::RADIUS_CONTROL))
        .bg(theme.chrome())
        .text_color(theme.primary_text())
        .text_size(px(13.0))
        .child(label.into())
}

/// 28×28 图标按钮。
pub fn icon_button(glyph: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(sizes::CONTROL_SIZE))
        .rounded(px(sizes::RADIUS_CONTROL))
        .text_color(theme.secondary_text())
        .text_size(px(14.0))
        .child(glyph.into())
}

/// 主按钮（紫色底白字）。
pub fn primary_button(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .h(px(sizes::CONTROL_HEIGHT + 4.0))
        .px(px(14.0))
        .rounded(px(sizes::RADIUS_CONTROL))
        .bg(theme.accent())
        .text_color(gpui::rgb(0xFFFFFF))
        .text_size(px(13.0))
        .child(label.into())
}

/// 次按钮（白底 + 描边）。
pub fn secondary_button(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(sizes::CONTROL_HEIGHT + 4.0))
        .px(px(12.0))
        .rounded(px(sizes::RADIUS_CONTROL))
        .border_1()
        .border_color(theme.line_strong())
        .bg(theme.window())
        .text_color(theme.primary_text())
        .text_size(px(13.0))
        .child(label.into())
}

/// 危险动作的文字按钮（不整块变红，只用 danger 文字）。
pub fn danger_text_button(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(sizes::CONTROL_HEIGHT))
        .px(px(10.0))
        .rounded(px(sizes::RADIUS_CONTROL))
        .text_color(theme.danger())
        .text_size(px(13.0))
        .child(label.into())
}

/// 检查器属性行：左标签、右值。
pub fn property_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(28.0))
        .px(px(12.0))
        .text_size(px(12.0))
        .child(div().text_color(theme.secondary_text()).child(label.into()))
        .child(
            div()
                .max_w(px(170.0))
                .truncate()
                .text_color(theme.primary_text())
                .child(value.into()),
        )
}

/// 1px 分隔线（不用边框，避免圆角处出现描边接缝）。
pub fn separator(theme: &Theme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.line())
}

/// 面包屑路径芯片。
pub fn crumb_chip(label: impl Into<SharedString>, current: bool, theme: &Theme) -> Div {
    let background = if current {
        theme.accent_soft()
    } else {
        theme.chrome()
    };
    let text = if current {
        theme.accent()
    } else {
        theme.secondary_text()
    };
    div()
        .flex()
        .items_center()
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(background)
        .text_color(text)
        .text_size(px(12.0))
        .child(label.into())
}

/// 分段控件的一段。
pub fn segment(label: impl Into<SharedString>, active: bool, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(24.0))
        .px(px(10.0))
        .rounded(px(5.0))
        .when(active, |this| this.bg(theme.accent()))
        .text_color(if active {
            gpui::rgb(0xFFFFFF)
        } else {
            theme.secondary_text()
        })
        .text_size(px(12.0))
        .child(label.into())
}

/// 分段控件外壳（胶囊 96×28 的视觉）。
pub fn segment_group(theme: &Theme, children: Vec<impl IntoElement>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(theme.chrome())
        .children(children)
}

/// 复选框行。
pub fn checkbox_row(label: impl Into<SharedString>, checked: bool, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(px(28.0))
        .text_size(px(13.0))
        .text_color(theme.primary_text())
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded(px(4.0))
                .when(checked, |this| this.bg(theme.accent()))
                .when(!checked, |this| {
                    this.border_1().border_color(theme.line_strong())
                })
                .text_size(px(11.0))
                .text_color(gpui::rgb(0xFFFFFF))
                .child(if checked { "✓" } else { "" }),
        )
        .child(label.into())
}

/// 进度条：`None` 表示不确定态（用四分之一宽度示意）。
pub fn progress_bar(fraction: Option<f32>, theme: &Theme) -> Div {
    let width = fraction.unwrap_or(0.25).clamp(0.02, 1.0);
    div()
        .w_full()
        .h(px(4.0))
        .rounded(px(2.0))
        .bg(theme.line())
        .child(
            div()
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(theme.accent())
                .w(gpui::relative(width)),
        )
}

/// 小标签（只读、加密、计数）。
pub fn badge(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .bg(theme.accent_soft())
        .text_color(theme.accent())
        .text_size(px(10.0))
        .child(label.into())
}

/// 条目类型图标（v0.1 使用字符占位，后续替换为 SVG 资源）。
pub fn entry_glyph(entry: &lumen_core::EntryMeta) -> &'static str {
    if entry.is_dir() {
        return "📁";
    }
    match lumen_core::preview_kind(entry) {
        lumen_core::PreviewKind::Image => "🖼",
        lumen_core::PreviewKind::Text => "📄",
        lumen_core::PreviewKind::Unsupported => {
            if lumen_core::looks_like_archive(entry.name()) {
                "📦"
            } else {
                "📄"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_cover_folders_images_archives() {
        let dir = lumen_core::EntryMeta {
            path: "照片".to_string(),
            kind: lumen_core::EntryKind::Directory,
            size: 0,
            compressed_size: None,
            modified_unix: None,
            encrypted: false,
            crc32: None,
        };
        assert_eq!(entry_glyph(&dir), "📁");

        let image = lumen_core::EntryMeta {
            path: "a.jpg".to_string(),
            kind: lumen_core::EntryKind::File,
            ..dir.clone()
        };
        assert_eq!(entry_glyph(&image), "🖼");

        let archive = lumen_core::EntryMeta {
            path: "b.zip".to_string(),
            kind: lumen_core::EntryKind::File,
            ..dir
        };
        assert_eq!(entry_glyph(&archive), "📦");
    }
}
