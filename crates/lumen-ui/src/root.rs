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
    div, px, uniform_list, AnimationExt, Bounds, Context, Div, ElementInputHandler,
    EntityInputHandler, ExternalPaths, FocusHandle, IntoElement, KeyBinding, KeyDownEvent, Pixels,
    Render, UTF16Selection, Window,
};
use lumen_archive::{create_zip, extract_archive, Archive, OpenOptions};
use lumen_core::{
    units, CompressionLevel, EntryMeta, ErrorCode, OverwritePolicy, PurposePreset, SortKey,
    TaskKind, TaskState, ViewMode,
};
use lumen_platform::{env, shell, shortcuts, window as platform_window};

use crate::components::{self, Icon};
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
        GoForwardAction,
        CloseArchive,
        GoHomeAction,
        SortByName,
        SortBySize,
        SortByModified,
        ToggleFoldersFirst,
        PolicyAsk,
        PolicyReplace,
        PolicyKeepBoth,
        PolicySkip
    ]
);

/// 进度轮询间隔：约 8 帧更新一次，既不浪费也不卡顿。
const PROGRESS_TICK: Duration = Duration::from_millis(120);

/// 图片预览允许读取的最大字节数（32 MiB）：超过则提示解压后打开。
const IMAGE_PREVIEW_LIMIT: usize = 32 * 1024 * 1024;

