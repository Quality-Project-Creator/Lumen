//! 窗口拖拽与缩放的平台实现。
//!
//! 自绘标题栏需要在鼠标按下时把「移动 / 缩放」交给窗口管理器。
//! - macOS：GPUI 打开 `app_owns_titlebar_drag` 后由平台自己处理；
//! - Linux：`gpui_platform_linux` 实现了 `start_window_move` / `start_window_resize`；
//! - Windows：上面两个方法都是空实现，标题栏画得出来却拖不动（真机报告 §2.1）。
//!   这里用标准的 `WM_NCLBUTTONDOWN` + `HT*` 命中码把动作交回系统，
//!   和原生标题栏的行为一致（包含贴边吸附与缩放限制）。

/// 缩放边（与界面层的 `ResizeEdge` 一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// 开始拖动窗口。返回 `true` 表示已经交给平台处理，调用方不必再兜底。
pub fn begin_drag() -> bool {
    #[cfg(windows)]
    {
        imp::begin(imp::HTCAPTION)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 开始缩放窗口。
pub fn begin_resize(edge: ResizeEdge) -> bool {
    #[cfg(windows)]
    {
        let hit = match edge {
            ResizeEdge::Top => imp::HTTOP,
            ResizeEdge::Bottom => imp::HTBOTTOM,
            ResizeEdge::Left => imp::HTLEFT,
            ResizeEdge::Right => imp::HTRIGHT,
            ResizeEdge::TopLeft => imp::HTTOPLEFT,
            ResizeEdge::TopRight => imp::HTTOPRIGHT,
            ResizeEdge::BottomLeft => imp::HTBOTTOMLEFT,
            ResizeEdge::BottomRight => imp::HTBOTTOMRIGHT,
        };
        imp::begin(hit)
    }
    #[cfg(not(windows))]
    {
        let _ = edge;
        false
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // 仅此处调用 Win32：自绘标题栏需要 WM_NCLBUTTONDOWN 把拖拽交回系统
mod imp {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SendMessageW, WM_NCLBUTTONDOWN,
    };

    pub const HTCAPTION: isize = 2;
    pub const HTLEFT: isize = 10;
    pub const HTRIGHT: isize = 11;
    pub const HTTOP: isize = 12;
    pub const HTTOPLEFT: isize = 13;
    pub const HTTOPRIGHT: isize = 14;
    pub const HTBOTTOM: isize = 15;
    pub const HTBOTTOMLEFT: isize = 16;
    pub const HTBOTTOMRIGHT: isize = 17;

    /// 把命中码发给窗口：系统会进入移动/缩放模态循环，直到鼠标抬起。
    pub fn begin(hit: isize) -> bool {
        let Some(hwnd) = active_window() else {
            return false;
        };
        unsafe {
            let _ = ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, hit as WPARAM, 0);
        }
        true
    }

    /// 本进程的可见顶层窗口。
    ///
    /// 优先 `GetForegroundWindow`（用户刚点过的那个），否则枚举本进程窗口——
    /// 这样即使界面层拿不到原生句柄也能定位到自己。
    fn active_window() -> Option<HWND> {
        let mut windows: Vec<HWND> = Vec::new();
        unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
            let list = unsafe { &mut *(data as *mut Vec<HWND>) };
            if unsafe { IsWindowVisible(hwnd) } != 0 {
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
                if pid == std::process::id() {
                    list.push(hwnd);
                }
            }
            1
        }
        let data = &mut windows as *mut Vec<HWND> as LPARAM;
        unsafe {
            EnumWindows(Some(collect), data);
        }
        windows.into_iter().next()
    }
}
