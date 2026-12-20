#!/usr/bin/env python3
"""跨平台 GUI 驱动：窗口定位、真实系统键鼠（SendInput / XTest / CGEvent）、录屏与截图。

约束（对应任务要求）：
- 只发送**真实系统输入事件**，不调用 Lumen 的命令行接口；CLI 仅作为期望值 oracle。
- 坐标一律以窗口左上角为基准换算，不写死屏幕绝对坐标。
- 所有等待都是轮询 + 超时，失败时保留截图与窗口标题。
"""

from __future__ import annotations

import ctypes
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path

IS_WINDOWS = sys.platform.startswith("win")
IS_MACOS = sys.platform == "darwin"
IS_LINUX = sys.platform.startswith("linux")


def force_utf8_output() -> None:
    """把 stdout/stderr 固定成 UTF-8。

    GitHub 的 Windows runner 默认是 cp1252，脚本里任何中文 print 都会抛
    `UnicodeEncodeError` 并直接终止（首轮 Windows job 就这样 0 用例退出）。
    """
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is None:
            continue
        try:
            reconfigure(encoding="utf-8", errors="replace")
        except Exception:  # noqa: BLE001 - 某些重定向流不支持重配置
            pass


force_utf8_output()


def enable_dpi_awareness() -> None:
    """让本进程按物理像素工作。

    runner 的缩放可能是 125%/150%，Python 未声明 DPI 感知时 `GetWindowRect` /
    `SetCursorPos` 拿到的是被系统虚拟化过的坐标，点谁都差一截（首轮 Windows
    job 里窗口拖不动、Ctrl+O 打不开都是这条链路的症状）。
    """
    if not IS_WINDOWS:
        return
    try:
        user32 = ctypes.windll.user32
        # -4 = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2（Win10 1703+）
        if user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except Exception:  # noqa: BLE001 - 老系统没有这个 API
        pass
    try:
        shcore = ctypes.windll.shcore
        if shcore.SetProcessDpiAwareness(2) == 0:  # PROCESS_PER_MONITOR_DPI_AWARE
            return
    except Exception:  # noqa: BLE001
        pass
    try:
        ctypes.windll.user32.SetProcessDPIAware()
    except Exception:  # noqa: BLE001
        pass


enable_dpi_awareness()


def log(message: str) -> None:
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def lumen_log_path() -> Path:
    """应用日志位置（与 `lumen_platform::env::log_dir` 保持一致）。"""
    if IS_WINDOWS:
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
        return base / "Lumen" / "logs" / "lumen.log"
    if IS_MACOS:
        return Path.home() / "Library" / "Logs" / "Lumen" / "lumen.log"
    base = Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local" / "state"))
    return base / "lumen" / "logs" / "lumen.log"


@dataclass
class Window:
    handle: object
    title: str
    x: int
    y: int
    width: int
    height: int

    def point(self, dx: float, dy: float) -> tuple[int, int]:
        """窗口内相对坐标 → 屏幕坐标。"""
        return int(self.x + dx), int(self.y + dy)


def wait_until(predicate, timeout: float = 20.0, interval: float = 0.2, description: str = ""):
    """轮询等待；超时抛 TimeoutError（不吞异常）。"""
    deadline = time.time() + timeout
    last_error = None
    while time.time() < deadline:
        try:
            value = predicate()
            if value:
                return value
        except Exception as error:  # noqa: BLE001 - 轮询期间允许暂时失败
            last_error = error
        time.sleep(interval)
    suffix = f"（最后错误：{last_error}）" if last_error else ""
    raise TimeoutError(f"等待超时：{description or '条件未满足'}{suffix}")


# ---------------------------------------------------------------------------
# 窗口定位
# ---------------------------------------------------------------------------


def find_window(timeout: float = 30.0) -> Window:
    deadline = time.time() + timeout
    while time.time() < deadline:
        window = _find_window_once()
        if window:
            return window
        time.sleep(0.25)
    raise TimeoutError("找不到 Lumen 主窗口（标题应为 Lumen）")


def find_window_now() -> Window | None:
    """查一次当前窗口（给需要实时几何的用例用）。"""
    return _find_window_once()


def _find_window_once() -> Window | None:
    if IS_WINDOWS:
        return _find_window_windows()
    if IS_MACOS:
        return _find_window_macos()
    return _find_window_linux()


def _find_window_windows() -> Window | None:
    user32 = ctypes.windll.user32
    found: list[Window] = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def callback(hwnd, _lparam):  # type: ignore[no-untyped-def]
        if not user32.IsWindowVisible(hwnd):
            return True
        length = user32.GetWindowTextLengthW(hwnd)
        if length <= 0:
            return True
        buffer = ctypes.create_unicode_buffer(length + 1)
        user32.GetWindowTextW(hwnd, buffer, length + 1)
        title = buffer.value
        if "Lumen" not in title:
            return True
        rect = ctypes.wintypes.RECT() if hasattr(ctypes, "wintypes") else _RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(rect))
        width = rect.right - rect.left
        height = rect.bottom - rect.top
        if width > 200 and height > 200:
            found.append(Window(hwnd, title, rect.left, rect.top, width, height))
        return True

    user32.EnumWindows(callback, 0)
    return found[0] if found else None


class _RECT(ctypes.Structure):
    _fields_ = [
        ("left", ctypes.c_long),
        ("top", ctypes.c_long),
        ("right", ctypes.c_long),
        ("bottom", ctypes.c_long),
    ]


def _find_window_linux() -> Window | None:
    xdotool = shutil.which("xdotool")
    if not xdotool:
        raise RuntimeError("缺少 xdotool：请安装 xdotool（CI 的 ubuntu job 已安装）")
    result = subprocess.run(
        [xdotool, "search", "--onlyvisible", "--name", "^Lumen"],
        capture_output=True,
        text=True,
    )
    ids = [line.strip() for line in result.stdout.splitlines() if line.strip()]
    for window_id in reversed(ids):
        geometry = subprocess.run(
            [xdotool, "getwindowgeometry", "--shell", window_id],
            capture_output=True,
            text=True,
        )
        values = {}
        for line in geometry.stdout.splitlines():
            if "=" in line:
                key, value = line.split("=", 1)
                values[key.strip()] = value.strip()
        if not {"X", "Y", "WIDTH", "HEIGHT"} <= values.keys():
            continue
        width, height = int(values["WIDTH"]), int(values["HEIGHT"])
        if width > 200 and height > 200:
            title = subprocess.run(
                [xdotool, "getwindowname", window_id], capture_output=True, text=True
            ).stdout.strip()
            # `xdotool getwindowgeometry` 的 Y 带窗口装饰偏移（openbox 下差 24px），
            # 一律用 XTranslateCoordinates 取真正的客户区原点，坐标才能和窗口内布局对齐。
            origin = _x11_client_origin(window_id) or (int(values["X"]), int(values["Y"]))
            return Window(window_id, title or "Lumen", origin[0], origin[1], width, height)
    return None


def _x11_client_origin(window_id: str) -> tuple[int, int] | None:
    try:
        x11 = ctypes.cdll.LoadLibrary("libX11.so.6")
        x11.XOpenDisplay.restype = ctypes.c_void_p
        display = x11.XOpenDisplay(None)
        if not display:
            return None
        x11.XDefaultRootWindow.restype = ctypes.c_ulong
        x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
        root = x11.XDefaultRootWindow(display)
        x11.XTranslateCoordinates.restype = ctypes.c_int
        x11.XTranslateCoordinates.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_ulong),
        ]
        x = ctypes.c_int()
        y = ctypes.c_int()
        child = ctypes.c_ulong()
        ok = x11.XTranslateCoordinates(
            display,
            int(window_id),
            root,
            0,
            0,
            ctypes.byref(x),
            ctypes.byref(y),
            ctypes.byref(child),
        )
        x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
        x11.XCloseDisplay(display)
        return (x.value, y.value) if ok else None
    except Exception:  # noqa: BLE001 - 取不到就退回 xdotool 的坐标
        return None