/// 应用内打开内层压缩包时允许物化的最大字节数（512 MiB）。
const NESTED_ARCHIVE_LIMIT: usize = 512 * 1024 * 1024;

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
    password_prompt_focus: FocusHandle,
    preview_password_focus: FocusHandle,
    /// 上一次同步给窗口系统的标题，避免每帧重复设置。
    window_title: String,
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
            password_prompt_focus: cx.focus_handle(),
            preview_password_focus: cx.focus_handle(),
            window_title: "Lumen".to_string(),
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
        tracing::info!(archive = ?path.file_name(), "开始打开压缩包");
        cx.spawn(async move |this, cx| {
            let for_open = path.clone();
            let task = cx
                .background_executor()
                .spawn(async move { Archive::open(&for_open) });
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let opened = this.state.apply_open_result(path.clone(), result);
                if opened {
                    tracing::info!(archive = ?path.file_name(), "压缩包已打开");
                } else {
                    // 打开失败的原因必须能进日志：无头环境看不到界面文字。
                    let code = this.state.error.as_ref().map(|panel| panel.code);
                    tracing::warn!(archive = ?path.file_name(), code = ?code, "打开压缩包失败");
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 窗口标题：`Lumen` / `Lumen — outer.zip › inner.zip`。
    fn desired_window_title(&self) -> String {
        let mut parts = self.state.archive_chain();
        let dir = self.state.current_dir.clone();
        if parts.is_empty() {
            return "Lumen".to_string();
        }
        if !dir.is_empty() {
            parts.push(dir.trim_end_matches('/').to_string());
        }
        format!("Lumen — {}", parts.join(" › "))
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
            Field::PasswordPrompt => &self.password_prompt_focus,
            Field::PreviewPassword => &self.preview_password_focus,
        }
    }

    fn text_focused(&self, window: &Window) -> bool {
        self.create_name_focus.is_focused(window)
            || self.create_sources_focus.is_focused(window)
            || self.create_dir_focus.is_focused(window)
            || self.extract_dir_focus.is_focused(window)
            || self.extract_password_focus.is_focused(window)
            || self.open_focus.is_focused(window)
            || self.password_prompt_focus.is_focused(window)
            || self.preview_password_focus.is_focused(window)
    }

    /// 焦点是否落在「当前面板里真实渲染出来的」输入框上。
    ///
    /// 面板切换（打开 → 密码 → 解压）时焦点可能停在上一张面板的输入框上，
    /// 那种情况下回车必须由面板默认动作处理，否则界面会卡住没有反应（报告 §3.4）。
    fn field_focused(&self, window: &Window) -> bool {
        self.state
            .edit
            .field
            .filter(|field| self.state.sheet_fields().contains(field))
            .is_some_and(|field| self.focus_for(field).is_focused(window))
    }

    // ---- 标题栏与命令栏 ----

    fn title_bar(&self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let has_archive = self.state.has_archive();
        let chain = self.state.archive_chain();
        let title = if chain.is_empty() {
            "Lumen".to_string()
        } else {
            chain.join(" › ")
        };

        let mut left = div().flex().items_center().gap(px(8.0));
        if has_archive {
            left = left.child(
                div()
                    .id("go-home")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.0))
                    .rounded(px(sizes::RADIUS_CONTROL))
                    .hover(|this| this.bg(theme.fill_hover()))
                    .child(components::icon(Icon::Home, theme.secondary_text(), 16.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.close_archive();
                        cx.notify();
                    })),
            );
        }
        left = left
            .child(components::icon(Icon::Archive, theme.accent(), 18.0))
            .child(
                div()
                    .max_w(px(360.0))
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.primary_text())
                    .child(title),
            );
        if self.state.archive_encrypted() {
            left = left.child(components::icon(Icon::Lock, theme.warning(), 13.0));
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

        right = right.child(self.window_controls(theme, cx));

        // 拖动区铺满标题栏，位于内容之下：按在空白处可以拖动窗口，双击最大化（报告 §2.1）。
        let drag_region = div()
            .id("titlebar-drag")
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|_, event: &gpui::MouseDownEvent, window, cx| {
                    // 双击的第二次按下不启动拖动：Windows 上拖动走
                    // `WM_NCLBUTTONDOWN` 的模态循环，重入会互相等待鼠标抬起，
                    // 主线程再也回不到消息循环（第五轮 Windows 整轮卡死）。
                    if event.click_count >= 2 {
                        return;
                    }
                    tracing::debug!("标题栏按下（拖动命中区）");
                    // 点标题栏不该把键盘焦点从根视图上带走：否则拖完窗口后
                    // 普通字符键就没有接收者了（全局快捷键仍能工作，容易误判）。
                    cx.focus_self(window);
                    // Windows 的窗口后端没有实现 start_window_move，交给平台层
                    // 用 WM_NCLBUTTONDOWN 把移动交回系统；其余平台仍走 GPUI。
                    if !platform_window::begin_drag() {
                        window.start_window_move();
                    }
                }),
            )
            .on_click(cx.listener(|_, event: &gpui::ClickEvent, window, _| {
                if event.click_count() >= 2 {
                    // GPUI 的 zoom_window 只能最大化（已最大化时是空操作），
                    // 双击要的是「最大化 / 还原」切换（报告 §2.1）。
                    if !platform_window::toggle_maximize() {
                        window.zoom_window();
                    }
                    tracing::debug!("双击标题栏（切换最大化）");
                }
            }));

        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .h(px(sizes::TITLE_BAR_HEIGHT))
            .px(px(12.0))
            .bg(theme.chrome())
            .child(drag_region)
            .child(left)
            .child(right)
    }

    /// 自绘窗口三键（Windows / Linux）。
    ///
    /// macOS 由系统提供红黄绿按钮，这里不再重复画（报告 §2.1）。
    ///
    /// Linux 的窗口后端只实现了「移动 / 缩放」，最小化与最大化需要窗口管理器配合
    /// （`gpui_platform_linux` 未实现 `minimize_window` / `zoom_window`）。
    /// 所以 Linux 只画关闭键——那边有原生标题栏提供另外两个键，避免画出点了没反应的按钮。
    fn window_controls(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mut controls = div().flex().items_center().gap(px(2.0));
        if cfg!(target_os = "macos") {
            return controls;
        }
        let button = |kind: Icon| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.0))
                .rounded(px(6.0))
                .hover(|this| this.bg(theme.fill_hover()))
                .child(components::icon(kind, theme.secondary_text(), 14.0))
        };
        if cfg!(not(target_os = "linux")) {
            controls = controls
                .child(
                    button(Icon::Minimize)
                        .id("window-minimize")
                        .on_click(cx.listener(|_, _, window, _| window.minimize_window())),
                )
                .child(
                    button(Icon::Maximize)
                        .id("window-maximize")
                        .on_click(cx.listener(|_, _, window, _| window.zoom_window())),
                );
        }
        controls.child(
            button(Icon::Close)
                .id("window-close")
                .on_click(cx.listener(|_, _, window, _| window.remove_window())),
        )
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
        let last_crumb = crumbs.len().saturating_sub(1);
        let chain = self.state.archive_chain();
        let chain_last = chain.len().saturating_sub(1);
        let _ = window;

        let mut chips: Vec<gpui::AnyElement> = Vec::new();
        // 压缩包层级：outer.zip › inner.zip（报告 §5.9）。
        for (depth, name) in chain.iter().enumerate() {
            let current = depth == chain_last && self.state.current_dir.is_empty();
            chips.push(
                components::crumb_chip(name.clone(), current, theme)
                    .id(("layer", depth))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.state.go_to_layer(depth) {
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
            );
        }
        if !chain.is_empty() && crumbs.len() > 1 {
            chips.push(
                div()
                    .flex()
                    .items_center()
                    .child(components::icon(
                        Icon::ChevronRight,
                        theme.tertiary_text(),
                        12.0,
                    ))
                    .into_any_element(),
            );
        }
        // 包内目录：根目录由压缩包芯片代表，这里只画子目录。
        for (index, crumb) in crumbs.iter().enumerate().skip(1) {
            let label = crumb.rsplit('/').next().unwrap_or(crumb).to_string();
            let target = crumb.clone();
            chips.push(
                components::crumb_chip(label, index == last_crumb, theme)
                    .id(("crumb", index))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.navigate_to(&target);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        let nav = |id: &'static str, kind: Icon, enabled: bool| {
            let mut button = components::icon_button_kind(kind, theme).id(id);
            if !enabled {
                button = button.opacity(0.3);
            }
            button
        };

        let mut up_button = nav("go-up", Icon::ChevronUp, self.state.has_archive());
        if self.state.has_archive() {
            up_button = up_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.go_up();
                cx.notify();
            }));
        }

        let mut back_button = nav("go-back", Icon::ChevronLeft, self.state.can_go_back());
        if self.state.can_go_back() {
            back_button = back_button.on_click(cx.listener(|this, _, _, cx| {
                this.state.go_back();
                cx.notify();
            }));
        }

        let mut forward_button = nav(
            "go-forward",
            Icon::ChevronRight,
            self.state.can_go_forward(),
        );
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
                    .id("content-area")
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .relative()
                    .child(content)
                    .on_click(cx.listener(|this, _, _, cx| {
                        // 点击空白处取消选择（报告 §3.6 待确认项）。
                        if !this.state.selection.is_empty() {
                            this.state.clear_selection();
                            cx.notify();
                        }
                    }))
                    // 只有真的打开了压缩包才画底部工具栏：首页空态不再残留一条灰态工具栏（报告 §3.6）。
                    .when(
                        self.state.has_archive() && self.state.error.is_none(),
                        |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left(px(sizes::FLOATING_BAR_INSET))
                                    .right(px(sizes::FLOATING_BAR_INSET))
                                    .bottom(px(sizes::FLOATING_BAR_INSET))
                                    .child(self.floating_bar(theme, cx)),
                            )
                        },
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
                    .child(components::icon(Icon::Archive, theme.accent(), 44.0)),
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
            .child(components::icon(Icon::Warning, theme.danger(), 34.0))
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
                    .child(format!("错误码 {}", error.code)),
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
                .child(components::icon(
                    components::entry_icon(entry),
                    if is_dir {
                        theme.accent()
                    } else {
                        theme.secondary_text()
                    },
                    sizes::ICON_GLYPH,
                ))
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
            // 给底部悬浮工具栏留出空间，避免压住最后一行（报告 §3.2）。
            .pb(px(sizes::FOOTER_RESERVE))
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
                        let size = this.state.size_label(&entry);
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
                            .child(components::icon(
                                components::entry_icon(&entry),
                                if is_dir {
                                    theme.accent()
                                } else {
                                    theme.secondary_text()
                                },
                                15.0,
                            ))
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
            // 底部留白：最后一行不被悬浮工具栏盖住（报告 §3.2）。
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .pb(px(sizes::FOOTER_RESERVE))
                    .child(rows),
            )
    }

    fn empty_folder(&self, theme: &Theme) -> Div {
        let ignored = self.state.unsafe_entry_count();
        let mut note = div().text_size(px(11.0)).text_color(theme.tertiary_text());
        if ignored > 0 {
            note = note.child(format!(
                "另有 {ignored} 个条目的路径不安全（.. 或绝对路径），已忽略且不会解压。"
            ));
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .size_full()
            .py(px(64.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.secondary_text())
                    .child("这个文件夹是空的"),
            )
            .child(note)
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
                    .child(components::icon(Icon::Archive, theme.accent(), 48.0))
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
        let mut rows = state::entry_properties(entry);
        // 单文件流未声明大小时显示「—」，不再误报 0 B（报告 §4.2）。
        if self.state.is_single_stream() && entry.size == 0 {
            for (label, value) in rows.iter_mut() {
                if *label == "大小" {
                    *value = "—".to_string();
                }
            }
        }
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
                    .child(components::icon(
                        components::entry_icon(entry),
                        if entry.is_dir() {
                            theme.accent()
                        } else {
                            theme.secondary_text()
                        },
                        40.0,
                    ))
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
                        div()
                            .flex()
                            .gap(px(2.0))
                            .children(entries.iter().take(3).map(|entry| {
                                components::icon(
                                    components::entry_icon(entry),
                                    theme.accent(),
                                    26.0,
                                )
                            })),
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
        let Some(sheet) = self.state.sheet.as_ref() else {
            return div();
        };
        let card = match sheet {
            Sheet::Create(form) => self.create_sheet(form, window, theme, cx),
            Sheet::Extract(form) => self.extract_sheet(form, window, theme, cx),
            Sheet::Password(form) => self.password_sheet(form, window, theme, cx),
            Sheet::Open(form) => self.open_sheet(form, window, theme, cx),
            Sheet::Conflicts(form) => self.conflict_sheet(form, theme, cx),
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
            .child(
                // 弹窗进入动画：180ms 的 ease-out-back，只作用于弹窗自身（报告 §5.7）。
                div()
                    .with_animation("sheet-pop", crate::animation::pop(), |element, delta| {
                        element.opacity(delta.min(1.0)).mt(px((1.0 - delta) * 14.0))
                    })
                    .child(card),
            )
    }

    fn sheet_frame(
        &self,
        title: String,
        icon: Icon,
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(17.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.primary_text())
                            .child(components::icon(icon, theme.accent(), 18.0))
                            .child(title),
                    )
                    .child(
                        components::icon_button_kind(Icon::Close, theme)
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

    #[allow(clippy::too_many_arguments)]
    fn text_input(
        &self,
        id: &'static str,
        field: Field,
        placeholder: &'static str,
        width: f32,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let value = self.state.field_text(field).unwrap_or("").to_string();
        let handle = self.focus_for(field).clone();
        let focused = handle.is_focused(window);
        let secret = field.is_secret();
        let display: String = if secret {
            // 密码回显：只显示圆点，但数量与真实字符数一致（报告 §3.4/§5.6）。
            "•".repeat(value.chars().count())
        } else {
            value.clone()
        };
        let select_all =
            focused && self.state.edit.field == Some(field) && self.state.edit.select_all;
        let cursor = if focused && self.state.edit.field == Some(field) {
            self.state.edit.cursor.min(display.chars().count())
        } else {
            display.chars().count()
        };
        // 粗略估算文本宽度（CJK/emoji 约为 ASCII 的两倍），用于让文本跟随光标水平滚动。
        let caret_x = approx_text_width(&display, cursor);
        let visible_width = (width - 24.0).max(24.0);
        let offset = (caret_x - visible_width + 14.0).max(0.0);
        let show_placeholder = value.is_empty();
        let theme_for_input = *theme;
        let entity = cx.entity();
        let input_focus = handle.clone();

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
            // 把输入框注册成 GPUI 的文本输入目标：IME 组字/候选窗走框架的文本服务（报告 §5.6）。
            .on_children_prepainted(move |bounds, window, cx| {
                if let Some(bounds) = bounds.first() {
                    window.handle_input(
                        &input_focus,
                        ElementInputHandler::new(*bounds, entity.clone()),
                        cx,
                    );
                }
            })
            .id(id)
            .track_focus(&handle)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    let handle = this.focus_for(field).clone();
                    window.focus(&handle, cx);
                    this.state.focus_field(field);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let handle = this.focus_for(field).clone();
                window.focus(&handle, cx);
                this.state.focus_field(field);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_field_key(field, event, window, cx);
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .when(show_placeholder, |this| {
                                this.text_color(theme_for_input.tertiary_text())
                                    .child(placeholder)
                            })
                            .when(!show_placeholder, |this| {
                                this.whitespace_nowrap()
                                    .ml(px(-offset))
                                    .when(select_all, |this| {
                                        this.bg(theme_for_input.accent_soft())
                                    })
                                    .child(display)
                            }),
                    )
                    .when(focused, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .left(px((caret_x - offset).max(0.0)))
                                .w(px(1.5))
                                .h(px(15.0))
                                .bg(theme_for_input.accent()),
                        )
                    }),
            )
            .into_any_element()
    }

    fn on_field_key(
        &mut self,
        field: Field,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!(?field, key = %event.keystroke.key, "按键（输入框）");
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key.as_str() == "tab" {
            // Tab / Shift+Tab 在面板字段间移动焦点，键盘可以完整走完流程。
            let delta = if modifiers.shift { -1 } else { 1 };
            if let Some(next) = self.state.cycle_field(delta) {
                let handle = self.focus_for(next).clone();
                window.focus(&handle, cx);
                self.state.focus_field(next);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        let command = modifiers.control || modifiers.platform;
        if command {
            match event.keystroke.key.as_str() {
                "a" => {
                    self.state.edit_select_all();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard() {
                        if let Some(text) = item.text() {
                            self.state.edit_insert_at_cursor(&text);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                    return;
                }
                "c" => {
                    if let Some(text) = self.state.field_text(field) {
                        if !field.is_secret() && !text.is_empty() {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                text.to_string(),
                            ));
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                "backspace" => {
                    self.state.edit_backspace_word();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }
        if modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "backspace" => {
                self.state.edit_backspace_at_cursor();
                cx.notify();
                cx.stop_propagation();
            }
            "delete" => {
                self.state.edit_delete_forward();
                cx.notify();
                cx.stop_propagation();
            }
            "left" => {
                self.state.edit_move_cursor(-1);
                cx.notify();
                cx.stop_propagation();
            }
            "right" => {
                self.state.edit_move_cursor(1);
                cx.notify();
                cx.stop_propagation();
            }
            "home" => {
                self.state.edit_cursor_home();
                cx.notify();
                cx.stop_propagation();
            }
            "end" => {
                self.state.edit_cursor_end();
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
                let plain = !modifiers.control && !modifiers.platform && !modifiers.alt;
                if plain {
                    if let Some(text) = &event.keystroke.key_char {
                        cx.stop_propagation();
                        self.state.edit_insert_at_cursor(text);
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
                            288.0,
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
                            288.0,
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
                    600.0,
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
                    // 三张卡片等宽铺满整行（报告 §5.3）。
                    .flex_1()
                    .min_w(px(0.0))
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
                    .child(components::icon(
                        match preset {
                            PurposePreset::Share => Icon::Info,
                            PurposePreset::Windows => Icon::Folder,
                            PurposePreset::Smallest => Icon::Archive,
                        },
                        if selected {
                            theme.accent()
                        } else {
                            theme.secondary_text()
                        },
                        16.0,
                    ))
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
        push_child(
            &mut children,
            div().flex().w_full().gap(px(8.0)).children(cards),
        );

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
                        .children(overview.into_iter().flat_map(|(label, value)| {
                            if label != "勾选项" {
                                return vec![components::property_row(label, value, theme)];
                            }
                            value
                                .lines()
                                .map(|line| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.0))
                                        .text_color(theme.secondary_text())
                                        .child(components::icon(Icon::Check, theme.success(), 11.0))
                                        .child(line.to_string())
                                })
                                .collect()
                        })),
                ),
        );

        push_child(
            &mut children,
            div()
                .id("advanced-toggle")
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(12.0))
                .text_color(theme.secondary_text())
                .child(components::icon(
                    if form.advanced_open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    theme.secondary_text(),
                    12.0,
                ))
                .child("高级选项")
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
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(12.0))
                    .rounded(px(sizes::RADIUS_CARD))
                    .border_1()
                    .border_color(theme.line())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(12.0))
                            .text_color(theme.secondary_text())
                            .child("压缩方法")
                            .child(components::badge("Deflate", theme))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.tertiary_text())
                                    .child("当前版本唯一可用"),
                            ),
                    )
                    .child(
                        components::checkbox_row(
                            "清理系统隐藏文件（.DS_Store、__MACOSX、Thumbs.db）",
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
            "创建压缩包".to_string(),
            Icon::Archive,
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
                480.0,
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
                                    // 切换策略后，上一轮的冲突红字必须消失（报告 §3.6）。
                                    form.error = None;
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
                    "选择「询问」时，解压前会逐项列出冲突，让你选择替换 / 保留两者 / 跳过。"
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
                    480.0,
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
            "解压".to_string(),
            Icon::Folder,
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
                Field::PasswordPrompt,
                "密码",
                380.0,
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
            "此压缩包已加密".to_string(),
            Icon::Lock,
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
                480.0,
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

        // 上一级 + 当前目录（报告 §4.6：打开对话框要能逐层浏览）。
        let parent = env::parent_dir(&form.directory);
        let mut up_button = components::toolbar_button("上一级", theme).id("open-up");
        if let Some(parent) = parent {
            up_button = up_button.on_click(cx.listener(move |this, _, _, cx| {
                this.apply_open_directory(parent.clone(), cx);
            }));
        } else {
            up_button = up_button.opacity(0.4);
        }
        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(up_button)
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(theme.tertiary_text())
                        .child(form.directory.display().to_string()),
                ),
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

        let mut entries = Vec::new();
        for path in form.folders.iter().take(20) {
            let target = path.clone();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            entries.push(
                div()
                    .id(format!("folder-{name}"))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .text_size(px(13.0))
                    .text_color(theme.primary_text())
                    .hover(|this| this.bg(theme.fill_hover()))
                    .child(components::icon(Icon::Folder, theme.accent(), 15.0))
                    .child(div().flex_1().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_open_directory(target.clone(), cx);
                    })),
            );
        }
        for path in form.candidates.iter().take(20) {
            let target = path.clone();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            entries.push(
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
                    .hover(|this| this.bg(theme.fill_hover()))
                    .child(components::icon(Icon::Archive, theme.accent(), 15.0))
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
                .children(entries),
        );
        if form.candidates.is_empty() && form.folders.is_empty() {
            push_child(
                &mut children,
                div()
                    .text_size(px(12.0))
                    .text_color(theme.tertiary_text())
                    .child("这个文件夹里没有子文件夹或压缩包；可直接粘贴完整路径。"),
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
            "打开压缩包".to_string(),
            Icon::Folder,
            sizes::SHEET_OPEN_WIDTH,
            theme,
            cx,
            children,
        )
    }

    // ---- 同名冲突（逐项询问） ----

    fn conflict_sheet(
        &self,
        form: &state::ConflictForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut children: Vec<gpui::AnyElement> = vec![div()
            .text_size(px(13.0))
            .text_color(theme.secondary_text())
            .child(format!(
                "目标位置已有 {} 个同名项目。请逐项选择处理方式，再开始解压。",
                form.items.len()
            ))
            .into_any_element()];

        let mut rows = Vec::new();
        for (index, item) in form.items.iter().enumerate() {
            let path = item.path.clone();
            let mut segments = Vec::new();
            for (policy, label) in [
                (OverwritePolicy::Replace, "替换"),
                (OverwritePolicy::KeepBoth, "保留两者"),
                (OverwritePolicy::Skip, "跳过"),
            ] {
                let key = path.clone();
                segments.push(
                    components::segment(label, item.policy == policy, theme)
                        .id(format!("conflict-{index}-{label}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = this.state.conflict_form_mut() {
                                if let Some(choice) =
                                    form.items.iter_mut().find(|choice| choice.path == key)
                                {
                                    choice.policy = policy;
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(32.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.primary_text())
                            .child(item.path.clone()),
                    )
                    .child(components::segment_group(theme, segments)),
            );
        }
        push_child(
            &mut children,
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_h(px(300.0))
                .id("conflict-rows")
                .overflow_y_scroll()
                .gap(px(2.0))
                .children(rows),
        );

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    components::toolbar_button("全部替换", theme)
                        .id("conflict-all-replace")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.state.conflict_form_mut() {
                                form.set_all(OverwritePolicy::Replace);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    components::toolbar_button("全部保留两者", theme)
                        .id("conflict-all-keep")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.state.conflict_form_mut() {
                                form.set_all(OverwritePolicy::KeepBoth);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    components::toolbar_button("全部跳过", theme)
                        .id("conflict-all-skip")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.state.conflict_form_mut() {
                                form.set_all(OverwritePolicy::Skip);
                            }
                            cx.notify();
                        })),
                ),
        );

        push_child(
            &mut children,
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    components::secondary_button("取消", theme)
                        .id("conflict-cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.close_sheet();
                            cx.notify();
                        })),
                )
                .child(
                    components::primary_button("开始解压", theme)
                        .id("conflict-confirm")
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_conflicts(cx))),
                ),
        );

        self.sheet_frame(
            "处理同名项目".to_string(),
            Icon::Warning,
            sizes::SHEET_EXTRACT_WIDTH,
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
                                .child(components::icon(
                                    match item.state {
                                        TaskState::Done => Icon::Check,
                                        TaskState::Failed(_) => Icon::Warning,
                                        TaskState::Cancelled => Icon::Close,
                                        _ => Icon::Info,
                                    },
                                    match item.state {
                                        TaskState::Done => theme.success(),
                                        TaskState::Failed(_) => theme.danger(),
                                        TaskState::Cancelled => theme.tertiary_text(),
                                        _ => theme.accent(),
                                    },
                                    13.0,
                                ))
                                .child(item.title.clone()),
                        )
                        .child(if active {
                            components::icon_button_kind(Icon::Close, theme)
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
                                components::icon_button_kind(Icon::Close, theme)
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
        let (kind, color) = match notice.kind {
            NoticeKind::Info => (Icon::Info, theme.secondary_text()),
            NoticeKind::Success => (Icon::Check, theme.success()),
            NoticeKind::Danger => (Icon::Warning, theme.danger()),
        };
        let reveal = notice.reveal.clone();
        // 长路径最容易把 Toast 撑出窗口（报告 §3.1）：宽度固定、文本中间省略，
        // ✕ 与「在…中显示」始终留在窗口内。
        let text = units::ellipsize_middle(&notice.text, 64);

        let mut card = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .w(px(sizes::TOAST_WIDTH))
            .max_w(gpui::relative(1.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(sizes::RADIUS_CARD))
            .border_1()
            .border_color(theme.line())
            .bg(theme.window())
            .shadow_lg()
            .child(components::icon(kind, color, 15.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(12.0))
                    .text_color(theme.primary_text())
                    .child(text),
            )
            .child(
                components::icon_button_kind(Icon::Close, theme)
                    .id("toast-close")
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.notice = None;
                        cx.notify();
                    })),
            );

        if let Some(path) = reveal {
            card = card.child(
                components::toolbar_button(shell::reveal_label(), theme)
                    .id("toast-reveal")
                    .flex_shrink_0()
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

    fn preview_overlay(&mut self, window: &Window, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(preview) = self.state.preview.clone() else {
            return div();
        };
        // 加密条目：预览层直接给密码入口，而不是让用户先解压（报告 §3.6）。
        let needs_password = preview
            .error
            .as_deref()
            .map(|error| error.contains("密码") || error.contains("加密"))
            .unwrap_or(false);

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
                        .child(components::icon(Icon::Image, theme.tertiary_text(), 48.0))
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
                    .child(components::icon(Icon::File, theme.tertiary_text(), 48.0))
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
                                components::icon_button_kind(Icon::Close, theme)
                                    .id("preview-close")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.close_preview();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(components::separator(theme))
                    .child(body)
                    .when(needs_password, |this| {
                        this.child(components::separator(theme)).child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .p(px(12.0))
                                .child(div().flex_1().child(self.text_input(
                                    "preview-password",
                                    Field::PreviewPassword,
                                    "输入密码后预览",
                                    420.0,
                                    window,
                                    theme,
                                    cx,
                                )))
                                .child(
                                    components::primary_button("解密预览", theme)
                                        .id("preview-unlock")
                                        .flex_shrink_0()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.retry_preview_with_password(cx);
                                        })),
                                ),
                        )
                    })
                    .with_animation("preview-pop", crate::animation::pop(), |element, delta| {
                        element.opacity(delta.min(1.0))
                    }),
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
            // 双击语义（报告 §5.8 / §5.9）：
            // 文件夹 → 进入；压缩包 → 在应用内打开（可嵌套）；其他文件 → 解压到临时目录并用默认程序打开。
            let entry = self
                .state
                .archive
                .as_ref()
                .and_then(|archive| archive.entry(path))
                .cloned();
            match entry {
                Some(entry) if is_dir || entry.is_dir() => {
                    self.state.enter_dir(path);
                }
                Some(entry) if lumen_core::looks_like_archive(entry.name()) => {
                    self.open_nested_entry(path.to_string(), cx);
                }
                Some(_) => {
                    self.open_entry_externally(path.to_string(), cx);
                }
                None => {}
            }
        }
        // 行点击不再冒泡到内容区，避免刚选中就被「点空白清空选择」。
        cx.stop_propagation();
        cx.notify();
    }

    /// 在应用内打开内层压缩包（材料化到临时文件后压栈）。
    fn open_nested_entry(&mut self, entry_path: String, cx: &mut Context<Self>) {
        let Some(archive) = &self.state.archive else {
            return;
        };
        let archive_path = archive.path().to_path_buf();
        let password = self.state.preview_password.clone();
        let name = entry_path
            .rsplit('/')
            .next()
            .unwrap_or(&entry_path)
            .to_string();
        let suffix = std::path::Path::new(&name)
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default();

        let task = cx.background_executor().spawn(async move {
            let mut archive = if password.is_empty() {
                Archive::open(&archive_path)?
            } else {
                Archive::open_with(&archive_path, OpenOptions::with_password(password))?
            };
            let data = archive.read_preview(&entry_path, NESTED_ARCHIVE_LIMIT)?;
            if data.truncated {
                return Err(lumen_core::LumenError::new(
                    ErrorCode::OpenTooComplex,
                    "内层压缩包超过 512 MB，暂不支持在应用内打开。",
                ));
            }
            let temp = tempfile::Builder::new()
                .prefix("lumen-nested-")
                .suffix(&suffix)
                .tempfile()
                .map_err(|err| lumen_core::LumenError::from_io(&err, "无法创建临时文件"))?;
            std::fs::write(temp.path(), &data.bytes)
                .map_err(|err| lumen_core::LumenError::from_io(&err, "无法写入临时文件"))?;
            let nested = Archive::open(temp.path())?;
            Ok::<_, lumen_core::LumenError>((nested, temp))
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((archive, temp)) => {
                        this.state.open_nested(archive, temp);
                    }
                    Err(error) => {
                        this.state.notice = Some(Notice::danger(format!(
                            "无法打开内层压缩包：{}",
                            error.detail()
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 双击普通文件：解压到临时目录，再用系统默认程序打开（报告 §5.8）。
    fn open_entry_externally(&mut self, entry_path: String, cx: &mut Context<Self>) {
        let Some(archive) = &self.state.archive else {
            return;
        };
        let archive_path = archive.path().to_path_buf();
        let password = self.state.preview_password.clone();

        let task = cx.background_executor().spawn(async move {
            let mut archive = if password.is_empty() {
                Archive::open(&archive_path)?
            } else {
                Archive::open_with(&archive_path, OpenOptions::with_password(password))?
            };
            let dir = lumen_archive::open_temp_dir()
                .map_err(|err| lumen_core::LumenError::from_io(&err, "无法创建临时文件夹"))?;
            let destination = dir.path().to_path_buf();
            let options = lumen_archive::ExtractOptions::new(&destination)
                .only(vec![entry_path.clone()])
                .overwrite(OverwritePolicy::Replace);
            let _ = extract_archive(
                &mut archive,
                &options,
                &lumen_archive::NullProgress,
                &lumen_archive::CancelToken::new(),
            )?;
            let relative = lumen_core::sanitize_entry_path(&entry_path).map_err(|_| {
                lumen_core::LumenError::new(ErrorCode::ExtractPathUnsafe, "路径不安全")
            })?;
            let target = destination.join(relative);
            // 目录要留给外部程序读取：保留下来，交给下次启动的残留清理（LS-10）。
            let kept = dir.keep();
            Ok::<_, lumen_core::LumenError>((target, kept))
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Ok((target, _kept)) = &result {
                let _ = shell::open_path(target);
            }
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.state.notice = Some(Notice::danger(format!(
                        "无法用默认程序打开：{}",
                        error.detail()
                    )));
                    cx.notify();
                }
            });
        })
        .detach();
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
            let listing = env::list_directory(&start, 50);
            form.folders = listing.dirs;
            form.candidates = listing.archives;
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
            let listing = env::list_directory(&path, 50);
            form.folders = listing.dirs;
            form.candidates = listing.archives;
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
        if self.state.is_creating() {
            if let Some(options) = self.state.confirm_create() {
                self.start_create_job(options, cx);
            }
            cx.notify();
        } else if matches!(self.state.sheet, Some(Sheet::Extract(_))) {
            let open_when_done = self
                .state
                .extract_form_mut()
                .map(|form| form.open_when_done)
                .unwrap_or(false);
            if let Some((options, password)) = self.state.confirm_extract() {
                // 「询问」先逐项列冲突，其余策略直接开始（报告 §3.6）。
                if let Some((options, password)) =
                    self.state
                        .review_extract_conflicts(options, password, open_when_done)
                {
                    self.start_extract_job(options, password, open_when_done, cx);
                }
            }
            cx.notify();
        } else if matches!(self.state.sheet, Some(Sheet::Conflicts(_))) {
            self.confirm_conflicts(cx);
        } else if matches!(self.state.sheet, Some(Sheet::Password(_))) {
            self.confirm_password(cx);
        } else if matches!(self.state.sheet, Some(Sheet::Open(_))) {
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
    }

    /// 逐项冲突选择完成 → 开始解压。
    fn confirm_conflicts(&mut self, cx: &mut Context<Self>) {
        if let Some((options, password, open_when_done)) = self.state.confirm_conflicts() {
            self.start_extract_job(options, password, open_when_done, cx);
        }
        cx.notify();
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
        tracing::info!(archive = %name, destination = %target, "开始解压");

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
        tracing::info!(
            name = %name,
            directory = %directory,
            sources = options.sources.len(),
            "开始创建压缩包"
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

            // 任务结果进日志：无头 CI 里界面文字不可见，失败原因必须能从日志读到。
            match &outcome {
                JobOutcome::Extracted(Ok(done)) => tracing::info!(
                    written = done.written,
                    skipped = done.skipped,
                    failed = done.failed.len(),
                    destination = %done.destination.display(),
                    "解压完成"
                ),
                JobOutcome::Extracted(Err(error)) => tracing::warn!(
                    code = error.code().as_str(),
                    detail = error.detail(),
                    "解压失败"
                ),
                JobOutcome::Created(Ok(done)) => tracing::info!(
                    entries = done.entries,
                    path = %done.path.display(),
                    "创建压缩包完成"
                ),
                JobOutcome::Created(Err(error)) => tracing::warn!(
                    code = error.code().as_str(),
                    detail = error.detail(),
                    "创建压缩包失败"
                ),
            }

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

    /// 用预览层输入的密码重新读取条目（报告 §3.6）。
    fn retry_preview_with_password(&mut self, cx: &mut Context<Self>) {
        if let Some(preview) = self.state.preview.as_mut() {
            preview.error = None;
            preview.text = None;
            preview.image_bytes = None;
        }
        self.load_preview(cx);
        cx.notify();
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
        let password = self.state.preview_password.clone();

        if is_image {
            // 图片解码交给 gpui 的图片管线，这里只负责把原始字节读出来。
            let image_password = password.clone();
            let task = cx.background_executor().spawn(async move {
                let open = || {
                    if image_password.is_empty() {
                        Archive::open(&archive_path)
                    } else {
                        Archive::open_with(
                            &archive_path,
                            OpenOptions::with_password(image_password.clone()),
                        )
                    }
                };
                let outcome = open().and_then(|mut archive| {
                    archive
                        .read_preview(&entry_path, IMAGE_PREVIEW_LIMIT)
                        .map(|data| data.bytes)
                });
                match outcome {
                    Ok(bytes) => (entry_for_task, Some(bytes), None),
                    Err(error) => (entry_for_task, None, Some(error.detail().to_string())),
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
            let opened = if password.is_empty() {
                Archive::open(&archive_path)
            } else {
                Archive::open_with(&archive_path, OpenOptions::with_password(password))
            };
            let mut archive = match opened {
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
                    Some(error.detail().to_string()),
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
        // debug 级别记录按键：无头 E2E 里用来判断「输入到底有没有送达应用」。
        tracing::debug!(key = %event.keystroke.key, "按键（根视图）");
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.control || modifiers.platform;
        if command {
            // Ctrl/Cmd+A 不再注册为全局 KeyBinding：否则输入框里的「全选文字」会被抢走（报告 §5.6）。
            if event.keystroke.key.as_str() == "a" && !self.text_focused(window) {
                self.state.select_all();
                cx.notify();
            }
            return;
        }
        if modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => {
                if self.state.sheet.is_some() {
                    if !self.field_focused(window) {
                        self.confirm_sheet(cx);
                    }
                } else if self.state.has_archive() {
                    self.on_extract_action(&ExtractAll, window, cx);
                }
            }
            "up" if self.state.sheet.is_none() && !self.text_focused(window) => {
                self.move_selection(-1, cx);
            }
            "down" if self.state.sheet.is_none() && !self.text_focused(window) => {
                self.move_selection(1, cx);
            }
            "space" if self.state.sheet.is_none() && !self.text_focused(window) => {
                self.on_preview_action(&PreviewEntry, window, cx);
            }
            _ => {}
        }
    }

    /// 方向键上下移动选择（报告 §3.6 待确认项）。
    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .state
            .visible_entries()
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        let current = paths
            .iter()
            .position(|path| self.state.selection.contains(path));
        let next = match current {
            Some(index) => (index as isize + delta).clamp(0, paths.len() as isize - 1) as usize,
            None => 0,
        };
        self.state.select_only(&paths[next]);
        cx.notify();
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
        } else if self.field_focused(window) {
            return;
        } else if !self.state.selection.is_empty() {
            self.state.clear_selection();
        } else if !self.state.current_dir.is_empty() {
            // Esc 在子目录里先回到上一层，再按一次回首页（报告 §2.3）。
            self.state.go_up();
        } else if self.state.has_archive() {
            self.state.close_archive();
        }
        cx.notify();
    }

    fn on_close_archive(&mut self, _: &CloseArchive, _: &mut Window, cx: &mut Context<Self>) {
        self.state.close_archive();
        cx.notify();
    }

    fn on_go_home(&mut self, _: &GoHomeAction, _: &mut Window, cx: &mut Context<Self>) {
        self.state.close_archive();
        cx.notify();
    }

    fn on_sort_by_name(&mut self, _: &SortByName, _: &mut Window, cx: &mut Context<Self>) {
        self.state.apply_sort(SortKey::Name);
        cx.notify();
    }

    fn on_sort_by_size(&mut self, _: &SortBySize, _: &mut Window, cx: &mut Context<Self>) {
        self.state.apply_sort(SortKey::Size);
        cx.notify();
    }

    fn on_sort_by_modified(&mut self, _: &SortByModified, _: &mut Window, cx: &mut Context<Self>) {
        self.state.apply_sort(SortKey::Modified);
        cx.notify();
    }

    fn on_toggle_folders_first(
        &mut self,
        _: &ToggleFoldersFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.sort.folders_first = !self.state.sort.folders_first;
        cx.notify();
    }

    /// 解压策略的键盘入口（无障碍 + E2E 可用，报告 §3.6）。
    fn set_overwrite_policy(&mut self, policy: OverwritePolicy, cx: &mut Context<Self>) {
        if let Some(form) = self.state.conflict_form_mut() {
            form.set_all(policy);
        } else if let Some(form) = self.state.extract_form_mut() {
            form.overwrite = policy;
            form.error = None;
        }
        cx.notify();
    }

    fn on_policy_ask(&mut self, _: &PolicyAsk, _: &mut Window, cx: &mut Context<Self>) {
        self.set_overwrite_policy(OverwritePolicy::Ask, cx);
    }

    fn on_policy_replace(&mut self, _: &PolicyReplace, _: &mut Window, cx: &mut Context<Self>) {
        self.set_overwrite_policy(OverwritePolicy::Replace, cx);
    }

    fn on_policy_keep_both(&mut self, _: &PolicyKeepBoth, _: &mut Window, cx: &mut Context<Self>) {
        self.set_overwrite_policy(OverwritePolicy::KeepBoth, cx);
    }

    fn on_policy_skip(&mut self, _: &PolicySkip, _: &mut Window, cx: &mut Context<Self>) {
        self.set_overwrite_policy(OverwritePolicy::Skip, cx);
    }

    fn on_open_action(&mut self, _: &OpenSheet, _: &mut Window, cx: &mut Context<Self>) {
        // E2E 用它当「快捷键真的被应用匹配到」的判据：只看到 WM_KEYDOWN 不足以
        // 说明 GPUI 把修饰键 + 按键组合匹配成了 ctrl-o（第五轮 Windows 就缺这条）。
        tracing::debug!("快捷键命中 ctrl+o");
        self.begin_open(cx);
    }

    fn on_new_action(&mut self, _: &NewArchive, _: &mut Window, cx: &mut Context<Self>) {
        // 与 `on_open_action` 同样：E2E 用这行日志判断快捷键是否真的命中。
        tracing::debug!("快捷键命中 ctrl+n");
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

/// 把 GPUI 的文本输入事件（含 IME 组字）接到当前聚焦的输入框。
///
/// 这是「尽量复用框架输入基础设施」的落地：平台 IME 通过 `replace_text_in_range`
/// 把组字结果送进来，候选窗位置由 `bounds_for_range` 提供（报告 §5.6）。
/// 已知差距：组字下划线（marked range）暂未单独绘制，组字文本会直接落进输入框。
impl EntityInputHandler for LumenApp {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let field = self.state.edit.field?;
        let text = self.state.field_text(field)?.to_string();
        let start = utf16_to_char_index(&text, range.start);
        let end = utf16_to_char_index(&text, range.end).max(start);
        *adjusted_range = Some(char_to_utf16_index(&text, start)..char_to_utf16_index(&text, end));
        Some(text.chars().skip(start).take(end - start).collect())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.state.edit.field?;
        let text = self.state.field_text(field)?.to_string();
        let range = if self.state.edit.select_all {
            0..char_to_utf16_index(&text, text.chars().count())
        } else {
            let cursor = char_to_utf16_index(&text, self.state.edit.cursor);
            cursor..cursor
        };
        Some(UTF16Selection {
            range,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.state.edit.field else {
            return;
        };
        match range {
            None => self.state.edit_insert_at_cursor(text),
            Some(range) => {
                let current = self.state.field_text(field).unwrap_or("").to_string();
                let start = utf16_to_char_index(&current, range.start);
                let end = utf16_to_char_index(&current, range.end).max(start);
                if let Some(value) = self.state.field_mut(field) {
                    let begin = crate::state::char_to_byte(value, start);
                    let finish = crate::state::char_to_byte(value, end);
                    value.replace_range(begin..finish, text);
                }
                self.state.edit.cursor = start + text.chars().count();
                self.state.edit.select_all = false;
            }
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 不单独维护 marked range：组字文本直接写入，候选窗仍由系统的 IME 负责。
        self.replace_text_in_range(range, new_text, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let field = self.state.edit.field?;
        let text = self.state.field_text(field)?;
        Some(text.encode_utf16().count())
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
        // 窗口标题跟着压缩包层级走：既方便用户在任务栏辨认（尤其是嵌套包），
        // 也让 E2E 在「界面文字不可见」时仍能判断当前状态。
        let title = self.desired_window_title();
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        // 面板关闭后焦点可能还停在已卸载的输入框上，导致全局快捷键全部失效（QA-017）；
        // 只要没有面板，就把焦点收回根视图。
        if self.state.sheet.is_none() && !root_focus.is_focused(window) {
            cx.focus_self(window);
        }
        // 面板打开即聚焦主输入框：用户可以直接打字，不必先点一下（报告 §3.4）。
        if let Some(field) = self.state.sheet_primary_field() {
            // 只有「焦点已经在本面板的某个字段上」时才保持不动。否则可能停在上一张面板
            // （例如打开失败后切到密码面板、打开面板切到解压面板），打字就落到看不见的框里。
            let ready = self
                .state
                .edit
                .field
                .filter(|current| self.state.sheet_fields().contains(current))
                .is_some_and(|current| self.focus_for(current).is_focused(window));
            if !ready && !self.focus_for(field).is_focused(window) {
                let handle = self.focus_for(field).clone();
                window.focus(&handle, cx);
                self.state.focus_field(field);
            }
        } else if self.state.sheet.is_some() && !root_focus.is_focused(window) {
            // 冲突面板没有输入框：焦点收回根视图，Enter 才会落到「开始解压」。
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
            .on_action(cx.listener(Self::on_close_archive))
            .on_action(cx.listener(Self::on_go_home))
            .on_action(cx.listener(Self::on_sort_by_name))
            .on_action(cx.listener(Self::on_sort_by_size))
            .on_action(cx.listener(Self::on_sort_by_modified))
            .on_action(cx.listener(Self::on_toggle_folders_first))
            .on_action(cx.listener(Self::on_policy_ask))
            .on_action(cx.listener(Self::on_policy_replace))
            .on_action(cx.listener(Self::on_policy_keep_both))
            .on_action(cx.listener(Self::on_policy_skip))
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
                div().absolute().right(px(24.0)).bottom(px(132.0)).child(
                    div()
                        .with_animation("task-panel", crate::animation::pop(), |element, delta| {
                            element.opacity(delta.min(1.0)).mt(px((1.0 - delta) * 12.0))
                        })
                        .child(self.task_panel(&theme, cx)),
                ),
            ));
        }

        if let Some(notice) = notice {
            if !overlay_busy {
                root = root.child(gpui::deferred(
                    div()
                        .absolute()
                        .left(px(16.0))
                        .right(px(16.0))
                        .bottom(px(72.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .with_animation(
                                    "toast-in",
                                    crate::animation::pop(),
                                    |element, delta| {
                                        element.opacity(delta.min(1.0)).mb(px((1.0 - delta) * 16.0))
                                    },
                                )
                                .child(self.toast(&notice, &theme, cx)),
                        ),
                ));
            }
        }

        if sheet_open {
            root = root.child(self.sheet_overlay(window, &theme, cx));
        }
        if preview_open {
            root = root.child(self.preview_overlay(window, &theme, cx));
        }

        // 窗口缩放命中区：4 条边 + 4 个角（报告 §2.1）。放在最上层，面板打开时也能缩放。
        root = root.children(self.resize_edges(cx));

        root
    }
}

impl LumenApp {
    /// 8 个方向的缩放命中区，鼠标按下即交给平台处理。
    fn resize_edges(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        use gpui::ResizeEdge;
        const EDGE: f32 = 5.0;
        const CORNER: f32 = 12.0;
        let mut edges: Vec<gpui::AnyElement> = Vec::new();
        let mut zone = |id: &'static str,
                        edge: ResizeEdge,
                        left: Option<f32>,
                        right: Option<f32>,
                        top: Option<f32>,
                        bottom: Option<f32>,
                        width: Option<f32>,
                        height: Option<f32>| {
            let mut zone = div().id(id).absolute();
            if let Some(left) = left {
                zone = zone.left(px(left));
            }
            if let Some(right) = right {
                zone = zone.right(px(right));
            }
            if let Some(top) = top {
                zone = zone.top(px(top));
            }
            if let Some(bottom) = bottom {
                zone = zone.bottom(px(bottom));
            }
            if let Some(width) = width {
                zone = zone.w(px(width));
            }
            if let Some(height) = height {
                zone = zone.h(px(height));
            }
            edges.push(
                zone.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |_, _, window, _| {
                        // 同上：Windows 上由平台层用 WM_NCLBUTTONDOWN + HT* 交回系统缩放。
                        if !platform_window::begin_resize(resize_edge(edge)) {
                            window.start_window_resize(edge);
                        }
                    }),
                )
                .into_any_element(),
            );
        };
        zone(
            "resize-n",
            ResizeEdge::Top,
            Some(EDGE),
            Some(EDGE),
            Some(0.0),
            None,
            None,
            Some(EDGE),
        );
        zone(
            "resize-s",
            ResizeEdge::Bottom,
            Some(EDGE),
            Some(EDGE),
            None,
            Some(0.0),
            None,
            Some(EDGE),
        );
        zone(
            "resize-w",
            ResizeEdge::Left,
            Some(0.0),
            None,
            Some(EDGE),
            Some(EDGE),
            Some(EDGE),
            None,
        );
        zone(
            "resize-e",
            ResizeEdge::Right,
            None,
            Some(0.0),
            Some(EDGE),
            Some(EDGE),
            Some(EDGE),
            None,
        );
        zone(
            "resize-nw",
            ResizeEdge::TopLeft,
            Some(0.0),
            None,
            Some(0.0),
            None,
            Some(CORNER),
            Some(CORNER),
        );
        zone(
            "resize-ne",
            ResizeEdge::TopRight,
            None,
            Some(0.0),
            Some(0.0),
            None,
            Some(CORNER),
            Some(CORNER),
        );
        zone(
            "resize-sw",
            ResizeEdge::BottomLeft,
            Some(0.0),
            None,
            None,
            Some(0.0),
            Some(CORNER),
            Some(CORNER),
        );
        zone(
            "resize-se",
            ResizeEdge::BottomRight,
            None,
            Some(0.0),
            None,
            Some(0.0),
            Some(CORNER),
            Some(CORNER),
        );
        edges
    }
}

/// UTF-16 下标（GPUI 文本协议）→ 字符下标。
fn utf16_to_char_index(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.chars().enumerate() {
        if units >= utf16 {
            return index;
        }
        units += ch.len_utf16();
    }
    text.chars().count()
}

/// 字符下标 → UTF-16 下标。
fn char_to_utf16_index(text: &str, char_index: usize) -> usize {
    text.chars().take(char_index).map(char::len_utf16).sum()
}

/// 估算文本像素宽度（13px 字号）：ASCII 约 7.2px，CJK/emoji 约 13px。
fn approx_text_width(text: &str, chars: usize) -> f32 {
    text.chars()
        .take(chars)
        .map(|ch| if ch.is_ascii() { 7.2 } else { 13.0 })
        .sum()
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
            KeyBinding::new("cmd-o", OpenSheet, None),
            KeyBinding::new("cmd-n", NewArchive, None),
            KeyBinding::new("cmd-w", CloseArchive, None),
            KeyBinding::new("cmd-alt-i", ToggleInspector, None),
            KeyBinding::new("cmd-t", ToggleTaskCenter, None),
            KeyBinding::new("cmd-1", ViewIcons, None),
            KeyBinding::new("cmd-2", ViewList, None),
            KeyBinding::new("cmd-up", GoUpAction, None),
            KeyBinding::new("cmd-[", GoBackAction, None),
            KeyBinding::new("cmd-]", GoForwardAction, None),
            KeyBinding::new("cmd-shift-1", SortByName, None),
            KeyBinding::new("cmd-shift-2", SortBySize, None),
            KeyBinding::new("cmd-shift-3", SortByModified, None),
            KeyBinding::new("cmd-shift-0", ToggleFoldersFirst, None),
            KeyBinding::new("alt-1", PolicyAsk, None),
            KeyBinding::new("alt-2", PolicyReplace, None),
            KeyBinding::new("alt-3", PolicyKeepBoth, None),
            KeyBinding::new("alt-4", PolicySkip, None),
        ]);
    }
    #[cfg(not(target_os = "macos"))]
    {
        bindings.extend([
            KeyBinding::new("ctrl-o", OpenSheet, None),
            KeyBinding::new("ctrl-n", NewArchive, None),
            KeyBinding::new("ctrl-w", CloseArchive, None),
            KeyBinding::new("ctrl-alt-i", ToggleInspector, None),
            KeyBinding::new("ctrl-t", ToggleTaskCenter, None),
            KeyBinding::new("ctrl-1", ViewIcons, None),
            KeyBinding::new("ctrl-2", ViewList, None),
            KeyBinding::new("alt-up", GoUpAction, None),
            KeyBinding::new("alt-left", GoBackAction, None),
            KeyBinding::new("alt-right", GoForwardAction, None),
            KeyBinding::new("ctrl-shift-1", SortByName, None),
            KeyBinding::new("ctrl-shift-2", SortBySize, None),
            KeyBinding::new("ctrl-shift-3", SortByModified, None),
            KeyBinding::new("ctrl-shift-0", ToggleFoldersFirst, None),
            KeyBinding::new("alt-1", PolicyAsk, None),
            KeyBinding::new("alt-2", PolicyReplace, None),
            KeyBinding::new("alt-3", PolicyKeepBoth, None),
            KeyBinding::new("alt-4", PolicySkip, None),
        ]);
    }
    bindings
}

/// 面板子元素统一收集为 `AnyElement`，避免各分支返回类型互相打架。
fn push_child(children: &mut Vec<gpui::AnyElement>, element: impl IntoElement) {
    children.push(element.into_any_element());
}

/// 把 GPUI 的缩放边映射成平台层的缩放边。
fn resize_edge(edge: gpui::ResizeEdge) -> platform_window::ResizeEdge {
    match edge {
        gpui::ResizeEdge::Top => platform_window::ResizeEdge::Top,
        gpui::ResizeEdge::Bottom => platform_window::ResizeEdge::Bottom,
        gpui::ResizeEdge::Left => platform_window::ResizeEdge::Left,
        gpui::ResizeEdge::Right => platform_window::ResizeEdge::Right,
        gpui::ResizeEdge::TopLeft => platform_window::ResizeEdge::TopLeft,
        gpui::ResizeEdge::TopRight => platform_window::ResizeEdge::TopRight,
        gpui::ResizeEdge::BottomLeft => platform_window::ResizeEdge::BottomLeft,
        gpui::ResizeEdge::BottomRight => platform_window::ResizeEdge::BottomRight,
    }
}
