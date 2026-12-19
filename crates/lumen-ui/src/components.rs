//! 无状态视觉零件。
//!
//! 这里只负责「长什么样」，交互（`on_click`）由 [`crate::root`] 在调用处附加，
//! 保证零件可复用且不隐含状态。

use gpui::prelude::*;
use gpui::{div, point, px, Div, Pixels, Rgba, SharedString};

use crate::theme::{sizes, Theme};

/// 界面图标（自绘矢量轮廓，不再用 emoji，报告 §5.2）。
///
/// 每个图标都在 1×1 的归一化坐标里画线，落到实际尺寸时等比缩放，
/// 因此同一套图标可以随主题着色、任意缩放，不依赖系统 emoji 字体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Folder,
    File,
    Image,
    Archive,
    Lock,
    Check,
    Close,
    Warning,
    Info,
    Search,
    Home,
    Minimize,
    Maximize,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
}

/// 画一个图标（`size` 为边长，单位 px）。
pub fn icon(kind: Icon, color: Rgba, size: f32) -> impl IntoElement {
    gpui::canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let side = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
            if side <= 0.0 {
                return;
            }
            let origin = bounds.origin;
            let at = move |x: f32, y: f32| {
                point(
                    px(f32::from(origin.x) + x * side),
                    px(f32::from(origin.y) + y * side),
                )
            };
            let mut builder = gpui::PathBuilder::stroke(px((side * 0.085).max(1.0)));
            draw_icon(&mut builder, kind, &at);
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(size))
}

fn draw_icon(
    builder: &mut gpui::PathBuilder,
    kind: Icon,
    at: &impl Fn(f32, f32) -> gpui::Point<Pixels>,
) {
    match kind {
        Icon::Folder => {
            poly(
                builder,
                at,
                &[
                    (0.08, 0.8),
                    (0.08, 0.22),
                    (0.4, 0.22),
                    (0.5, 0.34),
                    (0.92, 0.34),
                    (0.92, 0.8),
                    (0.08, 0.8),
                ],
            );
        }
        Icon::File => {
            poly(
                builder,
                at,
                &[
                    (0.26, 0.1),
                    (0.62, 0.1),
                    (0.78, 0.28),
                    (0.78, 0.9),
                    (0.26, 0.9),
                    (0.26, 0.1),
                ],
            );
            poly(builder, at, &[(0.62, 0.1), (0.62, 0.28), (0.78, 0.28)]);
        }
        Icon::Image => {
            poly(
                builder,
                at,
                &[
                    (0.12, 0.2),
                    (0.88, 0.2),
                    (0.88, 0.8),
                    (0.12, 0.8),
                    (0.12, 0.2),
                ],
            );
            circle(builder, at, 0.36, 0.4, 0.08);
            poly(
                builder,
                at,
                &[
                    (0.16, 0.74),
                    (0.4, 0.5),
                    (0.58, 0.68),
                    (0.7, 0.56),
                    (0.86, 0.74),
                ],
            );
        }
        Icon::Archive => {
            poly(
                builder,
                at,
                &[
                    (0.14, 0.14),
                    (0.86, 0.14),
                    (0.86, 0.86),
                    (0.14, 0.86),
                    (0.14, 0.14),
                ],
            );
            poly(builder, at, &[(0.14, 0.48), (0.86, 0.48)]);
            poly(builder, at, &[(0.42, 0.62), (0.58, 0.62)]);
        }
        Icon::Lock => {
            poly(
                builder,
                at,
                &[
                    (0.24, 0.46),
                    (0.76, 0.46),
                    (0.76, 0.88),
                    (0.24, 0.88),
                    (0.24, 0.46),
                ],
            );
            poly(builder, at, &[(0.34, 0.46), (0.34, 0.3)]);
            poly(builder, at, &[(0.66, 0.46), (0.66, 0.3)]);
            poly(
                builder,
                at,
                &[(0.34, 0.3), (0.42, 0.18), (0.58, 0.18), (0.66, 0.3)],
            );
        }
        Icon::Check => poly(builder, at, &[(0.14, 0.54), (0.38, 0.78), (0.86, 0.22)]),
        Icon::Close => {
            poly(builder, at, &[(0.22, 0.22), (0.78, 0.78)]);
            poly(builder, at, &[(0.78, 0.22), (0.22, 0.78)]);
        }
        Icon::Warning => {
            poly(
                builder,
                at,
                &[(0.5, 0.12), (0.9, 0.86), (0.1, 0.86), (0.5, 0.12)],
            );
            poly(builder, at, &[(0.5, 0.4), (0.5, 0.62)]);
            poly(builder, at, &[(0.5, 0.74), (0.5, 0.75)]);
        }
        Icon::Info => {
            circle(builder, at, 0.5, 0.5, 0.38);
            poly(builder, at, &[(0.5, 0.44), (0.5, 0.7)]);
            poly(builder, at, &[(0.5, 0.3), (0.5, 0.31)]);
        }
        Icon::Search => {
            circle(builder, at, 0.42, 0.42, 0.26);
            poly(builder, at, &[(0.62, 0.62), (0.86, 0.86)]);
        }
        Icon::Home => {
            poly(builder, at, &[(0.1, 0.52), (0.5, 0.14), (0.9, 0.52)]);
            poly(
                builder,
                at,
                &[(0.2, 0.46), (0.2, 0.88), (0.8, 0.88), (0.8, 0.46)],
            );
            poly(
                builder,
                at,
                &[(0.42, 0.88), (0.42, 0.64), (0.58, 0.64), (0.58, 0.88)],
            );
        }
        Icon::Minimize => poly(builder, at, &[(0.24, 0.5), (0.76, 0.5)]),
        Icon::Maximize => {
            poly(
                builder,
                at,
                &[
                    (0.26, 0.26),
                    (0.74, 0.26),
                    (0.74, 0.74),
                    (0.26, 0.74),
                    (0.26, 0.26),
                ],
            );
        }
        Icon::ChevronLeft => poly(builder, at, &[(0.62, 0.22), (0.36, 0.5), (0.62, 0.78)]),
        Icon::ChevronRight => poly(builder, at, &[(0.38, 0.22), (0.64, 0.5), (0.38, 0.78)]),
        Icon::ChevronUp => poly(builder, at, &[(0.22, 0.62), (0.5, 0.36), (0.78, 0.62)]),
        Icon::ChevronDown => poly(builder, at, &[(0.22, 0.38), (0.5, 0.64), (0.78, 0.38)]),
    }
}