def _find_window_macos() -> Window | None:
    try:
        import Quartz  # type: ignore
    except ImportError as error:
        raise RuntimeError(f"缺少 pyobjc Quartz：{error}") from error
    windows = Quartz.CGWindowListCopyWindowInfo(
        Quartz.kCGWindowListOptionOnScreenOnly | Quartz.kCGWindowListExcludeDesktopElements,
        Quartz.kCGNullWindowID,
    )
    for info in windows or []:
        owner = str(info.get("kCGWindowOwnerName", ""))
        title = str(info.get("kCGWindowName", "") or "")
        if owner.lower() != "lumen" and "Lumen" not in title:
            continue
        bounds = info.get("kCGWindowBounds", {})
        width = int(bounds.get("Width", 0))
        height = int(bounds.get("Height", 0))
        if width > 200 and height > 200:
            return Window(
                info.get("kCGWindowNumber"),
                title or owner,
                int(bounds.get("X", 0)),
                int(bounds.get("Y", 0)),
                width,
                height,
            )
    return None


# ---------------------------------------------------------------------------
# 真实输入
# ---------------------------------------------------------------------------


class Input:
    def __init__(self) -> None:
        self.target: Window | None = None
        self.pid: int | None = None
        self.send_failures = 0
        if IS_WINDOWS:
            # use_last_error=True：SendInput 失败后要靠 GetLastError 区分 UIPI 拒绝等原因。
            self.user32 = ctypes.WinDLL("user32", use_last_error=True)
            # 显式声明签名：x64 上句柄/指针默认会被截成 32 位，注入就打到空处去了。
            self.user32.SendInput.argtypes = [ctypes.c_uint, ctypes.c_void_p, ctypes.c_int]
            self.user32.SendInput.restype = ctypes.c_uint
            self.user32.MapVirtualKeyW.argtypes = [ctypes.c_uint, ctypes.c_uint]
            self.user32.MapVirtualKeyW.restype = ctypes.c_uint
            self.user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
            self.user32.SetCursorPos.restype = ctypes.c_bool
            self.user32.GetForegroundWindow.restype = ctypes.c_void_p
            self.user32.SetForegroundWindow.argtypes = [ctypes.c_void_p]
            self.user32.ShowWindow.argtypes = [ctypes.c_void_p, ctypes.c_int]
            self.user32.BringWindowToTop.argtypes = [ctypes.c_void_p]
            self.user32.SetFocus.argtypes = [ctypes.c_void_p]
            self.user32.GetWindowThreadProcessId.argtypes = [
                ctypes.c_void_p,
                ctypes.POINTER(ctypes.c_ulong),
            ]
            self.user32.GetWindowThreadProcessId.restype = ctypes.c_ulong
            self.user32.AttachThreadInput.argtypes = [
                ctypes.c_ulong,
                ctypes.c_ulong,
                ctypes.c_bool,
            ]
        elif IS_MACOS:
            import Quartz  # type: ignore

            self.quartz = Quartz
            self._keycodes = _mac_keycodes()
        else:
            self.x11 = ctypes.cdll.LoadLibrary("libX11.so.6")
            self.xtst = ctypes.cdll.LoadLibrary("libXtst.so.6")
            self.x11.XOpenDisplay.restype = ctypes.c_void_p
            self.display = self.x11.XOpenDisplay(None)
            if not self.display:
                raise RuntimeError("XOpenDisplay 失败：请确认 DISPLAY 指向 Xvfb")
            self.xtst.XTestFakeMotionEvent.argtypes = [
                ctypes.c_void_p,
                ctypes.c_int,
                ctypes.c_int,
                ctypes.c_int,
                ctypes.c_ulong,
            ]
            self.xtst.XTestFakeButtonEvent.argtypes = [
                ctypes.c_void_p,
                ctypes.c_uint,
                ctypes.c_bool,
                ctypes.c_ulong,
            ]
            self.xtst.XTestFakeKeyEvent.argtypes = [
                ctypes.c_void_p,
                ctypes.c_uint,
                ctypes.c_bool,
                ctypes.c_ulong,
            ]
            self.x11.XFlush.argtypes = [ctypes.c_void_p]
            self.x11.XStringToKeysym.restype = ctypes.c_ulong
            self.x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
            self.x11.XKeysymToKeycode.restype = ctypes.c_ubyte
            self.x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
            self._keysym = self.x11.XStringToKeysym
            self._keycode = self.x11.XKeysymToKeycode

    # -- 基础动作 ---------------------------------------------------------
    def move(self, x: int, y: int) -> None:
        if IS_WINDOWS:
            self._windows_mouse(x, y, 0, 0)
        elif IS_MACOS:
            event = self.quartz.CGEventCreateMouseEvent(
                None, self.quartz.kCGEventMouseMoved, (x, y), 0
            )
            self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, event)
        else:
            self.xtst.XTestFakeMotionEvent(self.display, -1, x, y, 0)
            self.x11.XFlush(self.display)

    def click(self, x: int, y: int, count: int = 1, button: int = 1) -> None:
        if IS_WINDOWS:
            self.ensure_foreground("点击")
            for index in range(count):
                self._windows_mouse(x, y, 0x0002, button, clicks=index + 1)
                self._windows_mouse(x, y, 0x0004, button, clicks=index + 1)
                time.sleep(0.05)
            return
        if IS_MACOS:
            for index in range(count):
                down = self.quartz.CGEventCreateMouseEvent(
                    None, self.quartz.kCGEventLeftMouseDown, (x, y), button - 1
                )
                up = self.quartz.CGEventCreateMouseEvent(
                    None, self.quartz.kCGEventLeftMouseUp, (x, y), button - 1
                )
                self.quartz.CGEventSetIntegerValueField(
                    down, self.quartz.kCGMouseEventClickState, index + 1
                )
                self.quartz.CGEventSetIntegerValueField(
                    up, self.quartz.kCGMouseEventClickState, index + 1
                )
                self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, down)
                self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, up)
                time.sleep(0.05)
            return
        self.move(x, y)
        code = 1 if button == 1 else 3
        for _ in range(count):
            self.xtst.XTestFakeButtonEvent(self.display, code, True, 0)
            self.xtst.XTestFakeButtonEvent(self.display, code, False, 0)
            self.x11.XFlush(self.display)
            time.sleep(0.05)

    def drag(self, x1: int, y1: int, x2: int, y2: int, steps: int = 12) -> None:
        if IS_WINDOWS:
            self.ensure_foreground("拖动")
        self.move(x1, y1)
        time.sleep(0.1)
        if IS_WINDOWS:
            self._windows_mouse(x1, y1, 0x0002, 1)
        elif IS_MACOS:
            down = self.quartz.CGEventCreateMouseEvent(
                None, self.quartz.kCGEventLeftMouseDown, (x1, y1), 0
            )
            self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, down)
        else:
            self.xtst.XTestFakeButtonEvent(self.display, 1, True, 0)
            self.x11.XFlush(self.display)
        for step in range(1, steps + 1):
            x = int(x1 + (x2 - x1) * step / steps)
            y = int(y1 + (y2 - y1) * step / steps)
            self.move(x, y)
            time.sleep(0.02)
        if IS_WINDOWS:
            self._windows_mouse(x2, y2, 0x0004, 1)
        elif IS_MACOS:
            up = self.quartz.CGEventCreateMouseEvent(
                None, self.quartz.kCGEventLeftMouseUp, (x2, y2), 0
            )
            self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, up)
        else:
            self.xtst.XTestFakeButtonEvent(self.display, 1, False, 0)
            self.x11.XFlush(self.display)

    def scroll(self, x: int, y: int, clicks: int) -> None:
        """正数向下滚动。"""
        if IS_WINDOWS:
            self._windows_mouse(x, y, 0x0800, 0, wheel=clicks * 120)
            return
        if IS_MACOS:
            event = self.quartz.CGEventCreateScrollWheelEvent(
                None, self.quartz.kCGScrollEventUnitLine, 1, -clicks
            )
            self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, event)
            return
        self.move(x, y)
        code = 5 if clicks > 0 else 4
        for _ in range(abs(clicks)):
            self.xtst.XTestFakeButtonEvent(self.display, code, True, 0)
            self.xtst.XTestFakeButtonEvent(self.display, code, False, 0)
            self.x11.XFlush(self.display)
            time.sleep(0.02)

    # -- 键盘 -------------------------------------------------------------
    def attach(self, window: Window, pid: int | None = None) -> None:
        """登记被测窗口与进程号（用于跨平台把焦点抢回来）。"""
        self.target = window
        self.pid = pid

    def ensure_foreground(self, context: str = "") -> None:
        """把焦点还给 Lumen。

        三平台都要做：E2E 中途会打开系统默认程序（双击打开文件）、弹系统面板，
        之后键盘事件就打给了别的应用（macOS 上 `exit_to_home` 就是这么失败的）。
        """
        if self.target is None:
            return
        if IS_WINDOWS:
            self._windows_activate(context)
        elif IS_MACOS:
            if not self.pid:
                return
            subprocess.run(
                [
                    "osascript",
                    "-e",
                    "tell application \"System Events\" to set frontmost of "
                    f"(first process whose unix id is {self.pid}) to true",
                ],
                capture_output=True,
                timeout=20,
            )
        else:
            xdotool = shutil.which("xdotool")
            if xdotool and str(self.target.handle).isdigit():
                subprocess.run(
                    [xdotool, "windowactivate", "--sync", str(self.target.handle)],
                    capture_output=True,
                    timeout=20,
                )

    def _windows_activate(self, context: str) -> None:
        user32 = self.user32
        hwnd = self.target.handle
        # 先确认应用还在处理消息：卡死的窗口会「接受」激活与注入、但什么都不做，
        # 那样每个用例都会报「输入错误」，把真正的根因埋掉。
        if not window_responding(hwnd):
            raise RuntimeError(
                f"Lumen 无响应：消息循环已卡死（{context or '输入前'}，hwnd={int(hwnd)}，"
                f"标题={_window_title(hwnd)}），注入的键鼠不会被处理"
            )
        foreground = user32.GetForegroundWindow()
        if foreground != hwnd:
            user32.ShowWindow(hwnd, 9)  # SW_RESTORE
            user32.SetForegroundWindow(hwnd)
        # 即使已经是前台窗口，键盘焦点也可能不在它身上（消息只发给线程的焦点窗口），
        # 所以统一通过 AttachThreadInput + SetFocus 把焦点钉在 Lumen 上。
        app_thread = user32.GetWindowThreadProcessId(hwnd, None)
        own_thread = ctypes.windll.kernel32.GetCurrentThreadId()
        if app_thread and app_thread != own_thread:
            user32.AttachThreadInput(own_thread, app_thread, True)
            user32.BringWindowToTop(hwnd)
            user32.SetForegroundWindow(hwnd)
            user32.SetFocus(hwnd)
            user32.AttachThreadInput(own_thread, app_thread, False)
        else:
            user32.SetFocus(hwnd)
        if user32.GetForegroundWindow() != hwnd:
            log(
                f"激活失败（{context or '输入前'}）：前台={_window_title(user32.GetForegroundWindow())}"
            )
            return
        # 键盘消息只发给线程的焦点窗口，所以这里用 GetGUIThreadInfo 校验焦点，
        # 拿不到就再 SetFocus 一次。
        #
        # 以前这里还会「点一下标题栏」来确认焦点，但那个点击对 E2E 是真正的副作用：
        # 连续几次激活点击会被系统判成双击 → 最大化/还原来回切；在上一版实现里
        # 还会重入系统的拖动模态循环，把整个应用卡死（第六轮 Windows）。
        thread = user32.GetWindowThreadProcessId(hwnd, None)
        gui = _GUITHREADINFO()
        gui.cbSize = ctypes.sizeof(_GUITHREADINFO)
        focused = False
        if thread and user32.GetGUIThreadInfo(thread, ctypes.byref(gui)):
            focused = int(gui.hwndFocus or 0) == int(hwnd)
        if not focused:
            user32.SetFocus(hwnd)
            time.sleep(0.05)
            if thread and user32.GetGUIThreadInfo(thread, ctypes.byref(gui)):
                focused = int(gui.hwndFocus or 0) == int(hwnd)
        if not focused:
            log(f"焦点不在 Lumen 窗口上（{context or '输入前'}）：稍后按键可能不生效")

    # -- Windows 键鼠注入（唯一实现，全部走 40 字节 INPUT + SendInput） ----
    def _send_input(self, event, context: str) -> None:
        """发送一条 `INPUT` 并**校验** `SendInput` 的返回值。

        结构尺寸不对（把 KEYBDINPUT 当成整个 INPUT 只有 32 字节）时 SendInput
        不抛错、只返回 0，事件被静默丢弃；第四轮 Windows 全灭就是这个原因。
        这里把返回值当硬约束：只要不是 1 就直接失败，不再「看起来发了」。
        """
        ctypes.set_last_error(0)
        sent = self.user32.SendInput(
            1, ctypes.cast(ctypes.byref(event), ctypes.c_void_p), ctypes.sizeof(event)
        )
        if sent != 1:
            self.send_failures += 1
            raise RuntimeError(
                f"SendInput 失败（{context}）：sent={sent} "
                f"last_error={ctypes.get_last_error()} sizeof={ctypes.sizeof(event)}"
            )

    def _keyboard_event(self, vk: int, is_down: bool, mode: str = "vk", char: str = "") -> None:
        """注入一条键盘事件。

        - `vk`（默认）：填 `wVk`，同时补 `wScan`，最贴近真实键盘；
        - `scancode`：只填扫描码（`KEYEVENTF_SCANCODE`），兼容性对照；
        - `unicode`：`KEYEVENTF_UNICODE`，仅作诊断（GPUI 的 Windows 后端不读它）。
        """
        event = _INPUT()
        event.type = 1  # INPUT_KEYBOARD
        ki = event.u.ki
        if mode == "unicode":
            ki.wVk = 0
            ki.wScan = ord(char)
            ki.dwFlags = 0x0004  # KEYEVENTF_UNICODE
        elif mode == "scancode":
            ki.wVk = 0
            ki.wScan = self.user32.MapVirtualKeyW(vk, 0)  # MAPVK_VK_TO_VSC
            ki.dwFlags = 0x0008  # KEYEVENTF_SCANCODE
        else:
            ki.wVk = vk
            ki.wScan = self.user32.MapVirtualKeyW(vk, 0)
            ki.dwFlags = 0
        if vk in _WINDOWS_EXTENDED_VK:
            ki.dwFlags |= 0x0001  # KEYEVENTF_EXTENDEDKEY
        if not is_down:
            ki.dwFlags |= 0x0002  # KEYEVENTF_KEYUP
        self._send_input(event, f"键盘 {mode} vk={vk:#04x} down={is_down}")

    def _windows_mouse(
        self,
        x: int,
        y: int,
        flags: int,
        button: int = 1,
        clicks: int = 1,
        wheel: int = 0,
    ) -> None:
        """真实鼠标事件：`SetCursorPos` 定位 + 40 字节 `INPUT` 注入按键。

        flags 为 0 表示「只移动」（SetCursorPos 本身就会让窗口收到 WM_MOUSEMOVE）。
        """
        self.user32.SetCursorPos(int(x), int(y))
        if flags == 0:
            return
        event = _INPUT()
        event.type = 0  # INPUT_MOUSE
        event.u.mi.dx = 0
        event.u.mi.dy = 0
        event.u.mi.dwFlags = flags
        event.u.mi.mouseData = (wheel & 0xFFFFFFFF) if wheel else 0
        self._send_input(event, f"鼠标 flags={flags:#06x}")

    def send_text(self, text: str, mode: str = "vk") -> None:
        """逐字符注入文本（Windows）。

        `vk` 是**唯一在真机上验证过能送达 GPUI 并被根视图处理**的方式；
        `scancode` / `unicode` 只用于 `keyboard_layers()` 的分层诊断。
        """
        for char in text:
            if mode == "unicode":
                self._keyboard_event(0, True, "unicode", char)
                self._keyboard_event(0, False, "unicode", char)
                time.sleep(0.01)
                continue
            entry = _windows_char_key(char)
            if entry is None:
                raise RuntimeError(f"Windows 键位表缺少字符：{char!r}")
            vk, shift = entry
            if shift:
                self._keyboard_event(_windows_vk("shift"), True, mode)
            self._keyboard_event(vk, True, mode)
            self._keyboard_event(vk, False, mode)
            if shift:
                self._keyboard_event(_windows_vk("shift"), False, mode)
            time.sleep(0.012)

    def hotkey(self, spec: str, delay: float = 0.06) -> None:
        """`ctrl+shift+1` / `alt+3` / `ctrl+a` 这样的组合键。"""
        parts = [part.strip().lower() for part in spec.split("+") if part.strip()]
        if not parts:
            return
        key = parts[-1]
        modifiers = parts[:-1]
        if IS_WINDOWS:
            self.ensure_foreground(spec)
            for modifier in modifiers:
                self._keyboard_event(_windows_vk(modifier), True)
                time.sleep(0.02)
            self._keyboard_event(_windows_vk(key), True)
            time.sleep(0.02)
            self._keyboard_event(_windows_vk(key), False)
            time.sleep(0.02)
            for modifier in reversed(modifiers):
                self._keyboard_event(_windows_vk(modifier), False)
                time.sleep(0.02)
            return
        if IS_MACOS:
            flags = 0
            for modifier in modifiers:
                flags |= {
                    "cmd": self.quartz.kCGEventFlagMaskCommand,
                    "ctrl": self.quartz.kCGEventFlagMaskControl,
                    "alt": self.quartz.kCGEventFlagMaskAlternate,
                    "shift": self.quartz.kCGEventFlagMaskShift,
                }[modifier]
            code = self._keycodes[key]
            for is_down in (True, False):
                event = self.quartz.CGEventCreateKeyboardEvent(None, code, is_down)
                self.quartz.CGEventSetFlags(event, flags)
                self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, event)
                time.sleep(delay)
            return
        keysym = {
            "ctrl": "Control_L",
            "shift": "Shift_L",
            "alt": "Alt_L",
            "cmd": "Super_L",
        }
        pressed = []
        for modifier in modifiers:
            code = self._keycode(self.display, self._keysym(keysym[modifier].encode()))
            self.xtst.XTestFakeKeyEvent(self.display, code, True, 0)
            pressed.append(code)
        # X11 的 keysym 名称是 "Return" / "BackSpace" 这类，直接用 "enter" 会得到 NoSymbol，
        # 事件到应用里变成 `nosymbol`，回车就失效了。
        name = keysym.get(key, _x11_key_name(key))
        code = self._keycode(self.display, self._keysym(name.encode()))
        if code == 0:
            raise RuntimeError(f"X11 找不到按键 {key}（keysym 名称 {name}）")
        self.xtst.XTestFakeKeyEvent(self.display, code, True, 0)
        self.x11.XFlush(self.display)
        time.sleep(delay)
        self.xtst.XTestFakeKeyEvent(self.display, code, False, 0)
        for code in reversed(pressed):
            self.xtst.XTestFakeKeyEvent(self.display, code, False, 0)
        self.x11.XFlush(self.display)
        time.sleep(delay)

    def type_text(self, text: str) -> None:
        """逐字符输入（ASCII 走真实键码，非 ASCII 走系统剪贴板）。"""
        if IS_WINDOWS:
            self.ensure_foreground("输入文本")
            if all(ord(char) < 128 for char in text):
                # vk/scancode 是验证过能送达 GPUI 的方式（unicode 模式只留作诊断）。
                self.send_text(text, "vk")
            else:
                # 非 ASCII：写系统剪贴板再发真实的 Ctrl+V（应用走粘贴分支）。
                subprocess.run(
                    ["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"],
                    capture_output=True,
                    timeout=20,
                )
                self.hotkey("ctrl+v")
                time.sleep(0.1)
            return
        if IS_MACOS:
            if all(ord(char) < 128 for char in text):
                self._mac_type_ascii(text)
            else:
                # 中文/emoji 没有稳定的键码：写系统剪贴板再按 ⌘V（应用会走粘贴分支）。
                subprocess.run(["pbcopy"], input=text.encode("utf-8"), check=True)
                self.hotkey("cmd+v")
                time.sleep(0.1)
            return
        if not all(ord(char) < 128 for char in text):
            # 中文/emoji 走剪贴板 + 真实 Ctrl+V：xdotool type 在无输入法环境里会丢字，
            # 且 locale 缺失时直接失败；粘贴路径由 `input_component` 用例单独覆盖。
            self._linux_paste(text)
            return
        xdotool = shutil.which("xdotool")
        if xdotool:
            # xdotool 按当前 locale 解释参数：LC_ALL 指向缺失的中文 locale 时，
            # 非 ASCII 文本会直接失败（退出码 1）。固定到 UTF-8 locale 再敲。
            env = os.environ.copy()
            env["LC_ALL"] = "C.UTF-8"
            env["LANG"] = "C.UTF-8"
            result = subprocess.run(
                [xdotool, "type", "--clearmodifiers", "--delay", "12", "--", text],
                capture_output=True,
                text=True,
                env=env,
            )
            if result.returncode != 0:
                raise RuntimeError(
                    f"xdotool type 失败（{result.returncode}）：{result.stderr.strip()}"
                )
        else:
            raise RuntimeError("Linux 上输入文本需要 xdotool")

    def _linux_paste(self, text: str) -> None:
        """Linux：写系统剪贴板再发真实 Ctrl+V（中文/emoji 没有可靠键码）。"""
        payload = text.encode("utf-8")
        xclip = shutil.which("xclip")
        xsel = shutil.which("xsel")
        if xclip:
            subprocess.run(
                [xclip, "-selection", "clipboard"], input=payload, check=True, timeout=10
            )
        elif xsel:
            subprocess.run(
                [xsel, "--clipboard", "--input"], input=payload, check=True, timeout=10
            )
        else:
            raise RuntimeError("Linux 上粘贴中文需要 xclip 或 xsel")
        self.hotkey("ctrl+v")
        time.sleep(0.2)

    def _mac_type_ascii(self, text: str) -> None:
        """按物理键码逐个敲字符。

        GPUI 的 macOS 后端用 `NSEvent.keyCode` + `UCKeyTranslate` 算字符，
        不读 `CGEventKeyboardSetUnicodeString` 写入的内容；用「keyCode 0 + Unicode 串」
        打字会全部变成 `a`。所以这里必须发真实键码（必要时带 Shift）。
        """
        for char in text:
            entry = _mac_ascii_key(char)
            if entry is None:
                raise RuntimeError(f"macOS 键位表缺少字符：{char!r}")
            code, shift = entry
            flags = self.quartz.kCGEventFlagMaskShift if shift else 0
            for is_down in (True, False):
                event = self.quartz.CGEventCreateKeyboardEvent(None, code, is_down)
                # 必须每个事件都显式设置 flags：漏掉 shift=0 的那次会让 Shift
                # 粘在后续字符上（首轮 macOS 把 `/Users/...` 输成 `?RUNNER?...`）。
                self.quartz.CGEventSetFlags(event, flags)
                self.quartz.CGEventPost(self.quartz.kCGHIDEventTap, event)
            time.sleep(0.012)

    def key(self, name: str) -> None:
        self.hotkey(name)

