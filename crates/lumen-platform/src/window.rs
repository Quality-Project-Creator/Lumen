//! 窗口拖拽与缩放的平台实现。
//!
//! 自绘标题栏需要在鼠标按下时把「移动 / 缩放」交给窗口管理器。
//! - macOS：GPUI 打开 `app_owns_titlebar_drag` 后由平台自己处理；
//! - Linux：`gpui_platform_linux` 实现了 `start_window_move` / `start_window_resize`；
//! - Windows：上面两个方法都是空实现，标题栏画得出来却拖不动（真机报告 §2.1）。
//!   这里在后台线程按「初始矩形 + 鼠标位移」算目标矩形并 `SetWindowPos`，
//!   不使用 `WM_NCLBUTTONDOWN`（那条路会进入系统模态循环并把消息重入 GPUI）。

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

/// 在「最大化 / 还原」之间切换窗口。返回 `true` 表示平台已经处理。
///
/// GPUI 的 `Window::zoom_window()` 只做最大化（Windows 上是
/// `ShowWindowAsync(SW_MAXIMIZE)`），已经最大化时再调用是空操作，
/// 所以双击标题栏无法还原。这里用 `IsZoomed` 判断真实状态后切换。
pub fn toggle_maximize() -> bool {
    #[cfg(windows)]
    {
        imp::toggle_maximize()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // 仅此处调用 Win32：自绘标题栏需要自己实现窗口移动/缩放
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        IsWindow, IsWindowVisible, IsZoomed, SetWindowPos, ShowWindowAsync, SWP_NOACTIVATE,
        SWP_NOOWNERZORDER, SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE,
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

    /// 窗口最小尺寸（与 `lumen-app` 的 `window_min_size` 保持一致）。
    const MIN_WIDTH: i32 = 820;
    const MIN_HEIGHT: i32 = 520;

    /// 是否已在拖动/缩放中。
    static DRAGGING: AtomicBool = AtomicBool::new(false);

    /// 拖拽线程的复位守卫：即使线程 panic，`DRAGGING` 也会被放回 `false`（LS-B3-04）。
    struct DragGuard;

    impl Drop for DragGuard {
        fn drop(&mut self) {
            DRAGGING.store(false, Ordering::SeqCst);
        }
    }

    /// 拖动/缩放模式：以「初始矩形 + 鼠标位移」推算目标矩形。
    #[derive(Clone, Copy)]
    enum Mode {
        Move,
        Resize {
            left: bool,
            right: bool,
            top: bool,
            bottom: bool,
        },
    }

    fn mode_of(hit: isize) -> Mode {
        match hit {
            HTLEFT => Mode::Resize {
                left: true,
                right: false,
                top: false,
                bottom: false,
            },
            HTRIGHT => Mode::Resize {
                left: false,
                right: true,
                top: false,
                bottom: false,
            },
            HTTOP => Mode::Resize {
                left: false,
                right: false,
                top: true,
                bottom: false,
            },
            HTBOTTOM => Mode::Resize {
                left: false,
                right: false,
                top: false,
                bottom: true,
            },
            HTTOPLEFT => Mode::Resize {
                left: true,
                right: false,
                top: true,
                bottom: false,
            },
            HTTOPRIGHT => Mode::Resize {
                left: false,
                right: true,
                top: true,
                bottom: false,
            },
            HTBOTTOMLEFT => Mode::Resize {
                left: true,
                right: false,
                top: false,
                bottom: true,
            },
            HTBOTTOMRIGHT => Mode::Resize {
                left: false,
                right: true,
                top: false,
                bottom: true,
            },
            _ => Mode::Move,
        }
    }

    /// 开始拖动 / 缩放。
    ///
    /// 这里**不用** `WM_NCLBUTTONDOWN`：那条路会让系统进入模态循环并同步泵消息，
    /// 把消息重入地分发回 GPUI（它的 App 状态是 `RefCell`，不可重入）。第五、六轮
    /// Windows 就是这样在双击/连点标题栏后整体卡死：主线程卡在循环里，按键再也
    /// 不被处理，而窗口仍能应答 `SendMessage`，探针一路「通过」。
    ///
    /// 改成自己按初始矩形 + 鼠标位移算目标位置，在后台线程里 `SetWindowPos`：
    /// 主线程始终正常跑消息循环，不存在任何嵌套分发。
    pub fn begin(hit: isize) -> bool {
        let Some(hwnd) = active_window() else {
            return false;
        };
        if DRAGGING.swap(true, Ordering::SeqCst) {
            return false;
        }
        let mode = mode_of(hit);
        // `HWND` 是裸指针（不是 Send）：转成 usize 传进线程再还原。
        let raw = hwnd as usize;
        std::thread::spawn(move || {
            // 守卫在线程内创建：任何退出路径（含 panic）都会复位 DRAGGING。
            let _guard = DragGuard;
            run_drag(raw as HWND, mode);
        });
        true
    }

    fn run_drag(hwnd: HWND, mode: Mode) {
        let mut start = POINT { x: 0, y: 0 };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: 句柄来自本进程可见顶层窗口，两个 API 只会写我们提供的结构体。
        unsafe {
            let _ = GetCursorPos(&mut start);
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        let base = rect;
        // 上限 30s：鼠标状态异常时线程不会无限期留在后台。
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            std::thread::sleep(Duration::from_millis(8));
            // 窗口可能已被关闭：句柄值会被系统回收给别的窗口，必须每轮校验（LS-B3-04）。
            if unsafe { IsWindow(hwnd) } == 0 {
                break;
            }
            // GetAsyncKeyState 读的是全局物理按键状态（本线程没有消息队列）。
            if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } >= 0 {
                break;
            }
            if Instant::now() > deadline {
                break;
            }
            let mut cursor = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut cursor) } == 0 {
                break;
            }
            let (dx, dy) = (cursor.x - start.x, cursor.y - start.y);
            let mut left = base.left;
            let mut top = base.top;
            let mut right = base.right;
            let mut bottom = base.bottom;
            match mode {
                Mode::Move => {
                    left += dx;
                    top += dy;
                    right += dx;
                    bottom += dy;
                }
                Mode::Resize {
                    left: l,
                    right: r,
                    top: t,
                    bottom: b,
                } => {
                    if l {
                        left = (base.left + dx).min(right - MIN_WIDTH);
                    }
                    if r {
                        right = (base.right + dx).max(left + MIN_WIDTH);
                    }
                    if t {
                        top = (base.top + dy).min(bottom - MIN_HEIGHT);
                    }
                    if b {
                        bottom = (base.bottom + dy).max(top + MIN_HEIGHT);
                    }
                }
            }
            // SAFETY: 句柄有效；SWP_NO* 保证不改 Z 序、不抢焦点。
            unsafe {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    left,
                    top,
                    right - left,
                    bottom - top,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    /// 最大化 / 还原切换（`IsZoomed` 是真实的窗口状态，不是标志位）。
    pub fn toggle_maximize() -> bool {
        let Some(hwnd) = active_window() else {
            return false;
        };
        // SAFETY: hwnd 来自本进程的可见顶层窗口枚举。
        unsafe {
            if IsZoomed(hwnd) != 0 {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
            }
        }
        true
    }

    /// 本进程当前的窗口：优先 `GetForegroundWindow`（用户刚点过的那个）。
    ///
    /// 前台窗口必须先用 `IsWindow` + PID 校验，确实属于本进程才采用——
    /// 否则拖拽/最大化会作用到别人的窗口上。取不到时再枚举本进程的可见顶层窗口，
    /// 这样即使界面层拿不到原生句柄也能定位到自己（LS-B3-04）。
    fn active_window() -> Option<HWND> {
        // SAFETY: GetForegroundWindow 只读全局前台句柄，不涉及内存所有权。
        let foreground = unsafe { GetForegroundWindow() };
        if !foreground.is_null() && belongs_to_process(foreground) {
            return Some(foreground);
        }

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

    /// 句柄是否仍然有效且属于本进程（裸句柄跨线程使用前必须校验）。
    fn belongs_to_process(hwnd: HWND) -> bool {
        // SAFETY: IsWindow 只读句柄状态；GetWindowThreadProcessId 只写我们提供的变量。
        if unsafe { IsWindow(hwnd) } == 0 {
            return false;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid == std::process::id()
    }
}
