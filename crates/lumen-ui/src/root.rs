//! 主窗口视图。
//!
//! 布局顺序与规格 5.1 一致：标题栏 + 命令栏 → 面包屑 → 内容/检查器 → 浮动操作条，
//! 面板（创建 / 解压 / 密码 / 打开）、任务中心、预览、提示条以浮层叠加。
//!
//! 分工：所有规则都在 [`crate::state`]，这里只做两件事——读状态画界面、
//! 把点击/按键翻译成状态变更；耗时操作搬到 `background_executor`，进度回填任务中心。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, px, uniform_list, Context, Div, ExternalPaths, FocusHandle, IntoElement, KeyBinding,
    KeyDownEvent, Render, Window,
};
use lumen_archive::{create_zip, extract_archive, Archive, OpenOptions};
use lumen_core::{
    units, CompressionLevel, EntryMeta, ErrorCode, OverwritePolicy, PurposePreset, SortKey,
    TaskKind, TaskState, ViewMode,
};
use lumen_platform::{env, shell, shortcuts};

use crate::components;
use crate::state::{
    self, AppState, CreateForm, Field, JobOutcome, JobShared, Notice, NoticeKind, OpenForm,
    PasswordForm, Sheet, PREVIEW_LIMIT,
};
use crate::theme::{sizes, Theme, LIGHT};

gpui::actions!(
    lumen,
    [
        ExtractAll,
        PreviewEntry,
        Dismiss,
        OpenSheet,
        NewArchive,
        ToggleInspector,
        ToggleTaskCenter,
        ViewIcons,
        ViewList,
        SelectAllEntries,
        GoUpAction,
        GoBackAction,
        GoForwardAction
    ]
);

/// 进度轮询间隔：约 8 帧更新一次，既不浪费也不卡顿。
const PROGRESS_TICK: Duration = Duration::from_millis(120);

/// 图片预览允许读取的最大字节数（32 MiB）：超过则提示解压后打开。
const IMAGE_PREVIEW_LIMIT: usize = 32 * 1024 * 1024;

/// 主窗口视图。
pub struct LumenApp {
    state: AppState,
    /// 根元素焦点：快捷键（Enter/⌘O…）依赖焦点落在视图内。
    root_focus: FocusHandle,
    /// 图片预览的解码源缓存：`(条目路径 + 字节数, 图像)`，避免每帧重复构造。
    preview_image: Option<(String, Arc<gpui::Image>)>,
    create_name_focus: FocusHandle,
    create_sources_focus: FocusHandle,
    create_dir_focus: FocusHandle,
    extract_dir_focus: FocusHandle,
    extract_password_focus: FocusHandle,
    open_focus: FocusHandle,
}

impl LumenApp {
    /// `initial` 来自命令行参数或文件关联（`lumen <压缩包>`）。
    pub fn new(initial: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        cx.bind_keys(key_bindings());
        let mut app = Self {
            state: AppState::new(),
            root_focus: cx.focus_handle(),
            preview_image: None,
            create_name_focus: cx.focus_handle(),
            create_sources_focus: cx.focus_handle(),
            create_dir_focus: cx.focus_handle(),
            extract_dir_focus: cx.focus_handle(),
            extract_password_focus: cx.focus_handle(),
            open_focus: cx.focus_handle(),
        };
        if let Some(path) = initial {
            // 打开也可能很慢（深路径、.tar.xz 物化），一律放后台，窗口先出来（LS-02/LS-03）。
            app.open_path_in_background(path, cx);
        }
        app
    }