def _x11_key_name(key: str) -> str:
    """把按键名换成 X11 keysym 名称（`enter` → `Return` 等）。"""
    return {
        "enter": "Return",
        "return": "Return",
        "escape": "Escape",
        "esc": "Escape",
        "tab": "Tab",
        "space": "space",
        "backspace": "BackSpace",
        "delete": "Delete",
        "insert": "Insert",
        "left": "Left",
        "right": "Right",
        "up": "Up",
        "down": "Down",
        "home": "Home",
        "end": "End",
        "pageup": "Prior",
        "pagedown": "Next",
        "f5": "F5",
    }.get(key, key)


def _mac_ascii_key(char: str) -> tuple[int, bool] | None:
    """US 布局下 ASCII 字符 → (虚拟键码, 是否按 Shift)。"""
    base = {
        "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
        "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
        "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24,
        "9": 25, "7": 26, "-": 27, "8": 28, "0": 29, "]": 30,
        "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "l": 37, "j": 38,
        "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47,
        " ": 49, "`": 50,
    }
    shifted = {
        "_": 27, ":": 41, "\"": 39, "|": 42, "<": 43, "?": 44, ">": 47,
        "~": 50, "{": 33, "}": 30, "+": 24, "!": 18, "@": 19, "#": 20, "$": 21,
        "%": 23, "^": 22, "&": 28, "*": 29, "(": 25, ")": 29,
    }
    if char in base:
        return base[char], False
    if char in shifted:
        code = shifted[char]
        # 数字行的 ( ) 与 0/9 共用键位，这里直接按字符本身判断更可靠。
        if char == "(":
            return 25, True
        if char == ")":
            return 29, True
        return code, True
    if char.isalpha() and char.isupper():
        return base[char.lower()], True
    return None


