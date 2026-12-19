//! Lumen 应用入口。
//!
//! 职责只有三件事：初始化日志、解析启动参数、开窗。
//! 业务逻辑一律在 `lumen-ui` / `lumen-archive` / `lumen-core` 中。
//!
//! Windows 发布构建使用 GUI 子系统，不再附带控制台黑框（报告 §5.1）；
//! 日志改写到平台日志目录（[`lumen_platform::env::log_dir`]）。

// 发布版在 Windows 上不创建控制台窗口（debug 构建保留控制台便于开发）。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::prelude::*;
use gpui::{
    point, px, size, App, AppContext, Bounds, Pixels, TitlebarOptions, WindowBounds, WindowOptions,
};
use lumen_platform::integration;
use lumen_ui::LumenApp;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

fn main() {
    init_tracing();
    input_trace::install();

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
        let bounds = initial_bounds(cx);

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(820.0), px(520.0))),
                // macOS 自绘标题栏：由应用自己处理拖动，避免 AppKit 抢走双击/拖动事件。
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                titlebar: Some(TitlebarOptions {
                    title: Some("Lumen".into()),
                    appears_transparent: !cfg!(target_os = "linux"),
                    ..Default::default()
                }),
                ..Default::default()
            },
            {
                let initial = initial.clone();
                move |window, cx| {
                    // macOS 上 `NSApp.activate` 只把应用提到前台，窗口本身还要 makeKeyAndOrderFront，
                    // 否则键盘事件不会进来（E2E 首轮 macOS 全部用例都卡在「输入无效」）。
                    window.activate_window();
                    cx.new(move |cx| LumenApp::new(initial, cx))
                }
            },
        )
        .detach_and_log_err_with_backtrace(cx);

        cx.activate(true);
    });
}

/// 默认窗口尺寸，但绝不超出当前显示器的工作区（报告 §2.2）。
///
/// 之前固定 1180×760 @ (120,120)，在 125% 缩放的 1536×864 屏幕上底部会被任务栏盖住；
/// 这里按 `visible_bounds()`（不含任务栏）居中并夹取。
fn initial_bounds(cx: &App) -> Bounds<Pixels> {
    let desired_width = px(1180.0);
    let desired_height = px(760.0);
    let Some(display) = cx.primary_display() else {
        return Bounds {
            origin: point(px(80.0), px(80.0)),
            size: size(desired_width, desired_height),
        };
    };
    let work = display.visible_bounds();
    let margin = px(24.0);
    let max_width = (work.size.width - margin * 2.0).max(px(480.0));
    let max_height = (work.size.height - margin * 2.0).max(px(360.0));
    let width = desired_width.min(max_width);
    let height = desired_height.min(max_height);
    Bounds {
        origin: point(
            px(f32::from(work.origin.x) + (f32::from(work.size.width) - f32::from(width)) / 2.0),
            px(f32::from(work.origin.y) + (f32::from(work.size.height) - f32::from(height)) / 2.0),
        ),
        size: size(width, height),
    }
}

/// 追加写文件的 tracing 输出（不引入额外依赖）。
#[derive(Clone)]
struct LogFile {
    file: Arc<Mutex<std::fs::File>>,
}

impl LogFile {
    fn open() -> Option<Self> {
        let dir = lumen_platform::env::log_dir();
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("lumen.log");
        // 简单轮转：超过 5 MB 就改名保留一份，避免日志无限增长。
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 5 * 1024 * 1024 {
                let _ = std::fs::rename(&path, dir.join("lumen.old.log"));
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some(Self {
            file: Arc::new(Mutex::new(file)),
        })
    }
}

/// `MakeWriter` 的单次写入句柄。
struct LogHandle(Arc<Mutex<std::fs::File>>);

impl Write for LogHandle {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock() {
            Ok(mut file) => file.write(buf),
            Err(_) => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock() {
            Ok(mut file) => file.flush(),
            Err(_) => Ok(()),
        }
    }
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = LogHandle;

    fn make_writer(&'a self) -> Self::Writer {
        LogHandle(self.file.clone())
    }
}

fn init_tracing() {
    // 默认只记 info；`gpui::asset_cache` 的 `Failed to load asset` 是 GPUI 图片/资源管线的
    // 内部错误（预览解码失败时界面自己会给提示），会把用户日志刷满（QA-022），默认关掉。
    let default_filter = "info,gpui::asset_cache=off,asset_cache=off,gpui::assets=off";
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));

    // 发布版不再有控制台：日志写文件；debug 构建仍输出到 stderr 方便开发。
    if cfg!(debug_assertions) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_writer(std::io::stderr)
            .try_init();
        return;
    }
    match LogFile::open() {
        Some(file) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_ansi(false)
                .with_writer(file)
                .try_init();
        }
        None => {
            // 日志目录不可写时退回 stderr（Windows GUI 子系统下等于丢弃），不能因此崩溃。
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .try_init();
        }
    }
}

#[cfg(not(windows))]
mod input_trace {
    /// 非 Windows 平台没有这个诊断。
    pub fn install() {}
}

/// 输入消息诊断（仅 Windows，需显式开启 `LUMEN_INPUT_TRACE=1`）。
///
/// 无头 E2E 里出现过「鼠标注入到达、键盘注入没反应」的情况，需要区分
/// 「消息没进窗口」和「进了窗口但 GPUI 没处理」。这里在线程级挂一个
/// `WH_GETMESSAGE` 钩子（同进程回调，不需要 DLL），在消息出队时记录
/// WM_KEYDOWN / WM_CHAR，默认完全关闭。
#[cfg(windows)]
#[allow(unsafe_code)] // 仅此处调用 Win32 的 SetWindowsHookExW/CallNextHookEx，且默认关闭
mod input_trace {
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, SetWindowsHookExW, HC_ACTION, WH_GETMESSAGE, WM_CHAR, WM_KEYDOWN,
        WM_SYSKEYDOWN,
    };

    pub fn install() {
        if std::env::var_os("LUMEN_INPUT_TRACE").is_none() {
            return;
        }
        // SAFETY: 线程级钩子，回调在本进程内、消息循环所在线程上执行。
        let hook = unsafe {
            SetWindowsHookExW(
                WH_GETMESSAGE,
                Some(callback),
                std::ptr::null_mut(),
                GetCurrentThreadId(),
            )
        };
        if hook.is_null() {
            tracing::warn!("输入消息跟踪安装失败");
        } else {
            // 钩子故意不卸载：进程退出时由系统回收，避免释放后再回调。
            tracing::info!("输入消息跟踪已开启");
        }
    }

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: 按 Win32 契约，HC_ACTION 时 lparam 指向有效的 MSG。
            let msg = unsafe { &*(lparam as *const Msg) };
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR) {
                tracing::debug!(
                    message = format_args!("{:#06x}", msg.message),
                    wparam = msg.wparam,
                    lparam = msg.lparam,
                    scan = (msg.lparam >> 16) & 0xFF,
                    "窗口消息"
                );
            }
        }
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    /// `MSG` 的前三个字段与 Win32 布局一致，这里只需要这三个。
    #[repr(C)]
    struct Msg {
        _hwnd: *mut core::ffi::c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
    }
}
