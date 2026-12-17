//! Lumen 应用入口。
//!
//! 职责只有三件事：初始化日志、解析启动参数、开窗。
//! 业务逻辑一律在 `lumen-ui` / `lumen-archive` / `lumen-core` 中。

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    point, px, size, App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions,
};
use lumen_platform::integration;
use lumen_ui::LumenApp;
use tracing_subscriber::EnvFilter;

fn main() {
    init_tracing();

    // 清理上次被强制结束/断电留下的临时文件（LS-10，规格 7.6）。
    let removed = lumen_archive::cleanup_stale_temp_files();
    if removed > 0 {
        tracing::info!(removed, "已清理上次运行留下的临时文件");
    }

    let args: Vec<String> = std::env::args().collect();
    let initial = integration::archive_argument(&args).map(PathBuf::from);
    // 日志只记录文件名，不记录完整用户路径（LS-08，规格 10.1）。
    let archive_name = initial
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    tracing::info!(
        platform = integration::platform_name(),
        archive = ?archive_name,
        "启动 Lumen"
    );

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds {
            origin: point(px(120.0), px(120.0)),
            size: size(px(1180.0), px(760.0)),
        };

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Lumen".into()),
                    appears_transparent: !cfg!(target_os = "linux"),
                    ..Default::default()
                }),
                ..Default::default()
            },
            {
                let initial = initial.clone();
                move |_, cx| cx.new(move |cx| LumenApp::new(initial, cx))
            },
        )
        .detach_and_log_err_with_backtrace(cx);

        cx.activate(true);
    });
}

fn init_tracing() {
    // 默认只记 info；`gpui::asset_cache` 的 `Failed to load asset` 是 GPUI 图片/资源管线的
    // 内部错误（预览解码失败时界面自己会给提示），会把用户日志刷满（QA-022），默认关掉。
    let default_filter = "info,gpui::asset_cache=off,asset_cache=off,gpui::assets=off";
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