# 需要带 KEYEVENTF_EXTENDEDKEY 的虚拟键（方向键、Home/End 等）。
_WINDOWS_EXTENDED_VK = {0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2D, 0x2E}


def _window_title(hwnd: int) -> str:
    """按句柄取窗口标题（用于日志与失败证据）。"""
    if not hwnd:
        return "<none>"
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    # 句柄在 x64 上可能超出 32 位：不声明签名会被 ctypes 截断/报错。
    user32.GetWindowTextLengthW.argtypes = [ctypes.c_void_p]
    user32.GetWindowTextLengthW.restype = ctypes.c_int
    user32.GetWindowTextW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_int]
    user32.GetWindowTextW.restype = ctypes.c_int
    hwnd = ctypes.c_void_p(int(hwnd))
    length = user32.GetWindowTextLengthW(hwnd)
    if length <= 0:
        return "<untitled>"
    buffer = ctypes.create_unicode_buffer(length + 1)
    user32.GetWindowTextW(hwnd, buffer, length + 1)
    return buffer.value


class _MOUSEINPUT(ctypes.Structure):
    _fields_ = [
        ("dx", ctypes.c_long),
        ("dy", ctypes.c_long),
        ("mouseData", ctypes.c_ulong),
        ("dwFlags", ctypes.c_ulong),
        ("time", ctypes.c_ulong),
        ("dwExtraInfo", ctypes.c_void_p),
    ]