    /// 在后台线程打开压缩包，避免解析过程冻结界面。
    fn open_path_in_background(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.state.close_sheet();
        cx.spawn(async move |this, cx| {
            let for_open = path.clone();
            let task = cx
                .background_executor()
                .spawn(async move { Archive::open(&for_open) });
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.state.apply_open_result(path, result);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    fn focus_for(&self, field: Field) -> &FocusHandle {
        match field {
            Field::CreateName => &self.create_name_focus,
            Field::CreateSources => &self.create_sources_focus,
            Field::CreateDirectory => &self.create_dir_focus,
            Field::ExtractDestination => &self.extract_dir_focus,
            Field::ExtractPassword => &self.extract_password_focus,
            Field::OpenLocation => &self.open_focus,
        }
    }

    fn text_focused(&self, window: &Window) -> bool {
        self.create_name_focus.is_focused(window)
            || self.create_sources_focus.is_focused(window)
            || self.create_dir_focus.is_focused(window)
            || self.extract_dir_focus.is_focused(window)
            || self.extract_password_focus.is_focused(window)
            || self.open_focus.is_focused(window)
    }

    // ---- 标题栏与命令栏 ----

    fn title_bar(&self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let title = self.state.archive_name();
        let has_archive = self.state.has_archive();

        let mut left = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .child(if has_archive { "📦" } else { "🗂" }),
            )
            .child(
                div()
                    .max_w(px(320.0))
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.primary_text())
                    .child(title),
            );
        if self.state.archive_encrypted() {
            left = left.child(div().text_size(px(12.0)).child("🔒"));
        }

        let mut right = div().flex().items_center().gap(px(8.0));
        if has_archive {
            right = right
                .child(components::segment_group(
                    theme,
                    vec![
                        components::segment("图标", self.state.view_mode == ViewMode::Icons, theme)
                            .id("view-icons")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.set_view_mode(ViewMode::Icons);
                                cx.notify();
                            })),
                        components::segment("列表", self.state.view_mode == ViewMode::List, theme)
                            .id("view-list")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.set_view_mode(ViewMode::List);
                                cx.notify();
                            })),
                    ],
                ))
                .child(self.inspector_toggle(theme, cx))
                .child(self.task_button(window, theme, cx));
        } else {
            right = right
                .child(
                    components::secondary_button(
                        format!(
                            "打开…  {}",
                            shortcuts::keycap(shortcuts::ShortcutAction::Open)
                        ),
                        theme,
                    )
                    .id("open-archive")
                    .on_click(cx.listener(|this, _, _, cx| this.begin_open(cx))),
                )
                .child(
                    components::primary_button(
                        format!(
                            "新建…  {}",
                            shortcuts::keycap(shortcuts::ShortcutAction::NewArchive)
                        ),
                        theme,
                    )
                    .id("new-archive")
                    .on_click(cx.listener(|this, _, _, cx| this.begin_new(cx))),
                );
        }

        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(sizes::TITLE_BAR_HEIGHT))
            .px(px(16.0))
            .bg(theme.chrome())
            .child(left)
            .child(right)
    }

    fn inspector_toggle(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let active = self.state.inspector_visible;
        components::toolbar_button("检查器", theme)
            .id("toggle-inspector")
            .when(active, |this| {
                this.bg(theme.accent_soft()).text_color(theme.accent())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.toggle_inspector();
                cx.notify();
            }))
            .into_any_element()
    }

    fn task_button(
        &self,
        _window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let active_count = self.state.tasks.active_count();
        let running = active_count > 0;
        let label = if running {
            format!("任务 {active_count}")
        } else {
            "任务".to_string()
        };
        components::toolbar_button(label, theme)
            .id("task-center")
            .when(running, |this| {
                this.bg(theme.accent_soft()).text_color(theme.accent())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.toggle_task_center();
                cx.notify();
            }))
            .into_any_element()
    }

    // ---- 面包屑 ----

    fn breadcrumb(&self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let crumbs = self.state.crumbs();
        let last_index = crumbs.len().saturating_sub(1);
        let archive_name = self.state.archive_name();
        let _ = window;

        let chips = crumbs.into_iter().enumerate().map(|(index, crumb)| {
            let label = if index == 0 {
                archive_name.clone()
            } else {
                crumb.rsplit('/').next().unwrap_or(&crumb).to_string()
            };
            let target = crumb.clone();
            components::crumb_chip(label, index == last_index, theme)
                .id(("crumb", index))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state.navigate_to(&target);
                    cx.notify();
                }))
        });

        let nav = |id: &'static str, glyph: &'static str, enabled: bool| {
            let mut button = components::icon_button(glyph, theme).id(id);
            if !enabled {
                button = button.opacity(0.3);
            }
            button
        };

        let mut up_button = nav("go-up", "↑", self.state.has_archive());
        if self.state.has_archive() {
            up_button = up_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.go_up();
                cx.notify();
            }));
        }

        let mut back_button = nav("go-back", "‹", self.state.can_go_back());
        if self.state.can_go_back() {
            back_button = back_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.go_back();
                cx.notify();
            }));
        }

        let mut forward_button = nav("go-forward", "›", self.state.can_go_forward());
        if self.state.can_go_forward() {
            forward_button = forward_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.go_forward();
                cx.notify();
            }));
        }

        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(sizes::BREADCRUMB_HEIGHT))
            .px(px(16.0))
            .bg(theme.window())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(back_button)
                    .child(forward_button)
                    .child(up_button),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .children(chips),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.tertiary_text())
                    .child(if self.state.current_dir.is_empty() {
                        "根目录".to_string()
                    } else {
                        self.state.current_dir.clone()
                    }),
            )
    }

    // ---- 内容区 ----

    fn body(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let content = if self.state.error.is_some() {
            self.error_panel(theme, cx).into_any_element()
        } else if !self.state.has_archive() {
            self.empty_state(theme, cx).into_any_element()
        } else {
            match self.state.view_mode {
                ViewMode::Icons => self.icon_grid(theme, cx),
                ViewMode::List => self.list_view(theme, cx).into_any_element(),
            }
        };

        div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .relative()
                    .child(content)
                    .child(
                        div()
                            .absolute()
                            .left(px(sizes::FLOATING_BAR_INSET))
                            .right(px(sizes::FLOATING_BAR_INSET))
                            .bottom(px(sizes::FLOATING_BAR_INSET))
                            .child(self.floating_bar(theme, cx)),
                    ),
            )
            .when(
                self.state.inspector_visible && self.state.has_archive(),
                |this| this.child(self.inspector(theme)),
            )
    }

    fn empty_state(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .gap(px(12.0))
            .p(px(24.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(96.0))
                    .rounded(px(48.0))
                    .bg(theme.accent_soft())
                    .text_size(px(44.0))
                    .child("📦"),
            )
            .child(
                div()
                    .text_size(px(17.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.primary_text())
                    .child("打开一个压缩包开始"),
            )
            .child(
                div()
                    .max_w(px(440.0))
                    .text_center()
                    .text_size(px(13.0))
                    .text_color(theme.secondary_text())
                    .child("支持 ZIP、7Z、TAR、GZ、BZ2、XZ；RAR 与 ISO 在后续版本支持。"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        components::primary_button(
                            format!(
                                "打开压缩包…  {}",
                                shortcuts::keycap(shortcuts::ShortcutAction::Open)
                            ),
                            theme,
                        )
                        .id("empty-open")
                        .on_click(cx.listener(|this, _, _, cx| this.begin_open(cx))),
                    )
                    .child(
                        components::secondary_button(
                            format!(
                                "新建压缩包…  {}",
                                shortcuts::keycap(shortcuts::ShortcutAction::NewArchive)
                            ),
                            theme,
                        )
                        .id("empty-new")
                        .on_click(cx.listener(|this, _, _, cx| this.begin_new(cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.tertiary_text())
                    .child("也可以把压缩包或文件拖到这里"),
            )
    }

    fn error_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(error) = self.state.error.clone() else {
            return div();
        };
        let retry = error.retry.clone();
        let mut retry_button = components::secondary_button("重试", theme).id("error-retry");
        if let Some(path) = retry {
            retry_button = retry_button.on_click(cx.listener(move |this, _, _, cx| {
                this.open_path_in_background(path.clone(), cx);
                cx.notify();
            }));
        } else {
            retry_button = retry_button.opacity(0.4);
        }

        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .gap(px(10.0))
            .p(px(24.0))
            .child(div().text_size(px(34.0)).child("⚠"))
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.primary_text())
                    .child(error.title.clone()),
            )
            .child(
                div()
                    .max_w(px(420.0))
                    .text_size(px(13.0))
                    .text_color(theme.secondary_text())
                    .child(error.detail.clone()),
            )
            .child(
                div()
                    .max_w(px(420.0))
                    .text_size(px(12.0))
                    .text_color(theme.tertiary_text())
                    .child(error.recovery),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(retry_button)
                    .child(
                        components::primary_button("选择其他压缩包…", theme)
                            .id("error-open")
                            .on_click(cx.listener(|this, _, _, cx| this.begin_open(cx))),
                    ),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .text_size(px(11.0))
                    .text_color(theme.tertiary_text())
                    .child(format!("{} · {}", error.code, error.diagnostic)),
            )
    }

    fn icon_grid(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entries = self.state.visible_entries();
        if entries.is_empty() {
            return self.empty_folder(theme).into_any_element();
        }

        let cards = entries.into_iter().enumerate().map(|(index, entry)| {
            let path = entry.path.clone();
            let selected = self.state.selection.contains(&entry.path);
            let is_dir = entry.is_dir();
            let name = entry.name().to_string();
            let mut card = div()
                .id(("card", index))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .w(px(sizes::ICON_CARD_WIDTH))
                .h(px(sizes::ICON_CARD_HEIGHT))
                .p(px(8.0))
                .rounded(px(sizes::RADIUS_CARD))
                .when(selected, |this| {
                    this.bg(theme.accent_soft())
                        .border_1()
                        .border_color(theme.accent())
                })
                .when(!selected, |this| {
                    this.hover(|style| style.bg(theme.fill_hover()))
                })
                .child(
                    div()
                        .text_size(px(sizes::ICON_GLYPH))
                        .child(components::entry_glyph(entry)),
                )
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(px(12.0))
                        .text_color(theme.primary_text())
                        .child(name),
                );

            let click_path = path.clone();
            card = card.on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.handle_entry_click(&click_path, is_dir, event, cx);
            }));
            card
        });

        div()
            .id("icon-grid")
            .size_full()
            .overflow_y_scroll()
            .p(px(sizes::CONTENT_PADDING))
            .child(div().flex().flex_wrap().gap(px(8.0)).children(cards))
            .into_any_element()
    }

    fn list_view(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let count = self.state.visible_entries().len();
        if count == 0 {
            return self.empty_folder(theme);
        }

        let header = div()
            .flex()
            .items_center()
            .h(px(sizes::LIST_HEADER_HEIGHT))
            .px(px(16.0))
            .gap(px(8.0))
            .text_size(px(12.0))
            .text_color(theme.secondary_text())
            .child(div().flex_1().child("名称"))
            .child(
                div()
                    .w(px(96.0))
                    .text_align(gpui::TextAlign::Right)
                    .child("大小"),
            )
            .child(div().w(px(150.0)).child("修改时间"));

        let rows = uniform_list(
            "entry-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let theme = LIGHT;
                let entries: Vec<EntryMeta> = this
                    .state
                    .visible_entries()
                    .into_iter()
                    .skip(range.start)
                    .take(range.end - range.start)
                    .cloned()
                    .collect();
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(offset, entry)| {
                        let index = range.start + offset;
                        let path = entry.path.clone();
                        let selected = this.state.selection.contains(&entry.path);
                        let is_dir = entry.is_dir();
                        let size = if is_dir {
                            "—".to_string()
                        } else {
                            units::format_bytes(entry.size)
                        };
                        let modified = state::modified_label(&entry);
                        div()
                            .id(("row", index))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .w_full()
                            .h(px(sizes::LIST_ROW_HEIGHT))
                            .px(px(16.0))
                            .text_size(px(13.0))
                            .when(selected, |this| this.bg(theme.selection()))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .child(components::entry_glyph(&entry)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(theme.primary_text())
                                    .child(entry.name().to_string()),
                            )
                            .child(
                                div()
                                    .w(px(96.0))
                                    .text_align(gpui::TextAlign::Right)
                                    .text_color(theme.tertiary_text())
                                    .child(size),
                            )
                            .child(
                                div()
                                    .w(px(150.0))
                                    .text_color(theme.tertiary_text())
                                    .child(modified),
                            )
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                this.handle_entry_click(&path, is_dir, event, cx);
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h_full();

        div()
            .flex()
            .flex_col()
            .w_full()
            .size_full()
            .child(header)
            .child(components::separator(theme))
            .child(div().flex_1().min_h(px(0.0)).child(rows))
    }

    fn empty_folder(&self, theme: &Theme) -> Div {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .py(px(64.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.secondary_text())
                    .child("这个文件夹是空的"),
            )
    }

    // ---- 检查器 ----

    fn inspector(&self, theme: &Theme) -> Div {
        let body = match self.state.selected_entries().as_slice() {
            [] => self.inspector_archive(theme),
            [entry] => self.inspector_entry(entry, theme),
            many => self.inspector_selection(many, theme),
        };

        div()
            .flex()
            .flex_col()
            .w(px(sizes::INSPECTOR_WIDTH))
            .h_full()
            .bg(theme.inspector())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(40.0))
                    .px(px(12.0))
                    .bg(theme.accent_soft())
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.accent())
                    .child(match self.state.selected_entries().len() {
                        0 => "压缩包详情".to_string(),
                        1 => "项目详情".to_string(),
                        count => format!("{count} 个项目"),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .id("inspector-body")
                    .overflow_y_scroll()
                    .child(body),
            )
    }

    fn inspector_archive(&self, theme: &Theme) -> Div {
        let Some(archive) = &self.state.archive else {
            return div();
        };
        let info = archive.info();
        let summary = &info.summary;
        let rows = vec![
            components::property_row("格式", info.format.label_zh(), theme),
            // 包级「大小」= 压缩包文件本身；解压后总量单独一行，避免与条目「大小」混淆（QA-019）。
            components::property_row("大小", units::format_bytes(info.file_size), theme),
            components::property_row(
                "解压后",
                units::format_bytes(summary.total_uncompressed),
                theme,
            ),
            components::property_row(
                "项目",
                units::format_count(summary.entry_count as u64),
                theme,
            ),
            components::property_row("加密", if summary.encrypted { "是" } else { "否" }, theme),
            components::property_row("可写状态", "只读", theme),
        ];

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(24.0))
                    .child(div().text_size(px(48.0)).child("📦"))
                    .child(
                        div()
                            .px(px(12.0))
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.primary_text())
                            .child(self.state.archive_name()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.secondary_text())
                            .child(info.format.label_zh()),
                    ),
            )
            .children(rows)
    }

    fn inspector_entry(&self, entry: &EntryMeta, theme: &Theme) -> Div {
        let rows = state::entry_properties(entry);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(20.0))
                    .child(
                        div()
                            .text_size(px(40.0))
                            .child(components::entry_glyph(entry)),
                    )
                    .child(
                        div()
                            .px(px(12.0))
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.primary_text())
                            .child(entry.name().to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.secondary_text())
                            .child(if entry.is_dir() {
                                "文件夹".to_string()
                            } else {
                                state::entry_properties(entry)
                                    .first()
                                    .map(|(_, value)| value.clone())
                                    .unwrap_or_default()
                            }),
                    ),
            )
            .children(
                rows.into_iter()
                    .map(|(label, value)| components::property_row(label, value, theme)),
            )
    }

    fn inspector_selection(&self, entries: &[&EntryMeta], theme: &Theme) -> Div {
        let rows = state::selection_summary(entries);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(20.0))
                    .child(
                        div().flex().gap(px(2.0)).text_size(px(28.0)).children(
                            entries
                                .iter()
                                .take(3)
                                .map(|entry| div().child(components::entry_glyph(entry))),
                        ),
                    )
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(theme.primary_text())
                            .child(format!("{} 个项目", entries.len())),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.secondary_text())
                            .child("多项选择"),
                    ),
            )
            .children(
                rows.into_iter()
                    .map(|(label, value)| components::property_row(label, value, theme)),
            )
    }

    // ---- 浮动操作条 ----

    fn floating_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let label = self.state.primary_action_label();
        let has_archive = self.state.has_archive();
        let status = self.state.status_text();

        let mut extract_button = components::primary_button(
            format!(
                "{label}  {}",
                shortcuts::keycap(shortcuts::ShortcutAction::Extract)
            ),
            theme,
        )
        .id("extract-primary");
        if has_archive {
            extract_button = extract_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.begin_extract();
                cx.notify();
            }));
        } else {
            extract_button = extract_button.opacity(0.5);
        }

        let preview_enabled = self.state.can_preview();
        let mut preview_button = components::toolbar_button(
            format!(
                "预览  {}",
                shortcuts::keycap(shortcuts::ShortcutAction::Preview)
            ),
            theme,
        )
        .id("preview-button");
        if preview_enabled {
            preview_button = preview_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.begin_preview();
                this.load_preview(cx);
                cx.notify();
            }));
        } else {
            preview_button = preview_button.opacity(0.4);
        }

        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(sizes::FLOATING_BAR_HEIGHT))
            .px(px(10.0))
            .rounded(px(sizes::RADIUS_FLOATING))
            .border_1()
            .border_color(theme.line())
            .bg(theme.window())
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(extract_button)
                    .child(preview_button)
                    .child(components::separator(theme).w(px(1.0)).h(px(20.0)))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.tertiary_text())
                            .child("排序"),
                    )
                    .child(components::segment_group(theme, {
                        let mut segments = Vec::new();
                        for (key, label) in [
                            (SortKey::Name, "名称"),
                            (SortKey::Size, "大小"),
                            (SortKey::Modified, "时间"),
                        ] {
                            let marker = match self.state.sort.indicator(key) {
                                Some(true) => " ↑",
                                Some(false) => " ↓",
                                None => "",
                            };
                            let active = self.state.sort.key == key;
                            segments.push(
                                components::toolbar_button(format!("{label}{marker}"), theme)
                                    .id(format!("sort-{label}"))
                                    .px(px(8.0))
                                    .when(active, |this| {
                                        this.bg(theme.accent_soft()).text_color(theme.accent())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.state.apply_sort(key);
                                        cx.notify();
                                    })),
                            );
                        }
                        segments
                    }))
                    .child(
                        components::toolbar_button("目录优先", theme)
                            .id("sort-folders")
                            .px(px(8.0))
                            .when(self.state.sort.folders_first, |this| {
                                this.bg(theme.accent_soft()).text_color(theme.accent())
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.sort = this.state.sort.toggle_folders_first();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.tertiary_text())
                    .child(status),
            )
    }

    // ---- 面板骨架 ----

    fn sheet_overlay(&self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(sheet) = self.state.sheet.clone() else {
            return div();
        };
        let card = match &sheet {
            Sheet::Create(form) => self.create_sheet(form, window, theme, cx),
            Sheet::Extract(form) => self.extract_sheet(form, window, theme, cx),
            Sheet::Password(form) => self.password_sheet(form, window, theme, cx),
            Sheet::Open(form) => self.open_sheet(form, window, theme, cx),
        };

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x1B1A2066))
            .child(card)
    }

    fn sheet_frame(
        &self,
        title: String,
        width: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
        children: Vec<gpui::AnyElement>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .w(px(width))
            .max_h(px(680.0))
            .rounded(px(sizes::RADIUS_SHEET))
            .bg(theme.window())
            .border_1()
            .border_color(theme.line())
            .shadow_lg()
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(52.0))
                    .px(px(20.0))
                    .text_size(px(17.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.primary_text())
                    .child(title)
                    .child(
                        components::icon_button("✕", theme)
                            .id("sheet-close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.close_sheet();
                                cx.notify();
                            })),
                    ),
            )
            .child(components::separator(theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .p(px(20.0))
                    .id("sheet-body")
                    .overflow_y_scroll()
                    .children(children),
            )
    }

    fn field_label(text: &'static str, theme: &Theme) -> Div {
        div()
            .w_full()
            .text_size(px(12.0))
            .text_color(theme.secondary_text())
            .child(text)
    }

    fn text_input(
        &self,
        id: &'static str,
        field: Field,
        placeholder: &'static str,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let value = self.state.field_text(field).unwrap_or("").to_string();
        let handle = self.focus_for(field).clone();
        let focused = handle.is_focused(window);

        div()
            .flex()
            .items_center()
            .w_full()
            .h(px(32.0))
            .px(px(10.0))
            .rounded(px(sizes::RADIUS_CONTROL))
            .border_1()
            .border_color(if focused {
                theme.accent()
            } else {
                theme.line_strong()
            })
            .bg(theme.window())
            .text_size(px(13.0))
            .text_color(theme.primary_text())
            .id(id)
            .track_focus(&handle)
            // 鼠标按下就切焦点：`on_click` 在 mouse up 才触发，容易被拖动/滚动打断（QA-015）。
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    let handle = this.focus_for(field).clone();
                    window.focus(&handle, cx);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let handle = this.focus_for(field).clone();
                window.focus(&handle, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_field_key(field, event, window, cx);
            }))
            .child(if value.is_empty() {
                div().text_color(theme.tertiary_text()).child(placeholder)
            } else {
                div().flex_1().truncate().child(value)
            })
            .into_any_element()
    }

    fn on_field_key(
        &mut self,
        field: Field,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "backspace" => {
                self.state.edit_backspace(field);
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                // 面板内 Enter 直接提交（QA-016）。
                cx.stop_propagation();
                self.confirm_sheet(cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.state.close_sheet();
                cx.notify();
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                let plain = !modifiers.control && !modifiers.platform && !modifiers.alt;
                if plain {
                    if let Some(text) = &event.keystroke.key_char {
                        cx.stop_propagation();
                        self.state.edit_insert(field, text);
                        cx.notify();
                    }
                }
            }
        }
    }

    // ---- 创建压缩包 ----

    fn create_sheet(
        &self,
        form: &CreateForm,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut children: Vec<gpui::AnyElement> = vec![
            div()
                .flex()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(px(6.0))
                        .child(Self::field_label("名称", theme))
                        .child(self.text_input(
                            "create-name",
                            Field::CreateName,
                            "照片集",
                            window,
                            theme,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(px(6.0))
                        .child(Self::field_label("存储位置", theme))
                        .child(self.text_input(
                            "create-dir",
                            Field::CreateDirectory,
                            "下载",
                            window,
                            theme,
                            cx,
                        )),
                )
                .into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(Self::field_label(
                    "要压缩的内容（多个路径用 ; 分隔）",
                    theme,
                ))
                .child(self.text_input(
                    "create-sources",
                    Field::CreateSources,
                    "拖入文件/文件夹，或粘贴路径",
                    window,
                    theme,
                    cx,
                ))
                .into_any_element(),
        ];

        if let Some(error) = &form.source_error {
            push_child(
                &mut children,
                div()
                    .text_size(px(11.0))
                    .text_color(theme.danger())
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &form.name_notice {
            push_child(
                &mut children,
                div()
                    .text_size(px(11.0))
                    .text_color(theme.warning())
                    .child(notice.clone()),
            );
        }

        push_child(
            &mut children,
            div()
                .text_size(px(12.0))
                .text_color(theme.secondary_text())
                .child("这个压缩包将用于什么？"),
        );

        let mut cards = Vec::new();
        for preset in PurposePreset::ALL {
            let selected = form.purpose == preset;
            cards.push(
                div()
                    .id(format!("preset-{}", preset.label_zh()))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.0))
                    .w(px(112.0))
                    .h(px(92.0))
                    .p(px(10.0))
                    .rounded(px(sizes::RADIUS_CARD))
                    .border_1()
                    .border_color(if selected {
                        theme.accent()
                    } else {
                        theme.line()
                    })
                    .when(selected, |this| this.bg(theme.accent_soft()))
                    .child(div().text_size(px(16.0)).child(match preset {
                        PurposePreset::Share => "👥",
                        PurposePreset::Windows => "🪟",
                        PurposePreset::Smallest => "📦",
                    }))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(if selected {
                                theme.accent()
                            } else {
                                theme.primary_text()
                            })
                            .child(preset.label_zh()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.tertiary_text())
                            .child(preset.description_zh()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.state.create_form_mut() {
                            form.apply_purpose(preset);
                        }
                        cx.notify();
                    })),
            );
        }
        push_child(&mut children, div().flex().gap(px(8.0)).children(cards));

        // 压缩设置 + 概览
        let mut levels = Vec::new();
        for level in [
            CompressionLevel::Fast,
            CompressionLevel::Balanced,
            CompressionLevel::Smallest,
        ] {
            let selected = form.level == level;
            levels.push(
                components::segment(level.label_zh(), selected, theme)
                    .id(format!("level-{}", level.label_zh()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.state.create_form_mut() {
                            form.level = level;
                        }
                        cx.notify();
                    })),
            );
        }

        let overview = form.overview();
        push_child(
            &mut children,
            div()
                .flex()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(px(8.0))
                        .p(px(12.0))
                        .rounded(px(sizes::RADIUS_CARD))
                        .border_1()
                        .border_color(theme.line())
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.secondary_text())
                                .child("压缩设置"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.secondary_text())
                                        .child("压缩格式"),
                                )
                                .child(components::badge("ZIP", theme))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.tertiary_text())
                                        .child("7Z / TAR 后续版本支持"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(components::segment_group(theme, levels)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(px(4.0))
                        .p(px(12.0))
                        .rounded(px(sizes::RADIUS_CARD))
                        .border_1()
                        .border_color(theme.line())
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.secondary_text())
                                .child("压缩包概览"),
                        )
                        .children(
                            overview.into_iter().map(|(label, value)| {
                                components::property_row(label, value, theme)
                            }),
                        ),
                ),
        );

        let advanced_glyph = if form.advanced_open { "⌄" } else { "›" };
        push_child(
            &mut children,
            div()
                .id("advanced-toggle")
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(12.0))
                .text_color(theme.secondary_text())
                .child(format!("{advanced_glyph} 高级选项"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = this.state.create_form_mut() {
                        form.advanced_open = !form.advanced_open;
                    }
                    cx.notify();
                })),
        );
        if form.advanced_open {
            let clean = form.clean_macos;
            push_child(
                &mut children,
                components::checkbox_row(
                    "清理 macOS 辅助文件（__MACOSX、.DS_Store）",
                    clean,
                    theme,
                )
                .id("clean-macos")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = this.state.create_form_mut() {
                        form.clean_macos = !form.clean_macos;
                    }
                    cx.notify();
                })),
            );
        }

        if let Some(error) = &form.error {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.danger())
                    .child(error.clone()),
            );
        }
        if form.conflict {
            push_child(
                &mut children,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        components::secondary_button("替换", theme)
                            .id("conflict-replace")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_create_conflict(OverwritePolicy::Replace, cx);
                            })),
                    )
                    .child(
                        components::primary_button("保留两者", theme)
                            .id("conflict-keep")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_create_conflict(OverwritePolicy::KeepBoth, cx);
                            })),
                    ),
            );
        }

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    components::secondary_button("取消", theme)
                        .id("create-cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.close_sheet();
                            cx.notify();
                        })),
                )
                .child(
                    components::primary_button("创建压缩包", theme)
                        .id("create-confirm")
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_sheet(cx))),
                ),
        );

        self.sheet_frame(
            "📦 创建压缩包".to_string(),
            sizes::SHEET_CREATE_WIDTH,
            theme,
            cx,
            children,
        )
    }

    // ---- 解压选项 ----

    /// 解压前的安全提示：体积超上限或膨胀比异常时先说明（LS-04）。
    fn extract_size_warning(&self, form: &state::ExtractForm, bytes: u64) -> Option<String> {
        let archive = self.state.archive.as_ref()?;
        let archive_bytes = std::fs::metadata(archive.path())
            .map(|meta| meta.len())
            .unwrap_or(0);
        let limit = form.to_options().total_limit(archive_bytes);
        if bytes > limit {
            return Some(format!(
                "内容约 {}，超过本次允许的 {}（压缩包的 200 倍或 32 GiB 上限）；继续会被拒绝。",
                units::format_bytes(bytes),
                units::format_bytes(limit)
            ));
        }
        // 未超上限但膨胀比异常（压缩炸弹的典型特征）：提醒用户确认来源。
        let ratio = bytes / archive_bytes.max(1);
        if ratio > 100 {
            return Some(format!(
                "内容体积约为压缩包的 {ratio} 倍，可能是一次「压缩炸弹」，请确认来源后再解压。"
            ));
        }
        None
    }

    fn extract_sheet(
        &self,
        form: &state::ExtractForm,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let archive_name = self.state.archive_name();
        let (count, bytes) = match &form.only {
            Some(only) if !only.is_empty() => {
                let selected = self.state.selected_entries();
                let bytes: u64 = selected.iter().map(|entry| entry.size).sum();
                (selected.len(), bytes)
            }
            _ => self
                .state
                .archive
                .as_ref()
                .map(|archive| {
                    (
                        archive.info().summary.entry_count,
                        archive.info().summary.total_uncompressed,
                    )
                })
                .unwrap_or((0, 0)),
        };

        let mut children: Vec<gpui::AnyElement> = vec![
            div()
                .text_size(px(14.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.primary_text())
                .child(form.title(&archive_name))
                .into_any_element(),
            div()
                .text_size(px(12.0))
                .text_color(theme.secondary_text())
                .child(format!(
                    "{} 个项目 · {}",
                    units::format_count(count as u64),
                    units::format_bytes(bytes)
                ))
                .into_any_element(),
            Self::field_label("解压到", theme).into_any_element(),
        ];

        // 解压前的安全提示（LS-04）：内容超过本次允许的体积上限时先说明后果。
        if let Some(warning) = self.extract_size_warning(form, bytes) {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.danger())
                    .child(warning),
            );
        }

        let archive_dir = self
            .state
            .archive
            .as_ref()
            .and_then(|archive| archive.path().parent().map(|path| path.to_path_buf()));
        let locations = env::quick_locations(archive_dir.as_deref());
        let mut chips = Vec::new();
        for location in locations.into_iter().take(4) {
            let path = location.path.clone();
            chips.push(
                components::toolbar_button(location.label, theme)
                    .id(format!("extract-loc-{}", path.display()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.state.extract_form_mut() {
                            form.destination = path.clone();
                            form.destination_input = path.display().to_string();
                        }
                        cx.notify();
                    })),
            );
        }
        push_child(
            &mut children,
            div().flex().flex_wrap().gap(px(6.0)).children(chips),
        );
        push_child(
            &mut children,
            self.text_input(
                "extract-dir",
                Field::ExtractDestination,
                "目标文件夹",
                window,
                theme,
                cx,
            ),
        );

        let smart_subfolder = form.create_subfolder;
        push_child(
            &mut children,
            components::checkbox_row("解压到同名文件夹", smart_subfolder, theme)
                .id("extract-subfolder")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = this.state.extract_form_mut() {
                        form.create_subfolder = !form.create_subfolder;
                    }
                    cx.notify();
                })),
        );

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.secondary_text())
                        .child("遇到同名文件"),
                )
                .children(
                    [
                        (OverwritePolicy::Ask, "询问"),
                        (OverwritePolicy::Replace, "替换"),
                        (OverwritePolicy::KeepBoth, "保留两者"),
                        (OverwritePolicy::Skip, "跳过"),
                    ]
                    .into_iter()
                    .map(|(policy, label)| {
                        components::segment(label, form.overwrite == policy, theme)
                            .id(format!("overwrite-{label}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(form) = this.state.extract_form_mut() {
                                    form.overwrite = policy;
                                }
                                cx.notify();
                            }))
                    }),
                ),
        );
        // 固定预留说明行的高：切换策略时文案出现/消失不会让面板高度跳动（QA-023）。
        push_child(
            &mut children,
            div()
                .h(px(16.0))
                .text_size(px(11.0))
                .text_color(theme.tertiary_text())
                .child(if form.overwrite == OverwritePolicy::Ask {
                    "选择「询问」时，若目标已存在同名项目，会先提示你选择处理方式。"
                } else {
                    ""
                }),
        );

        let open_when_done = form.open_when_done;
        push_child(
            &mut children,
            components::checkbox_row("完成后打开文件夹", open_when_done, theme)
                .id("extract-open")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = this.state.extract_form_mut() {
                        form.open_when_done = !form.open_when_done;
                    }
                    cx.notify();
                })),
        );

        if form.needs_password {
            push_child(&mut children, Self::field_label("密码", theme));
            push_child(
                &mut children,
                self.text_input(
                    "extract-password",
                    Field::ExtractPassword,
                    "此压缩包已加密，请输入密码",
                    window,
                    theme,
                    cx,
                ),
            );
        }

        if let Some(error) = &form.error {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.danger())
                    .child(error.clone()),
            );
        }

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    components::secondary_button("取消", theme)
                        .id("extract-cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.close_sheet();
                            cx.notify();
                        })),
                )
                .child(
                    components::primary_button("解压", theme)
                        .id("extract-confirm")
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_sheet(cx))),
                ),
        );

        self.sheet_frame(
            "🗜 解压".to_string(),
            sizes::SHEET_EXTRACT_WIDTH,
            theme,
            cx,
            children,
        )
    }

    // ---- 密码 ----

    fn password_sheet(
        &self,
        form: &PasswordForm,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut children: Vec<gpui::AnyElement> = vec![
            div()
                .text_size(px(13.0))
                .text_color(theme.secondary_text())
                .child(format!(
                    "“{}”需要密码才能打开。",
                    form.path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ))
                .into_any_element(),
            self.text_input(
                "password-input",
                Field::ExtractPassword,
                "密码",
                window,
                theme,
                cx,
            ),
        ];
        if let Some(error) = &form.error {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.danger())
                    .child(error.clone()),
            );
        }
        if let Some(hint) = form.hint() {
            push_child(
                &mut children,
                div()
                    .text_size(px(11.0))
                    .text_color(theme.warning())
                    .child(hint),
            );
        }
        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    components::secondary_button("取消", theme)
                        .id("password-cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.close_sheet();
                            cx.notify();
                        })),
                )
                .child(
                    components::primary_button("打开", theme)
                        .id("password-confirm")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_password(cx);
                        })),
                ),
        );

        self.sheet_frame(
            "🔒 此压缩包已加密".to_string(),
            sizes::SHEET_PASSWORD_WIDTH,
            theme,
            cx,
            children,
        )
    }

    // ---- 打开压缩包 ----

    fn open_sheet(
        &self,
        form: &OpenForm,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut children: Vec<gpui::AnyElement> = vec![
            Self::field_label("位置（文件夹或压缩包路径）", theme).into_any_element(),
            self.text_input(
                "open-path",
                Field::OpenLocation,
                "输入文件夹或压缩包路径",
                window,
                theme,
                cx,
            ),
        ];

        let mut chips = Vec::new();
        for location in env::quick_locations(None).into_iter().take(4) {
            let path = location.path.clone();
            chips.push(
                components::toolbar_button(location.label, theme)
                    .id(format!("open-loc-{}", path.display()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_open_directory(path.clone(), cx);
                    })),
            );
        }
        push_child(
            &mut children,
            div().flex().flex_wrap().gap(px(6.0)).children(chips),
        );

        if let Some(error) = &form.error {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.danger())
                    .child(error.clone()),
            );
        }

        let mut candidates = Vec::new();
        for path in form.candidates.iter().take(12) {
            let target = path.clone();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            candidates.push(
                div()
                    .id(format!("candidate-{name}"))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .text_size(px(13.0))
                    .text_color(theme.primary_text())
                    .child(div().child("📦"))
                    .child(div().flex_1().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(target.clone(), cx);
                    })),
            );
        }
        push_child(
            &mut children,
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_h(px(240.0))
                .id("open-candidates")
                .overflow_y_scroll()
                .gap(px(2.0))
                .children(candidates),
        );
        if form.candidates.is_empty() {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.tertiary_text())
                    .child("这个文件夹里没有压缩包；可直接粘贴完整路径。"),
            );
        }

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    components::secondary_button("取消", theme)
                        .id("open-cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.close_sheet();
                            cx.notify();
                        })),
                )
                .child(
                    components::primary_button("打开", theme)
                        .id("open-confirm")
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_sheet(cx))),
                ),
        );

        self.sheet_frame(
            "📂 打开压缩包".to_string(),
            sizes::SHEET_OPEN_WIDTH,
            theme,
            cx,
            children,
        )
    }

    // ---- 任务中心 ----

    fn task_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mut rows = Vec::new();
        for item in self.state.tasks.items.iter().rev() {
            let id = item.id;
            let active = item.state.is_active();
            let fraction = item.progress.fraction();
            let progress_text = self.state.task_progress_text(id);
            let message = item.message.clone();
            let subtitle = item.subtitle.clone();

            let mut row = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .py(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(13.0))
                                .text_color(theme.primary_text())
                                .child(match item.state {
                                    TaskState::Done => "✓",
                                    TaskState::Failed(_) => "✕",
                                    TaskState::Cancelled => "—",
                                    _ => "◔",
                                })
                                .child(item.title.clone()),
                        )
                        .child(if active {
                            components::icon_button("✕", theme)
                                .id(("cancel", id.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(item) = this.state.tasks.item(id) {
                                        item.cancel.cancel();
                                        let text = "正在取消…".to_string();
                                        if let Some(item) = this.state.tasks.item_mut(id) {
                                            item.message = Some(text);
                                        }
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        } else {
                            div().into_any_element()
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.secondary_text())
                        .truncate()
                        .child(subtitle),
                );

            if active {
                row = row.child(components::progress_bar(fraction, theme)).child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.tertiary_text())
                        .child(progress_text),
                );
            }
            if let Some(message) = message {
                row = row.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if matches!(item.state, TaskState::Failed(_)) {
                            theme.danger()
                        } else {
                            theme.secondary_text()
                        })
                        .child(message),
                );
            }
            rows.push(row);
        }

        if rows.is_empty() {
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .py(px(24.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.secondary_text())
                            .child("暂无任务"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.tertiary_text())
                            .child("压缩和解压任务会显示在这里"),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .w(px(sizes::TASK_PANEL_WIDTH))
            .max_h(px(420.0))
            .rounded(px(sizes::RADIUS_SHEET))
            .border_1()
            .border_color(theme.line())
            .bg(theme.window())
            .shadow_lg()
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(40.0))
                    .px(px(12.0))
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.primary_text())
                    .child(self.state.tasks.header())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                components::toolbar_button("清除已完成", theme)
                                    .id("clear-tasks")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.tasks.clear_finished();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                components::icon_button("✕", theme)
                                    .id("hide-tasks")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.tasks.visible = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(components::separator(theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(12.0))
                    .id("task-rows")
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    // ---- 提示条与预览 ----

    fn toast(&self, notice: &Notice, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let (glyph, color) = match notice.kind {
            NoticeKind::Info => ("ℹ", theme.secondary_text()),
            NoticeKind::Success => ("✓", theme.success()),
            NoticeKind::Danger => ("⚠", theme.danger()),
        };
        let reveal = notice.reveal.clone();

        let mut card = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .w(px(sizes::TOAST_WIDTH))
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(sizes::RADIUS_CARD))
            .border_1()
            .border_color(theme.line())
            .bg(theme.window())
            .shadow_lg()
            .child(div().text_color(color).child(glyph))
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.0))
                    .text_color(theme.primary_text())
                    .child(notice.text.clone()),
            )
            .child(
                components::icon_button("✕", theme)
                    .id("toast-close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.notice = None;
                        cx.notify();
                    })),
            );

        if let Some(path) = reveal {
            card = card.child(
                components::toolbar_button(shell::reveal_label(), theme)
                    .id("toast-reveal")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(error) = shell::reveal_in_file_manager(&path) {
                            this.state.notice = Some(Notice::danger(error.detail().to_string()));
                        }
                        cx.notify();
                    })),
            );
        }

        card
    }

    fn preview_overlay(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(preview) = self.state.preview.clone() else {
            return div();
        };

        let body = if let Some(error) = &preview.error {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme.danger())
                .child(error.clone())
                .into_any_element()
        } else if let Some(text) = &preview.text {
            div()
                .flex()
                .flex_1()
                .min_h(px(0.0))
                .id("preview-body")
                .overflow_y_scroll()
                .p(px(16.0))
                .text_size(px(12.0))
                .text_color(theme.primary_text())
                .child(text.clone())
                .into_any_element()
        } else {
            match preview.kind {
                lumen_core::PreviewKind::Text => div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme.tertiary_text())
                    .child("正在读取…")
                    .into_any_element(),
                lumen_core::PreviewKind::Image => match self.preview_image_source(&preview) {
                    Some(image) => div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .items_center()
                        .justify_center()
                        .p(px(16.0))
                        .child(
                            gpui::img(image)
                                .w(px(720.0))
                                .h(px(520.0))
                                .max_w(gpui::relative(1.0))
                                .max_h(gpui::relative(1.0)),
                        )
                        .into_any_element(),
                    None => div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(div().text_size(px(48.0)).child("🖼"))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.secondary_text())
                                .child(if preview.image_bytes.is_some() {
                                    "此图片格式暂不支持预览，可解压后用系统看图工具打开"
                                } else {
                                    "正在读取…"
                                }),
                        )
                        .into_any_element(),
                },
                _ => div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(div().text_size(px(48.0)).child("🖼"))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.secondary_text())
                            .child("无法预览此文件，可解压后打开"),
                    )
                    .into_any_element(),
            }
        };

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000059))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(800.0))
                    .h(px(620.0))
                    .max_w(gpui::relative(0.9))
                    .max_h(gpui::relative(0.9))
                    .rounded(px(sizes::RADIUS_SHEET))
                    .bg(theme.window())
                    .shadow_lg()
                    .occlude()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(44.0))
                            .px(px(16.0))
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.primary_text())
                            .child(preview.title.clone())
                            .child(
                                components::icon_button("✕", theme)
                                    .id("preview-close")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.close_preview();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(components::separator(theme))
                    .child(body),
            )
    }

    // ---- 交互 ----

    fn handle_entry_click(
        &mut self,
        path: &str,
        is_dir: bool,
        event: &gpui::ClickEvent,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.state.select_range_to(path);
        } else if modifiers.control || modifiers.platform {
            self.state.toggle_selection(path);
        } else {
            self.state.select_only(path);
        }

        if event.click_count() >= 2 {
            if is_dir {
                self.state.enter_dir(path);
            } else {
                self.state.begin_preview();
                self.load_preview(cx);
            }
        }
        cx.notify();
    }

    fn begin_open(&mut self, cx: &mut Context<Self>) {
        let start = if self.state.has_archive() {
            self.state
                .archive
                .as_ref()
                .and_then(|archive| archive.path().parent().map(|path| path.to_path_buf()))
        } else {
            None
        }
        .or_else(|| self.state.last_create_dir.clone())
        .unwrap_or_else(env::downloads_dir);

        self.state.begin_open(start.clone());
        if let Some(form) = self.state.open_form_mut() {
            form.input = start.display().to_string();
            form.candidates = env::list_archives(&start, 50);
        }
        cx.notify();
    }

    fn begin_new(&mut self, cx: &mut Context<Self>) {
        let default_dir = self
            .state
            .last_create_dir
            .clone()
            .unwrap_or_else(env::default_create_dir);
        self.state.begin_create(Vec::new(), default_dir);
        cx.notify();
    }

    fn apply_open_directory(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(form) = self.state.open_form_mut() {
            form.input = path.display().to_string();
            form.directory = path.clone();
            form.candidates = env::list_archives(&path, 50);
            form.error = None;
        }
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_path_in_background(path, cx);
    }

    fn confirm_password(&mut self, cx: &mut Context<Self>) {
        // 取走输入而不是克隆；面板保持打开，密码错误时才能计数并提示。
        let Some((path, password)) = self.state.take_password_input() else {
            return;
        };
        self.state.open_with_password(path, password);
        cx.notify();
    }

    /// 面板上的「确认」按钮与回车共用的入口。
    fn confirm_sheet(&mut self, cx: &mut Context<Self>) {
        match self.state.sheet.clone() {
            Some(Sheet::Create(_)) => {
                if let Some(options) = self.state.confirm_create() {
                    self.start_create_job(options, cx);
                }
                cx.notify();
            }
            Some(Sheet::Extract(_)) => {
                let open_when_done = self
                    .state
                    .extract_form_mut()
                    .map(|form| form.open_when_done)
                    .unwrap_or(false);
                if let Some((options, password)) = self.state.confirm_extract() {
                    self.start_extract_job(options, password, open_when_done, cx);
                }
                cx.notify();
            }
            Some(Sheet::Password(_)) => self.confirm_password(cx),
            Some(Sheet::Open(_)) => {
                let input = self
                    .state
                    .open_form_mut()
                    .map(|form| form.input.trim().to_string())
                    .unwrap_or_default();
                let path = PathBuf::from(&input);
                if path.is_file() {
                    self.open_path(path, cx);
                } else if path.is_dir() {
                    self.apply_open_directory(path, cx);
                } else if let Some(form) = self.state.open_form_mut() {
                    form.error = Some(format!("找不到“{input}”。"));
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn resolve_create_conflict(&mut self, policy: OverwritePolicy, cx: &mut Context<Self>) {
        if let Some(options) = self.state.resolve_create_conflict(policy) {
            self.start_create_job(options, cx);
        }
        cx.notify();
    }

    // ---- 后台任务 ----

    fn start_extract_job(
        &mut self,
        options: lumen_archive::ExtractOptions,
        password: String,
        open_when_done: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(archive) = &self.state.archive else {
            return;
        };
        let path = archive.path().to_path_buf();
        let name = self.state.archive_name();
        let destination = options.destination.display().to_string();
        // 与执行层用同一份解析逻辑，避免界面显示的路径和真实落盘根不一致（LS-01）。
        let target = lumen_archive::resolve_destination(&path, &options)
            .map(|resolved| resolved.display().to_string())
            .unwrap_or_else(|_| destination.clone());

        let (id, cancel, shared) = self.state.begin_task(
            TaskKind::Extract,
            format!("解压 {name}"),
            format!("到 {target}"),
        );

        let shared_bg = shared.clone();
        let sink = {
            let shared = shared_bg.clone();
            move |progress: lumen_core::TaskProgress| {
                if let Ok(mut guard) = shared.lock() {
                    guard.progress = progress;
                }
            }
        };

        cx.background_executor()
            .spawn(async move {
                let outcome = (|| {
                    // 密码直接交给 Archive（打开后由 Drop 清零），不再多留一份副本（LS-09）。
                    let mut archive = if password.trim().is_empty() {
                        Archive::open(&path)?
                    } else {
                        Archive::open_with(&path, OpenOptions::with_password(password))?
                    };
                    extract_archive(&mut archive, &options, &sink, &cancel)
                })();
                if let Ok(mut guard) = shared_bg.lock() {
                    guard.result = Some(JobOutcome::Extracted(outcome));
                    guard.finished = true;
                }
            })
            .detach();

        self.poll_job(
            id,
            shared,
            open_when_done.then_some(PathBuf::from(target)),
            cx,
        );
    }

    fn start_create_job(
        &mut self,
        options: lumen_archive::CreateZipOptions,
        cx: &mut Context<Self>,
    ) {
        let name = options
            .destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let directory = options
            .destination
            .parent()
            .map(|path| path.display().to_string())
            .unwrap_or_default();

        let (id, cancel, shared) = self.state.begin_task(
            TaskKind::Create,
            format!("创建 {name}"),
            format!("到 {directory}"),
        );

        let shared_bg = shared.clone();
        let sink = {
            let shared = shared_bg.clone();
            move |progress: lumen_core::TaskProgress| {
                if let Ok(mut guard) = shared.lock() {
                    guard.progress = progress;
                }
            }
        };

        cx.background_executor()
            .spawn(async move {
                let outcome = create_zip(&options, &sink, &cancel);
                if let Ok(mut guard) = shared_bg.lock() {
                    guard.result = Some(JobOutcome::Created(outcome));
                    guard.finished = true;
                }
            })
            .detach();

        self.poll_job(id, shared, None, cx);
    }

    /// 轮询后台任务的进度，结束后把结论写回状态。
    fn poll_job(
        &mut self,
        id: lumen_core::TaskId,
        shared: Arc<Mutex<JobShared>>,
        reveal_when_done: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                let (progress, finished) = {
                    let guard = match shared.lock() {
                        Ok(guard) => guard,
                        Err(_) => break,
                    };
                    (guard.progress.clone(), guard.finished)
                };

                let still_alive = this
                    .update(cx, |this, cx| {
                        this.state.apply_job_progress(id, progress);
                        cx.notify();
                    })
                    .is_ok();
                if !still_alive || finished {
                    break;
                }
                cx.background_executor().timer(PROGRESS_TICK).await;
            }

            let outcome = {
                let mut guard = match shared.lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
                guard.result.take()
            };
            let Some(outcome) = outcome else {
                return;
            };

            this.update(cx, |this, cx| {
                // 只有勾选「完成后打开文件夹」才自动打开，避免打断用户。
                let open_target = reveal_when_done.clone();
                // 需要在面板上继续处理的情况：缺密码、目标已有同名项目（询问策略）。
                let retry = match &outcome {
                    JobOutcome::Extracted(Err(error))
                        if error.code() == ErrorCode::OpenPasswordRequired =>
                    {
                        Some((true, "密码不正确，请重试。".to_string()))
                    }
                    JobOutcome::Extracted(Err(error))
                        if error.code() == ErrorCode::ExtractConflict =>
                    {
                        Some((false, error.detail().to_string()))
                    }
                    _ => None,
                };
                this.state.finish_job(id, outcome);
                if let Some((needs_password, message)) = retry {
                    this.state.begin_extract();
                    if let Some(form) = this.state.extract_form_mut() {
                        form.needs_password |= needs_password;
                        form.error = Some(message);
                    }
                }
                if let Some(target) = open_target {
                    if this
                        .state
                        .notice
                        .as_ref()
                        .map(|notice| notice.kind == NoticeKind::Success)
                        .unwrap_or(false)
                    {
                        let _ = shell::open_path(&target);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 图片预览的解码源：按「条目 + 字节数」缓存，避免每帧重建 `gpui::Image`。
    fn preview_image_source(
        &mut self,
        preview: &crate::state::PreviewState,
    ) -> Option<Arc<gpui::Image>> {
        let bytes = preview.image_bytes.as_ref()?;
        let key = format!("{}:{}", preview.entry_path, bytes.len());
        if let Some((cached_key, image)) = &self.preview_image {
            if cached_key == &key {
                return Some(image.clone());
            }
        }
        let format = image_format_for(&preview.title)?;
        static NEXT_IMAGE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_IMAGE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let image = Arc::new(gpui::Image {
            format,
            bytes: bytes.clone(),
            id,
        });
        self.preview_image = Some((key, image.clone()));
        Some(image)
    }

    /// 读取选中条目的预览内容（文本最多 2 MB，图片最多 [`IMAGE_PREVIEW_LIMIT`]）。
    fn load_preview(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.state.preview.clone() else {
            return;
        };
        let is_image = preview.kind == lumen_core::PreviewKind::Image;
        if is_image {
            if preview.image_bytes.is_some() || preview.error.is_some() {
                return;
            }
        } else if preview.kind != lumen_core::PreviewKind::Text || preview.text.is_some() {
            return;
        }
        let Some(archive) = &self.state.archive else {
            return;
        };
        let archive_path = archive.path().to_path_buf();
        let entry_path = preview.entry_path.clone();
        let entry_for_task = entry_path.clone();

        if is_image {
            // 图片解码交给 gpui 的图片管线，这里只负责把原始字节读出来。
            let task = cx.background_executor().spawn(async move {
                let outcome = Archive::open(&archive_path).and_then(|mut archive| {
                    archive
                        .read_preview(&entry_path, IMAGE_PREVIEW_LIMIT)
                        .map(|data| data.bytes)
                });
                match outcome {
                    Ok(bytes) => (entry_for_task, Some(bytes), None),
                    Err(error) => (
                        entry_for_task,
                        None,
                        Some(format!("{}：{}", error.code().title(), error.detail())),
                    ),
                }
            });
            cx.spawn(async move |this, cx| {
                let (entry_path, bytes, error) = task.await;
                this.update(cx, |this, cx| {
                    this.state.apply_preview_image(&entry_path, bytes, error);
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }

        let task = cx.background_executor().spawn(async move {
            let mut archive = match Archive::open(&archive_path) {
                Ok(archive) => archive,
                Err(error) => {
                    return (
                        entry_for_task,
                        None,
                        false,
                        Some(error.detail().to_string()),
                    )
                }
            };
            match archive.read_preview(&entry_path, PREVIEW_LIMIT) {
                Ok(data) => {
                    let text = String::from_utf8_lossy(&data.bytes).into_owned();
                    (entry_for_task, Some(text), data.truncated, None)
                }
                Err(error) => (
                    entry_for_task,
                    None,
                    false,
                    Some(format!("{}：{}", error.code().title(), error.detail())),
                ),
            }
        });

        cx.spawn(async move |this, cx| {
            let (entry_path, text, truncated, error) = task.await;
            this.update(cx, |this, cx| {
                this.state
                    .apply_preview(&entry_path, text, truncated, error);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- 快捷键处理 ----

    fn on_extract_action(&mut self, _: &ExtractAll, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_focused(window) {
            return;
        }
        self.state.begin_extract();
        cx.notify();
    }

    /// 根视图按键：Enter 在面板内提交、在列表里打开「全部解压」；空格预览（BR-08）。
    ///
    /// 不走 `KeyBinding`，否则会抢在输入框的 `on_key_down` 之前把 Enter/空格吞掉（QA-016）。
    fn on_root_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => {
                if self.state.sheet.is_some() {
                    if !self.text_focused(window) {
                        self.confirm_sheet(cx);
                    }
                } else if self.state.has_archive() {
                    self.on_extract_action(&ExtractAll, window, cx);
                }
            }
            "space" if self.state.sheet.is_none() && !self.text_focused(window) => {
                self.on_preview_action(&PreviewEntry, window, cx);
            }
            _ => {}
        }
    }

    fn on_preview_action(&mut self, _: &PreviewEntry, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_focused(window) {
            return;
        }
        if self.state.preview.is_some() {
            self.state.close_preview();
        } else if self.state.can_preview() {
            self.state.begin_preview();
            self.load_preview(cx);
        }
        cx.notify();
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.sheet.is_some() {
            self.state.close_sheet();
        } else if self.state.preview.is_some() {
            self.state.close_preview();
        } else if self.text_focused(window) {
            return;
        } else {
            self.state.clear_selection();
        }
        cx.notify();
    }

    fn on_open_action(&mut self, _: &OpenSheet, _: &mut Window, cx: &mut Context<Self>) {
        self.begin_open(cx);
    }

    fn on_new_action(&mut self, _: &NewArchive, _: &mut Window, cx: &mut Context<Self>) {
        self.begin_new(cx);
    }

    fn on_toggle_inspector(&mut self, _: &ToggleInspector, _: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_inspector();
        cx.notify();
    }

    fn on_toggle_tasks(&mut self, _: &ToggleTaskCenter, _: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_task_center();
        cx.notify();
    }

    fn on_view_icons(&mut self, _: &ViewIcons, _: &mut Window, cx: &mut Context<Self>) {
        self.state.set_view_mode(ViewMode::Icons);
        cx.notify();
    }

    fn on_view_list(&mut self, _: &ViewList, _: &mut Window, cx: &mut Context<Self>) {
        self.state.set_view_mode(ViewMode::List);
        cx.notify();
    }

    fn on_select_all(&mut self, _: &SelectAllEntries, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_focused(window) {
            return;
        }
        self.state.select_all();
        cx.notify();
    }

    fn on_go_up(&mut self, _: &GoUpAction, _: &mut Window, cx: &mut Context<Self>) {
        self.state.go_up();
        cx.notify();
    }

    fn on_go_back(&mut self, _: &GoBackAction, _: &mut Window, cx: &mut Context<Self>) {
        self.state.go_back();
        cx.notify();
    }

    fn on_go_forward(&mut self, _: &GoForwardAction, _: &mut Window, cx: &mut Context<Self>) {
        self.state.go_forward();
        cx.notify();
    }

    fn on_drop(&mut self, paths: &ExternalPaths, _window: &mut Window, cx: &mut Context<Self>) {
        let paths = paths.paths().to_vec();
        match state::classify_drop(&paths) {
            state::DropIntent::OpenArchive(path) => {
                self.open_path(path, cx);
            }
            state::DropIntent::CreateArchive(sources) => {
                let directory = sources
                    .first()
                    .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
                    .or_else(|| self.state.last_create_dir.clone())
                    .unwrap_or_else(env::default_create_dir);
                self.state.begin_create(sources, directory);
                cx.notify();
            }
            state::DropIntent::Ignore => {}
        }
    }

    /// 「在文件夹中显示压缩包」。
    pub fn reveal_archive(&mut self) {
        if let Some(archive) = &self.state.archive {
            let path = archive.path().to_path_buf();
            if let Err(err) = shell::reveal_in_file_manager(&path) {
                self.state.notice = Some(Notice::danger(err.detail().to_string()));
            }
        }
    }
}

impl gpui::Focusable for LumenApp {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.root_focus.clone()
    }
}

impl Render for LumenApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = LIGHT;
        let sheet_open = self.state.sheet.is_some();
        let preview_open = self.state.preview.is_some();
        let tasks_open = self.state.tasks.visible;
        let notice = self.state.notice.clone();

        let root_focus = self.root_focus.clone();
        // 面板关闭后焦点可能还停在已卸载的输入框上，导致全局快捷键全部失效（QA-017）；
        // 只要没有面板，就把焦点收回根视图。
        if self.state.sheet.is_none() && !root_focus.is_focused(window) {
            cx.focus_self(window);
        }

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&root_focus)
            .bg(theme.window())
            .text_size(px(13.0))
            .text_color(theme.primary_text())
            .on_key_down(cx.listener(Self::on_root_key))
            .on_action(cx.listener(Self::on_extract_action))
            .on_action(cx.listener(Self::on_preview_action))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_open_action))
            .on_action(cx.listener(Self::on_new_action))
            .on_action(cx.listener(Self::on_toggle_inspector))
            .on_action(cx.listener(Self::on_toggle_tasks))
            .on_action(cx.listener(Self::on_view_icons))
            .on_action(cx.listener(Self::on_view_list))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_go_up))
            .on_action(cx.listener(Self::on_go_back))
            .on_action(cx.listener(Self::on_go_forward))
            .on_drop(cx.listener(Self::on_drop))
            .child(self.title_bar(window, &theme, cx))
            .child(components::separator(&theme))
            .when(self.state.has_archive(), |this| {
                this.child(self.breadcrumb(window, &theme, cx))
                    .child(components::separator(&theme))
            })
            .child(self.body(&theme, cx));

        // 面板/预览是模态的：任务面板与提示条用 `deferred` 绘制在更上层，会盖住面板底部的
        // 「创建 / 解压」按钮与预览图片（QA-018）；有模态层时先不画它们，关闭后自动回来。
        let overlay_busy = sheet_open || preview_open;

        if tasks_open && !overlay_busy {
            root = root.child(gpui::deferred(
                div()
                    .absolute()
                    .right(px(24.0))
                    .bottom(px(132.0))
                    .child(self.task_panel(&theme, cx)),
            ));
        }

        if let Some(notice) = notice {
            if !overlay_busy {
                root = root.child(gpui::deferred(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .bottom(px(72.0))
                        .flex()
                        .justify_center()
                        .child(self.toast(&notice, &theme, cx)),
                ));
            }
        }

        if sheet_open {
            root = root.child(self.sheet_overlay(window, &theme, cx));
        }
        if preview_open {
            root = root.child(self.preview_overlay(&theme, cx));
        }

        root
    }
}

/// 预览用的图片格式：按扩展名映射到渲染管线支持的解码器。
///
/// HEIC / AVIF 等当前管线无法解码的格式返回 `None`，界面按「暂不支持预览」处理（BR-08）。
fn image_format_for(name: &str) -> Option<gpui::ImageFormat> {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "png" => gpui::ImageFormat::Png,
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "webp" => gpui::ImageFormat::Webp,
        "gif" => gpui::ImageFormat::Gif,
        "svg" => gpui::ImageFormat::Svg,
        "bmp" => gpui::ImageFormat::Bmp,
        "tif" | "tiff" => gpui::ImageFormat::Tiff,
        "ico" => gpui::ImageFormat::Ico,
        _ => return None,
    })
}

fn key_bindings() -> Vec<KeyBinding> {
    // Enter / Space 不用 KeyBinding：GPUI 先分发 key binding 再分发 on_key_down，
    // 绑定会把面板里的 Enter 和输入框里的空格一律吞掉（QA-016）。改由 `on_root_key`
    // 按当前状态（面板打开 / 焦点在输入框）分派。
    let mut bindings = vec![KeyBinding::new("escape", Dismiss, None)];

    #[cfg(target_os = "macos")]
    {
        bindings.extend([
            KeyBinding::new("cmd-a", SelectAllEntries, None),
            KeyBinding::new("cmd-o", OpenSheet, None),
            KeyBinding::new("cmd-n", NewArchive, None),
            KeyBinding::new("cmd-alt-i", ToggleInspector, None),
            KeyBinding::new("cmd-t", ToggleTaskCenter, None),
            KeyBinding::new("cmd-1", ViewIcons, None),
            KeyBinding::new("cmd-2", ViewList, None),
            KeyBinding::new("cmd-up", GoUpAction, None),
            KeyBinding::new("cmd-[", GoBackAction, None),
            KeyBinding::new("cmd-]", GoForwardAction, None),
        ]);
    }
    #[cfg(not(target_os = "macos"))]
    {
        bindings.extend([
            KeyBinding::new("ctrl-a", SelectAllEntries, None),
            KeyBinding::new("ctrl-o", OpenSheet, None),
            KeyBinding::new("ctrl-n", NewArchive, None),
            KeyBinding::new("ctrl-alt-i", ToggleInspector, None),
            KeyBinding::new("ctrl-t", ToggleTaskCenter, None),
            KeyBinding::new("ctrl-1", ViewIcons, None),
            KeyBinding::new("ctrl-2", ViewList, None),
            KeyBinding::new("alt-up", GoUpAction, None),
            KeyBinding::new("alt-left", GoBackAction, None),
            KeyBinding::new("alt-right", GoForwardAction, None),
        ]);
    }
    bindings
}

/// 面板子元素统一收集为 `AnyElement`，避免各分支返回类型互相打架。
fn push_child(children: &mut Vec<gpui::AnyElement>, element: impl IntoElement) {
    children.push(element.into_any_element());
}