fn poly(
    builder: &mut gpui::PathBuilder,
    at: &impl Fn(f32, f32) -> gpui::Point<Pixels>,
    points: &[(f32, f32)],
) {
    if let Some((first, rest)) = points.split_first() {
        builder.move_to(at(first.0, first.1));
        for point in rest {
            builder.line_to(at(point.0, point.1));
        }
    }
}

/// 用折线近似一个圆（12 段），避免依赖额外的路径圆弧 API。
fn circle(
    builder: &mut gpui::PathBuilder,
    at: &impl Fn(f32, f32) -> gpui::Point<Pixels>,
    cx: f32,
    cy: f32,
    radius: f32,
) {
    const SEGMENTS: usize = 16;
    for index in 0..=SEGMENTS {
        let angle = index as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let x = cx + radius * angle.cos();
        let y = cy + radius * angle.sin();
        if index == 0 {
            builder.move_to(at(x, y));
        } else {
            builder.line_to(at(x, y));
        }
    }
}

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

/// 28×28 自绘图标按钮（不依赖 emoji/符号字体）。
pub fn icon_button_kind(kind: Icon, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(sizes::CONTROL_SIZE))
        .rounded(px(sizes::RADIUS_CONTROL))
        .text_color(theme.secondary_text())
        .child(icon(kind, theme.secondary_text(), 16.0))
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
                .child(if checked {
                    icon(Icon::Check, gpui::rgb(0xFFFFFF), 11.0).into_any_element()
                } else {
                    div().into_any_element()
                }),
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

/// 条目类型图标（自绘矢量，报告 §5.2）。
pub fn entry_icon(entry: &lumen_core::EntryMeta) -> Icon {
    if entry.is_dir() {
        return Icon::Folder;
    }
    match lumen_core::preview_kind(entry) {
        lumen_core::PreviewKind::Image => Icon::Image,
        lumen_core::PreviewKind::Text => Icon::File,
        lumen_core::PreviewKind::Unsupported => {
            if lumen_core::looks_like_archive(entry.name()) {
                Icon::Archive
            } else {
                Icon::File
            }
        }
    }
}

/// 条目图标元素（带大小与颜色）。
pub fn entry_icon_element(
    entry: &lumen_core::EntryMeta,
    color: Rgba,
    size: f32,
) -> impl IntoElement {
    icon(entry_icon(entry), color, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_cover_folders_images_archives() {
        let dir = lumen_core::EntryMeta {
            path: "照片".to_string(),
            kind: lumen_core::EntryKind::Directory,
            size: 0,
            compressed_size: None,
            modified_unix: None,
            encrypted: false,
            crc32: None,
        };
        assert_eq!(entry_icon(&dir), Icon::Folder);

        let image = lumen_core::EntryMeta {
            path: "a.jpg".to_string(),
            kind: lumen_core::EntryKind::File,
            ..dir.clone()
        };
        assert_eq!(entry_icon(&image), Icon::Image);

        let archive = lumen_core::EntryMeta {
            path: "b.zip".to_string(),
            kind: lumen_core::EntryKind::File,
            ..dir
        };
        assert_eq!(entry_icon(&archive), Icon::Archive);
    }
}