class _KEYBDINPUT(ctypes.Structure):
    _fields_ = [
        ("wVk", ctypes.c_ushort),
        ("wScan", ctypes.c_ushort),
        ("dwFlags", ctypes.c_ulong),
        ("time", ctypes.c_ulong),
        ("dwExtraInfo", ctypes.c_void_p),
    ]


class _HARDWAREINPUT(ctypes.Structure):
    _fields_ = [
        ("uMsg", ctypes.c_ulong),
        ("wParamL", ctypes.c_ushort),
        ("wParamH", ctypes.c_ushort),
    ]


class _INPUTUNION(ctypes.Union):
    _fields_ = [("mi", _MOUSEINPUT), ("ki", _KEYBDINPUT), ("hi", _HARDWAREINPUT)]


class _INPUT(ctypes.Structure):
    """`INPUT` 必须用联合体定义：只写 KEYBDINPUT 会少 8 字节填充。"""

    _fields_ = [("type", ctypes.c_ulong), ("u", _INPUTUNION)]


if IS_WINDOWS:
    # Win32 要求 `INPUT` 的 cbSize 与联合体对齐后的尺寸一致；x64 是 40 字节。
    # 少 8 字节会让 SendInput 静默失败（第四轮 Windows 全灭就是这个原因）。
    _expected_input_size = 40 if ctypes.sizeof(ctypes.c_void_p) == 8 else 28
    assert ctypes.sizeof(_INPUT) == _expected_input_size, (
        f"INPUT 结构尺寸 {ctypes.sizeof(_INPUT)} != {_expected_input_size}"
    )


def _windows_char_key(char: str) -> tuple[int, bool] | None:
    """字符 → (虚拟键码, 是否需要 Shift)，由 `VkKeyScanW` 按当前键盘布局解析。

    不能自己硬编码：`/`、`_`、`:`、`Z` 这类字符要么换键位、要么需要 Shift，
    手写表在 runner 的非 US 布局上会打出别的字符。
    """
    if not IS_WINDOWS:
        return None
    scan = ctypes.windll.user32.VkKeyScanW(ord(char))
    if scan in (-1, 0xFFFF):
        return None
    vk = scan & 0xFF
    shift = bool((scan >> 8) & 0x01)
    return vk, shift


def foreground_title() -> str:
    """当前前台窗口标题（Windows 上用于确认键盘打给了谁）。"""
    if IS_WINDOWS:
        try:
            return _window_title(ctypes.windll.user32.GetForegroundWindow())
        except Exception:  # noqa: BLE001
            return ""
    return ""


def window_responding(hwnd, timeout_ms: int = 1500) -> bool:
    """窗口是否还在处理消息（`SendMessageTimeoutW(WM_NULL)`，不会把自己卡住）。

    应用一旦卡在模态循环里就再也回不到正常消息循环，这时注入的键鼠全部石沉
    大海，症状和「注入失败」完全一样。第五轮 Windows 双击标题栏后整轮 18 个
    用例都栽在这里，必须先能把这个状态单独识别出来。
    """
    if not IS_WINDOWS or not hwnd:
        return True
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.SendMessageTimeoutW.argtypes = [
        ctypes.c_void_p,
        ctypes.c_uint,
        ctypes.c_size_t,
        ctypes.c_ssize_t,
        ctypes.c_uint,
        ctypes.c_uint,
        ctypes.POINTER(ctypes.c_size_t),
    ]
    user32.SendMessageTimeoutW.restype = ctypes.c_ssize_t
    result = ctypes.c_size_t()
    # SMTO_ABORTIFHUNG(0x0002)：目标不处理消息就立刻返回，而不是干等。
    ok = user32.SendMessageTimeoutW(
        ctypes.c_void_p(int(hwnd)), 0x0000, 0, 0, 0x0002, timeout_ms, ctypes.byref(result)
    )
    return bool(ok)


def _windows_vk(key: str) -> int:
    mapping = {
        "ctrl": 0x11,
        "shift": 0x10,
        "alt": 0x12,
        "cmd": 0x5B,
        "enter": 0x0D,
        "return": 0x0D,
        "tab": 0x09,
        "escape": 0x1B,
        "esc": 0x1B,
        "space": 0x20,
        "backspace": 0x08,
        "delete": 0x2E,
        "left": 0x25,
        "up": 0x26,
        "right": 0x27,
        "down": 0x28,
        "home": 0x24,
        "end": 0x23,
        "f5": 0x74,
    }
    if key in mapping:
        return mapping[key]
    if len(key) == 1:
        scan = ctypes.windll.user32.VkKeyScanW(ord(key))
        return scan & 0xFF
    raise KeyError(f"未知按键：{key}")


def _mac_keycodes() -> dict[str, int]:
    return {
        "a": 0,
        "s": 1,
        "d": 2,
        "f": 3,
        "h": 4,
        "g": 5,
        "z": 6,
        "x": 7,
        "c": 8,
        "v": 9,
        "b": 11,
        "q": 12,
        "w": 13,
        "e": 14,
        "r": 15,
        "y": 16,
        "t": 17,
        "1": 18,
        "2": 19,
        "3": 20,
        "4": 21,
        "6": 22,
        "5": 23,
        "9": 25,
        "7": 26,
        "8": 28,
        "0": 29,
        "o": 31,
        "u": 32,
        "i": 34,
        "p": 35,
        "enter": 36,
        "return": 36,
        "l": 37,
        "j": 38,
        "k": 40,
        "n": 45,
        "m": 46,
        "tab": 48,
        "space": 49,
        "backspace": 51,
        "escape": 53,
        "esc": 53,
        "left": 123,
        "right": 124,
        "down": 125,
        "up": 126,
        "home": 115,
        "end": 119,
        "delete": 117,
    }


# ---------------------------------------------------------------------------
# 截图 / 录屏
# ---------------------------------------------------------------------------


def screen_size() -> tuple[int, int]:
    override = os.environ.get("E2E_SCREEN")
    if override and "x" in override:
        width, height = override.lower().split("x", 1)
        return int(width), int(height)
    if IS_WINDOWS:
        user32 = ctypes.windll.user32
        return user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)
    if IS_MACOS:
        try:
            import Quartz  # type: ignore

            main = Quartz.CGMainDisplayID()
            return Quartz.CGDisplayPixelsWide(main), Quartz.CGDisplayPixelsHigh(main)
        except Exception:  # noqa: BLE001
            return 1920, 1080
    result = subprocess.run(["xrandr", "--current"], capture_output=True, text=True)
    for line in result.stdout.splitlines():
        if " connected" in line and "x" in line:
            # 形如 `1600x1000+0+0` 或 `1920x1080+0+0`，先砍掉偏移再拆宽高。
            part = line.split()[2].split("+", 1)[0].rstrip("*")
            if "x" in part:
                width, height = part.split("x")[:2]
                try:
                    return int(width), int(height)
                except ValueError:
                    continue
    return 1920, 1080


class Screenshot:
    """截图。

    截图是失败用例唯一的视觉证据，所以这里逐级兜底，并且把**每种手段的失败原因**
    都记下来：之前 `capture()` 只剩一个 ffmpeg 分支、后面接的是 `return None`，
    ffmpeg 参数一错就静默返回 None，artifact 里自然一个 png 都没有。
    """

    def __init__(self, out_dir: Path) -> None:
        self.out_dir = out_dir
        self.out_dir.mkdir(parents=True, exist_ok=True)
        self.failures: list[str] = []

    def capture(self, name: str) -> Path | None:
        path = self.out_dir / f"{name}.png"
        try:
            path.unlink()
        except OSError:
            pass
        attempts = [("ffmpeg", self._capture_ffmpeg)]
        if IS_WINDOWS:
            attempts.append(("powershell", self._capture_powershell))
        attempts.append(("pyautogui", self._capture_pyautogui))
        attempts.append(("imagegrab", self._capture_imagegrab))
        for method, attempt in attempts:
            recorded = len(self.failures)
            try:
                if attempt(path) and path.exists() and path.stat().st_size > 0:
                    return path
                if len(self.failures) == recorded:
                    self.failures.append(f"{method}: 未生成有效图片")
            except Exception as error:  # noqa: BLE001 - 换下一种手段
                self.failures.append(f"{method}: {error}")
        log(f"截图失败：{name}（{self.failures[-3:]}）")
        return None

    def _capture_ffmpeg(self, path: Path) -> bool:
        ffmpeg = shutil.which("ffmpeg")
        if not ffmpeg:
            self.failures.append("ffmpeg: 未安装")
            return False
        command = _capture_command(ffmpeg, path)
        if not command:
            return False
        result = subprocess.run(command, capture_output=True, text=True, timeout=60)
        if result.returncode != 0:
            detail = (result.stderr or "").strip().splitlines()
            self.failures.append(f"ffmpeg: rc={result.returncode} {detail[-1] if detail else ''}")
            return False
        return path.exists() and path.stat().st_size > 0

    def _capture_powershell(self, path: Path) -> bool:
        """Windows 兜底：直接用 .NET 的 CopyFromScreen（不依赖 ffmpeg 的 gdigrab）。"""
        script = (
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;"
            "$b=[System.Windows.Forms.SystemInformation]::VirtualScreen;"
            "$bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height;"
            "$g=[System.Drawing.Graphics]::FromImage($bmp);"
            "$g.CopyFromScreen($b.Left,$b.Top,0,0,$bmp.Size);"
            f"$bmp.Save('{path}',[System.Drawing.Imaging.ImageFormat]::Png);"
            "$g.Dispose();$bmp.Dispose()"
        )
        result = subprocess.run(
            ["powershell", "-NoProfile", "-STA", "-Command", script],
            capture_output=True,
            text=True,
            timeout=60,
        )
        if result.returncode != 0:
            self.failures.append(f"powershell: rc={result.returncode}")
            return False
        return path.exists() and path.stat().st_size > 0

    def _capture_pyautogui(self, path: Path) -> bool:
        import pyautogui  # type: ignore

        pyautogui.screenshot().save(path)
        return True

    def _capture_imagegrab(self, path: Path) -> bool:
        from PIL import ImageGrab  # type: ignore

        ImageGrab.grab().save(path)
        return True

    def annotate(self, source: Path, points: list[tuple[int, int, str]], name: str) -> Path | None:
        """在截图上标出「实际点击的绝对坐标」，用来核对 DPI/阴影偏移。"""
        try:
            from PIL import Image, ImageDraw  # type: ignore
        except Exception:  # noqa: BLE001 - 没装 Pillow 就退回原图
            target = self.out_dir / f"{name}.png"
            shutil.copy2(source, target)
            return target
        image = Image.open(source).convert("RGB")
        draw = ImageDraw.Draw(image)
        for x, y, label in points:
            draw.line((x - 18, y, x + 18, y), fill=(255, 0, 0), width=3)
            draw.line((x, y - 18, x, y + 18), fill=(255, 0, 0), width=3)
            draw.ellipse((x - 8, y - 8, x + 8, y + 8), outline=(255, 0, 0), width=3)
            draw.text((x + 12, y + 10), label, fill=(255, 0, 0))
        target = self.out_dir / f"{name}.png"
        image.save(target)
        return target


def _capture_command(ffmpeg: str, path: Path) -> list[str] | None:
    """单帧截图命令。

    `-frames:v 1` 是**输出**选项，必须放在 `-i` 之后；放在输入端 ffmpeg 会报
    「Option frames:v ... cannot be applied to input url」并直接退出——这正是
    前几轮 Windows/macOS artifact 里没有 screenshots 的原因。
    """
    if IS_WINDOWS:
        return [
            ffmpeg,
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "gdigrab",
            "-i",
            "desktop",
            "-frames:v",
            "1",
            "-y",
            str(path),
        ]
    if IS_MACOS:
        return [
            ffmpeg,
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "avfoundation",
            "-i",
            "1:none",
            "-frames:v",
            "1",
            "-y",
            str(path),
        ]
    width, height = screen_size()
    return [
        ffmpeg,
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "x11grab",
        "-video_size",
        f"{width}x{height}",
        "-i",
        os.environ.get("DISPLAY", ":99"),
        "-frames:v",
        "1",
        "-y",
        str(path),
    ]


class Recorder:
    """全程录屏。

    - Windows/Linux：ffmpeg 实时抓屏（gdigrab / x11grab）。
    - macOS：`avfoundation` 在无显示器的 runner 上会产出 0 字节文件，
      所以改用 `screencapture -x` 定时抓帧，结束后用 ffmpeg 合成 mp4。
    - 兜底：任何平台只要最终 mp4 缺失/为空，就用运行期间的截图拼一段可播放视频。
    """

    def __init__(self, out_dir: Path, name: str, shots_dir: Path | None = None) -> None:
        self.out_dir = out_dir
        self.out_dir.mkdir(parents=True, exist_ok=True)
        self.path = self.out_dir / f"{name}.mp4"
        self.frames_dir = self.out_dir / f"{name}-frames"
        self.process: subprocess.Popen | None = None
        self.shots_dir = shots_dir
        self.error: str | None = None
        self.notes: list[str] = []
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None

    # -- 生命周期 ---------------------------------------------------------
    def start(self) -> None:
        ffmpeg = shutil.which("ffmpeg")
        if not ffmpeg:
            self.error = "缺少 ffmpeg，无法录像"
            return
        if IS_MACOS:
            if shutil.which("screencapture"):
                self._start_frames()
            else:
                self._start_ffmpeg(ffmpeg, ["-f", "avfoundation", "-framerate", "15", "-i", "1:none"])
            return
        if IS_WINDOWS:
            args = ["-f", "gdigrab", "-framerate", "15", "-i", "desktop"]
        else:
            width, height = screen_size()
            args = [
                "-f",
                "x11grab",
                "-framerate",
                "15",
                "-video_size",
                f"{width}x{height}",
                "-i",
                os.environ.get("DISPLAY", ":99"),
            ]
        self._start_ffmpeg(ffmpeg, args)

    def stop(self) -> str | None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=10)
            self._thread = None
        if self.process:
            self._stop_ffmpeg()

        if not self._is_playable():
            if self.frames_dir.exists():
                self._encode_frames()
        if not self._is_playable():
            # 最后的兜底：用运行期间留下的关键截图合成幻灯片，保证 artifact 里有视频。
            self._encode_slideshow()
        if self._is_playable():
            return None
        return self.error or "录像文件为空（ffmpeg 与截图合成都失败）"

    def _stop_ffmpeg(self) -> None:
        """让 ffmpeg 正常收尾。

        Windows 上 `send_signal(SIGINT)` 无效（进程不响应，继续写文件，
        artifact 上传时 moov 还没落盘）。统一改成向 stdin 发 `q`，
        等它自己退出；超时才 terminate / kill。
        """
        process = self.process
        self.process = None
        assert process is not None
        try:
            if process.stdin:
                process.stdin.write(b"q\n")
                process.stdin.flush()
                process.stdin.close()
        except Exception:  # noqa: BLE001 - 管道已断开说明进程已退出
            pass
        try:
            process.wait(timeout=15)
            return
        except subprocess.TimeoutExpired:
            pass
        # `q` 没生效：先温和终止，再强杀，确保不会留下孤儿进程。
        for action in (process.terminate, process.kill):
            try:
                action()
                process.wait(timeout=10)
                self.error = self.error or "ffmpeg 未响应 q，已强制结束（视频可能不完整）"
                return
            except subprocess.TimeoutExpired:
                continue
            except Exception as error:  # noqa: BLE001
                self.error = f"停止录像失败：{error}"
                return
        self.error = self.error or "ffmpeg 无法停止"

    # -- 实现 -------------------------------------------------------------
    def _is_playable(self) -> bool:
        """文件存在且 ffprobe 能读出视频流（缺 moov 的文件不算）。"""
        if not self.path.exists() or self.path.stat().st_size <= 1024:
            return False
        ffprobe = shutil.which("ffprobe")
        if not ffprobe:
            return True
        result = subprocess.run(
            [
                ffprobe,
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "csv=p=0",
                str(self.path),
            ],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0 or not result.stdout.strip():
            self.notes.append(f"ffprobe 判定不可播放：{result.stderr.strip()[:200]}")
            return False
        return True

    def _start_ffmpeg(self, ffmpeg: str, args: list[str]) -> None:
        command = [
            ffmpeg,
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            *args,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            str(self.path),
        ]
        try:
            self.process = subprocess.Popen(
                command,
                # ffmpeg 的交互式退出靠 stdin 上的 `q`（Windows 上 SIGINT 无效）。
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            time.sleep(1.0)
        except Exception as error:  # noqa: BLE001
            self.error = f"录像启动失败：{error}"
            self.process = None

    def _start_frames(self) -> None:
        """macOS：用 `screencapture` 定时抓帧（不依赖 avfoundation 设备枚举）。"""
        self.frames_dir.mkdir(parents=True, exist_ok=True)
        screencapture = shutil.which("screencapture")
        assert screencapture is not None
        sips = shutil.which("sips")

        def loop() -> None:
            index = 0
            while not self._stop.is_set():
                index += 1
                target = self.frames_dir / f"frame-{index:05d}.png"
                try:
                    subprocess.run(
                        [screencapture, "-x", "-t", "png", str(target)],
                        check=False,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        timeout=10,
                    )
                    # 缩到 1280 宽再编码：原始 Retina 截图会让帧目录上 GB。
                    if sips and target.exists():
                        subprocess.run(
                            [sips, "-Z", "1280", str(target)],
                            check=False,
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            timeout=10,
                        )
                except Exception:  # noqa: BLE001 - 抓帧失败不应中断用例
                    pass
                self._stop.wait(0.6)

        self._thread = threading.Thread(target=loop, daemon=True, name="e2e-frames")
        self._thread.start()

    def _encode_frames(self) -> None:
        ffmpeg = shutil.which("ffmpeg")
        frames = sorted(self.frames_dir.glob("frame-*.png"))
        if not ffmpeg or not frames:
            self.notes.append("没有可用帧")
            return
        result = subprocess.run(
            [
                ffmpeg,
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-framerate",
                "3",
                "-i",
                str(self.frames_dir / "frame-%05d.png"),
                # 尺寸必须是偶数，否则 libx264 拒绝编码。
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                str(self.path),
            ],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0:
            self.notes.append(f"帧合成失败：{result.stderr.strip()[:400]}")
        else:
            # 帧目录可能上 GB，压成 mp4 后就没必要留着；失败时保留以便排查。
            shutil.rmtree(self.frames_dir, ignore_errors=True)

    def _encode_slideshow(self) -> None:
        """用关键截图拼一段 3 fps 的 mp4（保证 artifact 里一定有可播放视频）。"""
        ffmpeg = shutil.which("ffmpeg")
        shots = sorted(self.shots_dir.glob("*.png")) if self.shots_dir else []
        if not ffmpeg or not shots:
            self.notes.append("没有可用截图")
            return
        seq = self.out_dir / "slideshow"
        seq.mkdir(parents=True, exist_ok=True)
        for index, shot in enumerate(shots, start=1):
            shutil.copy2(shot, seq / f"shot-{index:05d}.png")
        result = subprocess.run(
            [
                ffmpeg,
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-framerate",
                "3",
                "-i",
                str(seq / "shot-%05d.png"),
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                str(self.path),
            ],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0:
            self.notes.append(f"截图合成失败：{result.stderr.strip()[:400]}")
        else:
            self.notes.append("录像由关键截图合成（ffmpeg 实时抓屏不可用）")


# ---------------------------------------------------------------------------
# 权限探测（macOS TCC / Linux 显示）
# ---------------------------------------------------------------------------


def permission_report() -> dict:
    report: dict = {"platform": platform.platform()}
    if IS_MACOS:
        try:
            import ApplicationServices  # type: ignore
            import Quartz  # type: ignore

            report["accessibility"] = bool(ApplicationServices.AXIsProcessTrusted())
            if hasattr(Quartz, "CGPreflightScreenCaptureAccess"):
                report["screen_recording"] = bool(Quartz.CGPreflightScreenCaptureAccess())
            else:
                report["screen_recording"] = None
        except Exception as error:  # noqa: BLE001
            report["error"] = f"无法探测 TCC 权限：{error}"
            report["accessibility"] = False
            report["screen_recording"] = False
    if IS_LINUX:
        report["display"] = os.environ.get("DISPLAY")
        report["xdotool"] = bool(shutil.which("xdotool"))
        report["ffmpeg"] = bool(shutil.which("ffmpeg"))
    if IS_WINDOWS:
        report["ffmpeg"] = bool(shutil.which("ffmpeg"))
    return report


def window_summary(window: Window | None) -> dict:
    if not window:
        return {"found": False, "title": None}
    return {
        "found": True,
        "title": window.title,
        "x": window.x,
        "y": window.y,
        "width": window.width,
        "height": window.height,
    }


class _GUITHREADINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", ctypes.c_ulong),
        ("flags", ctypes.c_ulong),
        ("hwndActive", ctypes.c_void_p),
        ("hwndFocus", ctypes.c_void_p),
        ("hwndCapture", ctypes.c_void_p),
        ("hwndMenuOwner", ctypes.c_void_p),
        ("hwndMoveSize", ctypes.c_void_p),
        ("hwndCaret", ctypes.c_void_p),
        ("rcCaret", ctypes.c_long * 4),
    ]


def windows_input_diagnostics(window: Window) -> dict:
    """一次性收集「输入到底有没有送到应用」的判断依据。

    首轮 Windows 失败时只能看到「什么都没发生」，无法区分是注入失败、
    前台/焦点不对，还是会话桌面隔离。这里把会话号、输入桌面名、前台与焦点窗口、
    SendInput 返回值、DPI 与两套窗口矩形全部记进报告。
    """
    if not IS_WINDOWS:
        return {}
    user32 = ctypes.windll.user32
    kernel32 = ctypes.windll.kernel32
    info: dict = {}
    session = ctypes.c_ulong()
    kernel32.ProcessIdToSessionId(kernel32.GetCurrentProcessId(), ctypes.byref(session))
    info["session_id"] = session.value

    # 当前线程能打开的「输入桌面」名字：Winlogon/Default 等。
    desktop = user32.OpenInputDesktop(0, False, 0x0001)
    if desktop:
        buffer = ctypes.create_unicode_buffer(256)
        needed = ctypes.c_ulong()
        user32.GetUserObjectInformationW(
            desktop, 2, buffer, ctypes.sizeof(buffer), ctypes.byref(needed)
        )
        info["input_desktop"] = buffer.value
        user32.CloseDesktop(desktop)
    else:
        info["input_desktop"] = f"<OpenInputDesktop 失败 err={ctypes.get_last_error()}>"

    foreground = user32.GetForegroundWindow()
    info["foreground"] = {
        "hwnd": int(foreground or 0),
        "title": _window_title(foreground),
        "pid": _window_pid(foreground),
    }
    info["target"] = {"hwnd": int(window.handle), "title": window.title}
    info["foreground_is_target"] = int(foreground or 0) == int(window.handle)

    thread = user32.GetWindowThreadProcessId(ctypes.c_void_p(window.handle), None)
    gui = _GUITHREADINFO()
    gui.cbSize = ctypes.sizeof(_GUITHREADINFO)
    if user32.GetGUIThreadInfo(thread, ctypes.byref(gui)):
        info["focus"] = {
            "hwndActive": int(gui.hwndActive or 0),
            "hwndFocus": int(gui.hwndFocus or 0),
            "focus_is_target": int(gui.hwndFocus or 0) == int(window.handle),
        }
    else:
        info["focus"] = "<GetGUIThreadInfo 失败>"

    # 两套矩形对照：GetWindowRect 含不可见边框，DWM 扩展边框才是肉眼看到的窗口。
    rect = _RECT()
    user32.GetWindowRect(ctypes.c_void_p(window.handle), ctypes.byref(rect))
    info["window_rect"] = [rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top]
    dwm = _RECT()
    try:
        ctypes.windll.dwmapi.DwmGetWindowAttribute(
            ctypes.c_void_p(window.handle), 9, ctypes.byref(dwm), ctypes.sizeof(dwm)
        )
        info["dwm_rect"] = [dwm.left, dwm.top, dwm.right - dwm.left, dwm.bottom - dwm.top]
    except Exception as error:  # noqa: BLE001
        info["dwm_rect"] = f"<{error}>"
    try:
        info["dpi"] = user32.GetDpiForWindow(ctypes.c_void_p(window.handle))
    except Exception:  # noqa: BLE001
        info["dpi"] = None

    # SendInput 的诊断探针：相对移动 1 像素（无副作用），看返回值与错误码。
    # 返回 0 基本就说明当前会话/完整性级别不允许注入输入。
    ctypes.set_last_error(0)
    probe = _mouse_input(1, 0, 0x0001)  # MOUSEEVENTF_MOVE（相对）
    sent = user32.SendInput(1, ctypes.byref(probe), ctypes.sizeof(probe))
    info["send_input_probe"] = {"sent": sent, "last_error": ctypes.get_last_error()}
    log(f"输入诊断：{json.dumps(info, ensure_ascii=False)}")
    return info


def _window_pid(hwnd) -> int | None:
    if not hwnd:
        return None
    pid = ctypes.c_ulong()
    ctypes.windll.user32.GetWindowThreadProcessId(ctypes.c_void_p(int(hwnd)), ctypes.byref(pid))
    return pid.value


def send_windows_click(x: int, y: int) -> dict:
    """点击并返回 SendInput 的返回值（0 表示注入被系统拒绝）。"""
    user32 = ctypes.windll.user32
    width = user32.GetSystemMetrics(78) or 1920
    height = user32.GetSystemMetrics(79) or 1080
    nx = int(x * 65535 / max(width - 1, 1))
    ny = int(y * 65535 / max(height - 1, 1))
    results = []
    for flags in (0x8003, 0x8001, 0x8005):  # move+down, up, move
        event = _mouse_input(nx, ny, flags)
        results.append(user32.SendInput(1, ctypes.byref(event), ctypes.sizeof(event)))
    return {"results": results, "last_error": ctypes.get_last_error()}


def _mouse_input(nx: int, ny: int, flags: int):
    event = _INPUT()
    event.type = 0
    event.u.mi.dx = nx
    event.u.mi.dy = ny
    event.u.mi.dwFlags = flags
    return event


def post_windows_key(hwnd: int, vk: int) -> bool:
    """诊断用：直接 PostMessage 一条 WM_KEYDOWN（不进入正式方案）。"""
    user32 = ctypes.windll.user32
    return bool(user32.PostMessageW(ctypes.c_void_p(hwnd), 0x0100, vk, 1))  # WM_KEYDOWN


def _find_window_by_class(fragment: str) -> int | None:
    """按窗口类名找可见窗口（记事本对照用）。"""
    user32 = ctypes.windll.user32
    found: list[int] = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def callback(hwnd, _lparam):
        if not user32.IsWindowVisible(hwnd):
            return True
        buffer = ctypes.create_unicode_buffer(256)
        user32.GetClassNameW(hwnd, buffer, 256)
        if fragment.lower() in buffer.value.lower() and user32.GetWindowTextLengthW(hwnd) > 0:
            found.append(int(hwnd))
        return True

    user32.EnumWindows(callback, 0)
    return found[0] if found else None


def launch_notepad() -> tuple[int | None, subprocess.Popen | None]:
    """开一个记事本当「键盘注入对照目标」。"""
    try:
        process = subprocess.Popen(["notepad.exe"])
    except OSError:
        return None, None
    for _ in range(40):
        hwnd = _find_window_by_class("Notepad")
        if hwnd:
            return hwnd, process
        time.sleep(0.25)
    return None, process


def notepad_state(hwnd: int) -> dict:
    """读取记事本标题与被输入的内容（Win11 记事本是子 RichEdit）。"""
    user32 = ctypes.windll.user32
    state = {"title": _window_title(hwnd)}
    edit = user32.FindWindowExW(ctypes.c_void_p(hwnd), None, "Edit", None)
    target = edit or hwnd
    length = user32.SendMessageW(ctypes.c_void_p(target), 0x000E, 0, 0)  # WM_GETTEXTLENGTH
    buffer = ctypes.create_unicode_buffer(max(int(length), 1) + 1)
    user32.SendMessageW(ctypes.c_void_p(target), 0x000D, len(buffer), ctypes.byref(buffer))
    state["text"] = buffer.value
    return state


def enum_process_windows(pid: int) -> list[dict]:
    """列出该进程的所有顶层窗口（含隐藏），带类名/标题/线程。"""
    user32 = ctypes.windll.user32
    windows: list[dict] = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def callback(hwnd, _lparam):
        owner = ctypes.c_ulong()
        thread = user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value != pid:
            return True
        class_buffer = ctypes.create_unicode_buffer(256)
        user32.GetClassNameW(hwnd, class_buffer, 256)
        windows.append(
            {
                "hwnd": int(hwnd),
                "class": class_buffer.value,
                "title": _window_title(hwnd),
                "tid": thread,
                "visible": bool(user32.IsWindowVisible(hwnd)),
            }
        )
        return True

    user32.EnumWindows(callback, 0)
    return windows


def process_threads(pid: int) -> list[int]:
    """进程线程列表（THREADENTRY32 快照）。"""
    kernel32 = ctypes.windll.kernel32

    class THREADENTRY32(ctypes.Structure):
        _fields_ = [
            ("dwSize", ctypes.c_ulong),
            ("cntUsage", ctypes.c_ulong),
            ("th32ThreadID", ctypes.c_ulong),
            ("th32OwnerProcessID", ctypes.c_ulong),
            ("tpBasePri", ctypes.c_long),
            ("tpDeltaPri", ctypes.c_long),
            ("dwFlags", ctypes.c_ulong),
        ]

    snapshot = kernel32.CreateToolhelp32Snapshot(0x00000004, 0)
    if snapshot == -1:
        return []
    entry = THREADENTRY32()
    entry.dwSize = ctypes.sizeof(THREADENTRY32)
    threads = []
    ok = kernel32.Thread32First(snapshot, ctypes.byref(entry))
    while ok:
        if entry.th32OwnerProcessID == pid:
            threads.append(entry.th32ThreadID)
        ok = kernel32.Thread32Next(snapshot, ctypes.byref(entry))
    kernel32.CloseHandle(snapshot)
    return threads
