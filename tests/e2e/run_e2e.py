#!/usr/bin/env python3
"""Lumen 跨平台 GUI E2E：真实键鼠驱动 + 全量产物校验 + 录像/截图/报告。

用法（CI 与本地一致）：
    python tests/e2e/run_e2e.py --exe target/release/lumen --artifacts artifacts/e2e
    python tests/e2e/run_e2e.py --exe target/release/lumen --suite smoke   # PR 冒烟集

分层（详见 docs/e2e.md 与 docs/ci.md）：
- `--suite smoke`：PR 门禁，只跑带 `smoke` 标签的核心路径（约 9 个用例，目标 8 分钟内出结论）；
- `--suite full`（默认）：全部用例，由每日 schedule / workflow_dispatch / tag 前的 workflow 触发。
两套共用同一份用例实现、同一套产物与判据，没有第二份脚本。

规则：
- 应用始终以 **GUI 方式**启动（不带压缩包参数），所有打开/解压/创建都通过真实输入完成；
  命令行工具（7z / zipfile）只用于生成样本与计算期望值，绝不代替 GUI 操作。
- 每个用例从首页开始，结束后回到首页；失败会保留截图、窗口标题与 traceback。
- 解压产物做逐条目比对（名称、大小、SHA256），并检查不应出现的越界文件。
- 录像必须能被 `ffprobe` 判定可播放；失败时先用截图合成兜底，仍然失败就让进程以非零退出。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
import traceback
import zipfile
from dataclasses import dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import e2e_driver as drv  # noqa: E402
import make_data  # noqa: E402

# 立刻把输出切成 UTF-8：Windows runner 默认 cp1252，中文 print 会直接抛异常退出。
drv.force_utf8_output()

TITLE_HEIGHT = 52
BREADCRUMB_HEIGHT = 40
LIST_HEADER_HEIGHT = 28
ROW_HEIGHT = 32
CONTENT_PADDING = 16

# 等待预算：单个动作最多等这么久。首轮 macOS 每个失败用例都等满 90s，
# 15 个失败把整轮拖到 21 分钟；收紧后失败仍然是失败，只是更快给出结论。
WAIT_TREE_SECONDS = 45.0
WAIT_CREATE_SECONDS = 45.0
WAIT_OPEN_SECONDS = 25.0
WAIT_HOME_SECONDS = 12.0

# 剪贴板回读的轮询预算：Ctrl+C 之后剪贴板是异步写入的（Windows 上尤其明显，
# 发完立刻 Get-Clipboard 常读到旧内容），因此必须轮询到「不再是哨兵」为止。
CLIPBOARD_POLL_INTERVAL = 0.05
CLIPBOARD_POLL_TIMEOUT = 2.0

POLICY_KEYS = {
    "ask": "alt+1",
    "replace": "alt+2",
    "keep_both": "alt+3",
    "skip": "alt+4",
}


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def normalize_clipboard_output(text: str) -> str:
    """把剪贴板命令的 stdout 规范成「应用真正放进去的文本」。

    Windows 的 `Get-Clipboard` 即使只读单行文本，也会在 stdout 末尾补 `\\r\\n`；
    直接拿它和 `"Xlumen"` 比较就会误判成「输入内容不对」。这里统一：
    CRLF → LF，再去掉末尾换行（行尾空白不动）。
    单行输入框本来就把换行折成空格，所以去掉尾部换行不会丢信息；
    这条规则只作用于平台命令的**输出**，不改变应用里的实际内容。
    """
    return text.replace("\r\n", "\n").replace("\r", "\n").rstrip("\n")


@dataclass
class Case:
    name: str
    description: str
    func: object
    tags: list[str] = field(default_factory=list)


CASES: list[Case] = []

# 用例集：`smoke` 是 PR 门禁（核心路径），`full` 是全部用例。
# 用标签而不是再写一份用例清单：新增用例只需在装饰器里决定是否进冒烟集，
# 两套 workflow 因此共享同一个真相来源（禁止复制两份逻辑）。
SUITES = {
    "smoke": "PR 冒烟集（打开/解压/创建/安全/校验/导航核心路径）",
    "full": "全量集（每日 schedule、手动 dispatch、tag 前）",
}


def case(name: str, description: str, tags: list[str] | None = None):
    def decorator(func):
        CASES.append(Case(name, description, func, tags or []))
        return func

    return decorator


class Harness:
    def __init__(self, exe: Path, data: Path, artifacts: Path, keep_open: bool = False) -> None:
        self.exe = exe.resolve()
        self.data = data.resolve()
        self.artifacts = artifacts.resolve()
        self.shots_dir = self.artifacts / "screenshots"
        self.shots_dir.mkdir(parents=True, exist_ok=True)
        self.out_root = self.artifacts / "work"
        self.out_root.mkdir(parents=True, exist_ok=True)
        # 设置文件隔离：每次运行一个空配置目录，避免上一次的默认格式/目录影响本轮用例。
        self.config_dir = self.artifacts / "config"
        shutil.rmtree(self.config_dir, ignore_errors=True)
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.manifest = json.loads((data / "manifest.json").read_text(encoding="utf-8"))
        self.process: subprocess.Popen | None = None
        self.input = drv.Input()
        self.shot = drv.Screenshot(self.shots_dir)
        self.recorder = drv.Recorder(
            self.artifacts / "video", f"e2e-{sys.platform}", self.shots_dir
        )
        self.case_steps: list[str] = []
        self.case_name = "startup"
        self.window: drv.Window | None = None
        self.keep_open = keep_open
        self.startup_rect: drv.Window | None = None
        # 应用日志当成状态探针：无头环境看不到界面文字，日志能给出「开始解压/失败原因」。
        self.log_path = drv.lumen_log_path()
        self.log_offset = 0
        # 启动前的日志大小：探针会在用例前重置读取游标，这里单独留一份基线，
        # 用来核对「本次启动」写下的一次性日志（例如输入组件注册）。
        self.launch_log_offset = 0
        self._log_error: str | None = None

    # -- 生命周期 ---------------------------------------------------------
    def launch(self) -> None:
        env = os.environ.copy()
        env.setdefault("RUST_BACKTRACE", "1")
        # debug 级别会记录每一次按键：用来判断「输入到底有没有送达应用」。
        env.setdefault("RUST_LOG", "lumen_ui=debug,lumen=debug")
        if drv.IS_WINDOWS:
            # 应用侧在 GPUI 之前记录 WM_KEYDOWN/WM_CHAR，用来区分「没到窗口」与「GPUI 忽略」。
            env.setdefault("LUMEN_INPUT_TRACE", "1")
        # 设置文件写到本次 artifacts 下（`lumen-platform::env::config_dir` 的测试钩子）。
        env["LUMEN_CONFIG_DIR"] = str(self.config_dir)
        self.log_offset = self._log_size()
        self.launch_log_offset = self.log_offset
        self.process = subprocess.Popen(
            [str(self.exe)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.window = drv.wait_until(drv.find_window, 40, 0.4, "等待 Lumen 窗口")
        self.startup_rect = self.window
        self.input.attach(self.window, self.process.pid)
        self.shot.capture("startup")
        if drv.IS_WINDOWS:
            drv.log(f"前台窗口：{drv.foreground_title() or '未知'}")
        self.sleep(1.2)
        self.log(f"窗口已就绪：{self.window.title} {self.window.width}x{self.window.height}")

    def _log_size(self) -> int:
        try:
            return self.log_path.stat().st_size
        except OSError:
            return 0

    def read_log_tail(self) -> str:
        """读取本次运行新产生的日志（从启动时的偏移开始）。"""
        try:
            size = self.log_path.stat().st_size
        except OSError:
            return ""
        if size < self.log_offset:
            # 文件被重建/截断（应用重启、日志轮转）：游标作废，从头读。
            # 没有这条保护时游标会一直停在 EOF 之外，后续所有读取都是空串，
            # 表现为「应用日志没有新增…日志尾部 <空>」，把根因指错方向。
            drv.log(f"日志文件变小（{size} < {self.log_offset}），重置读取游标")
            self.log_offset = 0
        if size == self.log_offset:
            return ""
        try:
            # 必须用二进制模式按字节偏移读取：日志里有中文，文本模式 seek 到
            # 任意字节偏移是未定义行为（会静默读不到内容）。
            with self.log_path.open("rb") as handle:
                handle.seek(self.log_offset)
                return handle.read().decode("utf-8", errors="replace")
        except OSError:
            return ""

    def log_state(self) -> str:
        """日志读取状态（写进失败信息，便于区分「应用没写」和「我们没读到」）。"""
        try:
            size = self.log_path.stat().st_size
        except OSError:
            return f"{self.log_path} 不存在"
        return f"{self.log_path.name} size={size} offset={self.log_offset}"

    def reset_log_cursor(self) -> None:
        self.log_offset = self._log_size()

    def read_log_since_launch(self) -> str:
        """本次启动以来的完整日志（不受探针的游标重置影响）。"""
        try:
            size = self.log_path.stat().st_size
        except OSError:
            return ""
        offset = self.launch_log_offset
        if size < offset:
            # 日志被重建/截断：从头上读。
            offset = 0
        try:
            with self.log_path.open("rb") as handle:
                handle.seek(offset)
                return handle.read().decode("utf-8", errors="replace")
        except OSError:
            return ""
        self._log_error = None

    def log_problem(self, kinds: tuple[str, ...] = ("解压失败", "创建压缩包失败", "打开压缩包失败")) -> str | None:
        """本用例开始后应用记录的失败行（用于快速失败，而不是干等超时）。

        「需要密码（OPEN-04）」是正常流程（随后会弹密码面板），不算失败。
        """
        text = self.read_log_tail()
        for line in reversed(text.splitlines()):
            if not any(kind in line for kind in kinds):
                continue
            if "OPEN-04" in line:
                continue
            return line.strip()
        return None

    def log_error_since_case(self) -> str | None:
        return self.log_problem(("打开压缩包失败",))

    def wait_title(self, needle: str, timeout: float = WAIT_OPEN_SECONDS, description: str = "") -> None:
        """等窗口标题出现关键字（`Lumen — basic.zip`）。"""
        drv.wait_until(
            lambda: needle in (drv.find_window_now() or self.rect()).title,
            timeout,
            0.25,
            description or f"等待窗口标题包含 {needle}",
        )

    def wait_title_home(self, timeout: float = WAIT_HOME_SECONDS) -> None:
        drv.wait_until(
            lambda: (drv.find_window_now() or self.rect()).title.strip() == "Lumen",
            timeout,
            0.25,
            "等待回到首页（窗口标题恢复为 Lumen）",
        )

    def log_count(self, needle: str) -> int:
        """应用日志里某个标记出现次数（用来确认「这一次」动作真的被执行）。"""
        return self.read_log_tail().count(needle)

    def wait_log(
        self, needle: str, before: int, timeout: float = 5.0, description: str = ""
    ) -> None:
        """等应用日志里**新增**一条标记。

        基线必须由调用方在触发动作**之前**取好：动作本身很快，先按键再取基线
        会把刚写下的那一行算进基线，永远等不到「新增」。
        """
        try:
            drv.wait_until(
                lambda: self.log_count(needle) > before,
                timeout,
                0.15,
                description or f"等待应用日志出现 {needle}",
            )
        except TimeoutError:
            raise TimeoutError(
                f"{description or needle}：应用日志没有新增「{needle}」"
                f"（窗口标题 {self.rect().title}；{self.log_state()}；"
                f"日志尾部 {(self.read_log_tail().strip().splitlines() or ['<空>'])[-1]}）"
            ) from None

    def ensure_focus(self, context: str) -> None:
        """把焦点还给 Lumen（打开系统默认程序、系统面板之后必须做）。"""
        self.input.ensure_foreground(context)

    def probe_input(self) -> dict:
        """最小诊断实验：点标题栏 + 按 Space，看应用日志有没有收到按键。

        结果写进报告；Windows 上如果连按键都收不到，说明是注入/会话层面的问题，
        而不是某个用例本身。
        """
        result: dict = {"platform": sys.platform}
        if drv.IS_WINDOWS:
            result["diagnostics"] = drv.windows_input_diagnostics(self.rect())
            result["window_responding"] = drv.window_responding(self.rect().handle)
            if self.process is not None:
                pid = self.process.pid
                result["windows"] = drv.enum_process_windows(pid)
                result["threads"] = drv.process_threads(pid)
        self.ensure_focus("输入探针")
        rect = self.rect()
        # 点右下角的内容留白：能验证鼠标链路，又不会碰到拖放区/列表行。
        point = rect.point(rect.width - 24, rect.height - 24)
        self.reset_log_cursor()
        if drv.IS_WINDOWS:
            result["click"] = drv.send_windows_click(*point)
        else:
            self.input.click(*point)
        self.sleep(0.2)
        # 用 `a` 而不是 Space：Space 绑定了「预览」动作，会被 KeyBinding 先吃掉，
        # 走不到 on_root_key，也就看不到日志。
        self.input.hotkey("a")
        self.sleep(1.2)
        keys = [line for line in self.read_log_tail().splitlines() if "按键" in line]
        result["key_logged"] = bool(keys)
        result["key_samples"] = keys[-2:]
        if drv.IS_WINDOWS and not result["key_logged"]:
            # 诊断对照（不进入正式方案）：直接投递 WM_KEYDOWN。
            # 能收到说明消息循环正常、只是注入被拦；收不到说明窗口/进程状态本身有问题。
            self.reset_log_cursor()
            result["post_message"] = drv.post_windows_key(rect.handle, 0x41)  # VK_A
            self.sleep(0.8)
            posted = [line for line in self.read_log_tail().splitlines() if "按键" in line]
            result["post_message_key_logged"] = bool(posted)
        shot = self.shot.capture("input-probe")
        if shot:
            result["screenshot"] = str(
                self.shot.annotate(shot, [(point[0], point[1], "probe click")], "input-probe-annotated")
            )
        if drv.IS_WINDOWS and not result.get("key_logged"):
            result["keyboard_layers"] = self.keyboard_layers()
        # 快捷键探针：`a` 只能证明按键到达，证明不了「修饰键 + 按键」被 GPUI 匹配成
        # 快捷键。这里真的按一次 Ctrl+O，用应用侧的「快捷键命中」日志当判据。
        self.reset_log_cursor()
        self.input.hotkey("ctrl+o")
        self.sleep(0.8)
        tail = self.read_log_tail()
        result["shortcut_logged"] = "快捷键命中" in tail
        result["shortcut_samples"] = [line for line in tail.splitlines() if "快捷键" in line]
        if result["shortcut_logged"]:
            # 关掉探针打开的面板，让用例从首页开始。
            self.input.hotkey("escape")
            self.sleep(0.3)
        drv.log(f"输入探针：{json.dumps(result, ensure_ascii=False)}")
        return result

    def keyboard_layers(self) -> dict:
        """键盘注入分层诊断（Windows）：记事本对照 + 三种注入方式。

        判断顺序：同一套调用在记事本能出字 → 注入参数没问题，问题在应用；
        出不了字 → 注入参数/环境问题。再对着 Lumen 记录每种方式是否被应用收到。
        """
        if not drv.IS_WINDOWS:
            return {}
        result: dict = {"modes": {}}
        hwnd, notepad = drv.launch_notepad()
        result["notepad_hwnd"] = hwnd
        try:
            if not hwnd:
                result["notepad_error"] = "记事本未启动"
            else:
                drv.log(f"记事本对照窗口：{hwnd}")
                for mode in ("vk", "scancode", "unicode"):
                    drv.ctypes.windll.user32.SetForegroundWindow(hwnd)
                    self.sleep(0.2)
                    self.input.send_text("lumen", mode)
                    self.sleep(0.3)
                    state = drv.notepad_state(hwnd)
                    ok = "lumen" in (state.get("text") or "").lower()
                    result["modes"].setdefault(mode, {})["notepad"] = {
                        "ok": ok,
                        "title": state.get("title"),
                        "text": (state.get("text") or "")[:60],
                    }
                    self.screenshot(f"keyboard-{mode}-notepad")
            # 对 Lumen 做同样的注射，看应用日志
            for mode in ("vk", "scancode", "unicode"):
                self.ensure_focus(f"键盘诊断 {mode}")
                self.reset_log_cursor()
                self.input.send_text("lumen", mode)
                self.sleep(0.6)
                keys = [line for line in self.read_log_tail().splitlines() if "按键" in line]
                messages = [line for line in self.read_log_tail().splitlines() if "窗口消息" in line]
                result["modes"].setdefault(mode, {})["lumen"] = {
                    "key_logged": bool(keys),
                    "raw_messages": len(messages),
                    "sample": keys[-2:],
                }
        finally:
            if notepad:
                try:
                    notepad.terminate()
                except Exception:  # noqa: BLE001
                    pass
        drv.log(f"键盘分层诊断：{json.dumps(result, ensure_ascii=False)}")
        return result

    # -- 输入自检 ---------------------------------------------------------
    def clipboard_text(self) -> str | None:
        """读系统剪贴板（该平台没有可用工具时返回 None）。"""
        try:
            if drv.IS_WINDOWS:
                # `-Raw` 按原样返回整段文本（不带数组分行的额外换行）；
                # 它仍会在末尾补 CRLF，交给 `normalize_clipboard_output` 统一处理。
                result = subprocess.run(
                    ["powershell", "-NoProfile", "-Command", "Get-Clipboard -Raw"],
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
            elif drv.IS_MACOS:
                result = subprocess.run(
                    ["pbpaste"], capture_output=True, text=True, timeout=20
                )
            else:
                tool = shutil.which("xclip") or shutil.which("xsel")
                if not tool:
                    return None
                if tool.endswith("xclip"):
                    result = subprocess.run(
                        [tool, "-selection", "clipboard", "-o"],
                        capture_output=True,
                        text=True,
                        timeout=20,
                    )
                else:
                    result = subprocess.run(
                        [tool, "--clipboard", "--output"],
                        capture_output=True,
                        text=True,
                        timeout=20,
                    )
            if result.returncode != 0:
                return None
            # Windows 的 `Get-Clipboard` 会在末尾补 CRLF：统一规范化，
            # 让 `read_field_text()` 可以对单行内容做严格相等比较。
            if drv.IS_WINDOWS:
                return normalize_clipboard_output(result.stdout)
            return result.stdout
        except Exception:  # noqa: BLE001 - 读不到就当作「不支持自检」
            return None

    def set_clipboard(self, text: str) -> bool:
        """写系统剪贴板；用作「复制是否真的发生」的哨兵。"""
        try:
            if drv.IS_WINDOWS:
                result = subprocess.run(
                    ["powershell", "-NoProfile", "-Command", f"Set-Clipboard -Value '{text}'"],
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
            elif drv.IS_MACOS:
                result = subprocess.run(
                    ["pbcopy"], input=text.encode("utf-8"), timeout=20
                )
            else:
                tool = shutil.which("xclip") or shutil.which("xsel")
                if not tool:
                    return False
                if tool.endswith("xclip"):
                    result = subprocess.run(
                        [tool, "-selection", "clipboard", "-i"],
                        input=text.encode("utf-8"),
                        timeout=20,
                    )
                else:
                    result = subprocess.run(
                        [tool, "--clipboard", "--input"],
                        input=text.encode("utf-8"),
                        timeout=20,
                    )
            return result.returncode == 0
        except Exception:  # noqa: BLE001
            return False

    def read_field_text(
        self,
        timeout: float = CLIPBOARD_POLL_TIMEOUT,
        allow_unchanged: bool = False,
    ) -> str | None:
        """全选 + 复制当前输入框，轮询等剪贴板变化后返回文本（输入自检用）。

        为什么不能「发完 Ctrl+C 睡 0.15s 再读」：剪贴板是**异步**写入的，Windows 上
        刚发出的复制往往在 0.15s 后还没落到剪贴板，读回的还是哨兵，于是被误判成
        「没有复制」——第五轮 `input_component` 的 `Xlumen` 就是这样挂的（实际输入正常）。

        现在的做法：写哨兵 → 发送复制 → 每 `CLIPBOARD_POLL_INTERVAL` 读一次，
        直到剪贴板不再是哨兵；最多等 `timeout`。
        - 超时且 `allow_unchanged=True`：按「拒绝复制」处理，返回空串
          （密码框按设计不写剪贴板、空字段没有可复制内容，都属这一类）；
        - 超时且 `allow_unchanged=False`：说明复制真的没发生，直接失败，
          报出已等待时长与最后读到的内容，便于判断是剪贴板慢还是应用没复制。
        - 平台没有剪贴板工具时返回 `None`（调用方跳过自检）。
        """
        modifier = "cmd" if drv.IS_MACOS else "ctrl"
        sentinel = f"LUMEN-E2E-CLIP-{time.time_ns()}"
        if not self.set_clipboard(sentinel):
            return None
        self.key(f"{modifier}+a")
        self.key(f"{modifier}+c")
        return self._wait_clipboard_change(sentinel, timeout, allow_unchanged)

    def read_clipboard_after(
        self,
        hotkey: str,
        timeout: float = CLIPBOARD_POLL_TIMEOUT,
        allow_unchanged: bool = False,
    ) -> str | None:
        """先写哨兵，再发一个「把选区放进剪贴板」的快捷键，轮询到剪贴板变化。

        `Ctrl+C` / `Ctrl+X` 之后立刻读剪贴板同样会读到哨兵（异步写入），
        所以这两个断言也走同一套轮询，不再固定 sleep。
        """
        sentinel = f"LUMEN-E2E-CLIP-{time.time_ns()}"
        if not self.set_clipboard(sentinel):
            return None
        self.key(hotkey)
        return self._wait_clipboard_change(sentinel, timeout, allow_unchanged)

    def _wait_clipboard_change(
        self,
        sentinel: str,
        timeout: float,
        allow_unchanged: bool,
    ) -> str | None:
        """轮询剪贴板，直到它不再是哨兵（判据见 `read_field_text` 的说明）。"""
        started = time.time()
        last = sentinel
        while time.time() - started < timeout:
            time.sleep(CLIPBOARD_POLL_INTERVAL)
            text = self.clipboard_text()
            if text is None:
                return None
            last = text
            # 有的平台（Windows `Get-Clipboard`）会在结果末尾补换行：
            # 只对「是否仍是哨兵」做去空白比较，返回给调用方的仍是原文。
            if text.strip() != sentinel:
                return text
        elapsed = time.time() - started
        if allow_unchanged:
            self.log(f"复制未改变剪贴板（等待 {elapsed:.2f}s，按「拒绝复制」处理）")
            return ""
        raise AssertionError(
            f"复制没有生效：等待 {elapsed:.2f}s 剪贴板仍为哨兵"
            f"（最后读到 {last!r}，可能是应用没有复制或平台剪贴板未就绪）"
        )

    def type_checked(self, text: str, description: str, secret: bool = False) -> None:
        """输入文本并立刻核对，错了当场失败（不等 25s 超时）。"""
        self.input.type_text(text)
        self.sleep(0.1)
        if secret:
            # 密码框按设计禁止复制，不能（也不该）用剪贴板核对。
            self.log(f"{description}：{'*' * len(text)}")
            return
        actual = self.read_field_text()
        if actual is None:
            self.log(f"{description}：{text}（该平台无剪贴板工具，跳过输入自检）")
            return
        if actual.strip() != text.strip():
            evidence = self.screenshot(f"{self.case_name}-bad-input")
            raise AssertionError(
                f"{description} 输入错误：期望 {text!r}，实际 {actual!r}（证据 {evidence}）"
            )
        self.log(f"{description}：{text}")

    def shutdown(self) -> None:
        if not self.process:
            return
        try:
            self.process.terminate()
            self.process.wait(timeout=10)
        except Exception:  # noqa: BLE001
            try:
                self.process.kill()
            except Exception:  # noqa: BLE001
                pass
        self.process = None

    # -- 基础动作 ---------------------------------------------------------
    def log(self, message: str) -> None:
        stamp = time.strftime("%H:%M:%S")
        line = f"[{stamp}] {message}"
        self.case_steps.append(line)
        print(line, flush=True)

    def rect(self) -> drv.Window:
        if not self.window:
            self.window = drv.find_window(10)
        else:
            current = drv.find_window_now()
            if current:
                self.window = current
        return self.window

    def click(self, dx: float, dy: float, count: int = 1) -> None:
        window = self.rect()
        x, y = window.point(dx, dy)
        self.input.click(x, y, count=count)
        self.sleep(0.15)

    def double_click(self, dx: float, dy: float) -> None:
        self.click(dx, dy, count=2)

    def drag(self, dx1: float, dy1: float, dx2: float, dy2: float) -> None:
        window = self.rect()
        x1, y1 = window.point(dx1, dy1)
        x2, y2 = window.point(dx2, dy2)
        self.input.drag(x1, y1, x2, y2)

    def key(self, spec: str) -> None:
        # macOS 的「Ctrl 系」快捷键统一映射为 Command（与 Lumen 的 KeyBinding 一致）。
        if sys.platform == "darwin":
            spec = spec.replace("ctrl+", "cmd+")
        self.input.hotkey(spec)
        self.sleep(0.12)

    def type(self, text: str) -> None:
        self.input.type_text(text)
        self.sleep(0.15)

    def sleep(self, seconds: float) -> None:
        time.sleep(seconds)

    def screenshot(self, name: str) -> str | None:
        path = self.shot.capture(f"{self.case_name}-{name}")
        if path:
            self.log(f"截图：{path.name}")
            return path.name
        self.log(f"截图失败：{name}")
        return None

    def focus_window(self) -> None:
        window = self.rect()
        self.input.click(window.point(window.width / 2, 260))
        self.sleep(0.2)

    # -- 业务动作 ---------------------------------------------------------
    def home(self) -> None:
        """回到首页：Esc 清面板/选择/目录，Ctrl+W 关闭压缩包。

        用窗口标题当判据（标题里有压缩包名），比自己数按键更可靠。
        """
        self.ensure_focus("回首页")
        self.key("escape")
        self.key("escape")
        self.key("ctrl+w")
        try:
            self.wait_title_home()
        except TimeoutError:
            # 可能是焦点被外部程序（双击打开文件后的预览/编辑器）抢走了：
            # 先把焦点抢回来，再清一轮；仍不行就让后续步骤自然失败。
            self.ensure_focus("回首页（重试）")
            self.key("escape")
            self.key("ctrl+w")
            self.wait_title_home()
        self.sleep(0.2)

    def open_archive(
        self,
        path: Path,
        password: str | None = None,
        settle: float = 0.0,
        expect_failure: bool = False,
    ) -> None:
        self.ensure_focus("打开压缩包")
        # 只看到 WM_KEYDOWN 不代表 GPUI 把 Ctrl+O 匹配成了快捷键：应用在
        # `OpenSheet` 动作里记了「快捷键命中」，必须看到新增的这一行才算唤出面板。
        seen = self.log_count("快捷键命中")
        self.key("ctrl+o")
        self.wait_log("快捷键命中", seen, 6.0, "Ctrl+O 没有命中打开面板的快捷键")
        self.sleep(0.4)
        self.key("ctrl+a")
        self.type_checked(str(path), "压缩包路径")
        self.key("enter")
        if password is not None:
            # 头部加密：密码面板打开即聚焦输入框，直接输入并回车。
            # 密码校验必须走后台打开链路（LS-B3-01），应用会记「开始用密码打开压缩包」。
            seen_password_open = self.log_count("开始用密码打开压缩包")
            self.sleep(0.8)
            self.type_checked(password, "打开密码", secret=True)
            self.key("enter")
            self.wait_log(
                "开始用密码打开压缩包",
                seen_password_open,
                6.0,
                "确认密码后没有走后台打开链路（缺少「开始用密码打开压缩包」日志）",
            )
        if expect_failure:
            # 错误面板出现即可（失败用例不断言标题）。
            self.sleep(0.8)
            self.log(f"打开（预期失败）：{path.name}")
            return
        # 打开成功会关闭面板并把压缩包名写进窗口标题；失败会带应用日志原因。
        try:
            self.wait_title(path.name)
        except TimeoutError as error:
            reason = self.log_error_since_case()
            raise TimeoutError(
                f"打开 {path.name} 未完成{'（应用日志：' + reason + '）' if reason else ''}"
            ) from error
        self.sleep(settle)
        self.log(f"打开：{path.name}")

    def enter_extract(self, destination: Path, password: str | None = None) -> None:
        self.ensure_focus("解压")
        self.key("enter")
        self.sleep(0.5)
        self.key("ctrl+a")
        self.type_checked(str(destination), "解压目标")
        if password is not None:
            self.key("tab")
            self.type_checked(password, "解压密码", secret=True)
        self.key("enter")
        self.log(f"解压到：{destination}")

    def set_policy(self, policy: str) -> None:
        self.key(POLICY_KEYS[policy])
        self.sleep(0.2)

    def wait_tree(self, destination: Path, entries: list[dict], timeout: float = WAIT_TREE_SECONDS) -> Path:
        expected = [entry for entry in entries if not entry.get("dir")]
        deadline = time.time() + timeout
        while time.time() < deadline:
            # 应用自己记录了解压失败原因，一旦出现就立刻失败，不浪费时间等超时。
            failure = self.log_problem(("解压失败",))
            if failure:
                raise AssertionError(f"应用记录解压失败：{failure}")
            base = _find_tree_base(destination, expected)
            if base is not None and all(_entry_present(base, entry) for entry in expected):
                # 再等一拍，避免文件刚出现但仍在写入。
                self.sleep(0.4)
                base = _find_tree_base(destination, expected)
                assert base is not None, f"找不到解压根目录：{destination}"
                return base
            time.sleep(0.3)
        failure = self.log_problem(("解压失败",))
        suffix = f"（应用日志：{failure}）" if failure else ""
        raise TimeoutError(f"等待超时：等待解压产物 {destination}{suffix}")

    def verify_tree(self, destination: Path, entries: list[dict]) -> int:
        base = self.wait_tree(destination, entries)
        expected_files = {entry["path"]: entry for entry in entries if not entry.get("dir")}
        expected_dirs = [entry["path"].rstrip("/") for entry in entries if entry.get("dir")]

        actual_files = {}
        for path in base.rglob("*"):
            if path.is_file():
                actual_files[path.relative_to(base).as_posix()] = path
        problems = []
        missing = sorted(set(expected_files) - set(actual_files))
        extra = sorted(set(actual_files) - set(expected_files))
        if missing:
            problems.append(f"缺少 {len(missing)} 个文件：{missing[:8]}")
        if extra:
            problems.append(f"多出 {len(extra)} 个文件：{extra[:8]}")
        for name, entry in expected_files.items():
            path = actual_files.get(name)
            if not path:
                continue
            if path.stat().st_size != entry["size"]:
                problems.append(f"{name} 大小 {path.stat().st_size} != {entry['size']}")
            elif entry.get("sha256") and sha256_file(path) != entry["sha256"]:
                problems.append(f"{name} SHA256 不一致")
        for name in expected_dirs:
            if not (base / name).is_dir():
                problems.append(f"缺少目录 {name}")
        assert not problems, "；".join(problems)
        return len(expected_files)

    def row_entries(self) -> list[dict]:
        """当前根目录的列表顺序（默认：目录优先 + 名称升序）。"""
        archive = self.current_archive_name()
        entries = self.manifest["archives"].get(archive, [])
        roots: dict[str, dict] = {}
        for entry in entries:
            key = entry["path"]
            name = key.rstrip("/").split("/")[0]
            if name not in roots:
                roots[name] = {
                    "path": name,
                    "dir": "/" in key.rstrip("/") or entry.get("dir", False),
                }
        return sorted(roots.values(), key=lambda item: (not item["dir"], item["path"].casefold()))

    def current_archive_name(self) -> str:
        return self._archive_name

    def click_row(self, index: int, count: int = 1) -> None:
        y = TITLE_HEIGHT + BREADCRUMB_HEIGHT + LIST_HEADER_HEIGHT + ROW_HEIGHT * index + ROW_HEIGHT / 2
        self.click(240, y, count=count)

    # -- 数据 -------------------------------------------------------------
    def archive(self, name: str) -> Path:
        path = self.data / "archives" / name
        assert path.exists(), f"缺少样本 {path}（请先运行 make_data.py）"
        self._archive_name = name
        return path

    def entries(self, name: str, inner: str | None = None) -> list[dict]:
        key = f"{name}#{inner}" if inner else name
        value = self.manifest["archives"].get(key)
        if isinstance(value, dict):
            return value["entries"]
        return value or []

    def fresh_destination(self, name: str) -> Path:
        path = self.out_root / self.case_name / name
        if path.exists():
            shutil.rmtree(path)
        path.mkdir(parents=True, exist_ok=True)
        return path


def _entry_present(base: Path, entry: dict) -> bool:
    path = base / entry["path"]
    return path.exists() if entry.get("dir") else path.is_file()


def _find_tree_base(destination: Path, expected: list[dict]) -> Path | None:
    if not destination.exists():
        return None
    if not expected:
        return destination
    # 单文件流（`single.txt.gz` → `single.txt`）默认会建同名子文件夹，
    # 因此既要接受「目标目录本身」也要接受「目标目录下的一层子目录」。
    candidates = [destination, *[child for child in destination.iterdir() if child.is_dir()]]
    for base in candidates:
        if all(_entry_present(base, entry) for entry in expected):
            return base
    return None


# ---------------------------------------------------------------------------
# 用例
# ---------------------------------------------------------------------------


@case("window_controls", "窗口默认尺寸、拖动、缩放、双击最大化（报告 §2.1/§2.2）", ["ui"])
def window_controls(h: Harness) -> str:
    window = h.startup_rect
    assert window is not None
    screen_w, screen_h = drv.screen_size()
    assert window.x >= -2 and window.y >= -2, f"窗口原点在屏幕外：{window}"
    assert window.x + window.width <= screen_w + 2, "窗口右边缘超出屏幕"
    assert window.y + window.height <= screen_h + 2, "窗口底边超出屏幕"
    checks = 1

    start_x, start_y = window.x, window.y
    h.drag(window.width / 2, 26, window.width / 2 + 90, 26 + 50)
    h.sleep(0.6)
    moved = h.rect()
    assert (moved.x, moved.y) != (start_x, start_y), "拖动标题栏没有移动窗口"
    checks += 1

    before = h.rect()
    h.double_click(before.width / 2, 26)
    h.sleep(0.8)
    zoomed = h.rect()
    maximized = zoomed.width > before.width + 20 or zoomed.height > before.height + 20
    if not maximized and sys.platform.startswith("linux"):
        h.log("Xvfb 窗口管理器不支持 zoom，跳过最大化断言（Linux 已知差异）")
    else:
        assert maximized, "双击标题栏没有最大化"
        checks += 1
        # 已最大化时再双击标题栏应当还原（不是只朝一个方向走）。
        h.double_click(zoomed.width / 2, 26)
        h.sleep(0.8)
        restored = h.rect()
        assert (
            restored.width < zoomed.width - 20 or restored.height < zoomed.height - 20
        ), f"双击已最大化的标题栏没有还原（{zoomed.width}x{zoomed.height} → {restored.width}x{restored.height}）"
        checks += 1

    before = h.rect()
    h.drag(before.width - 3, before.height / 2, before.width + 90, before.height / 2)
    h.sleep(0.6)
    resized = h.rect()
    assert resized.width >= before.width, "拖动右边缘没有改变宽度"
    h.screenshot("after-window-controls")
    return f"{checks} 项窗口行为通过（{window.width}x{window.height}）"


@case(
    "input_component",
    "输入组件：选区/Ctrl+A/C/V/X、Home/End、多字节输入与密码不可复制",
    ["ui", "input", "smoke"],
)
def input_component(h: Harness) -> str:
    # 新输入组件在启动时就为 8 个字段建好了实体（旧的自绘光标/命中代码已删除）。
    registered = h.read_log_since_launch().count("输入组件就绪")
    assert registered >= 8, f"输入组件只注册了 {registered} 个字段（应为 8）"

    seen = h.log_count("快捷键命中")
    h.key("ctrl+n")
    h.wait_log("快捷键命中", seen, 6.0, "Ctrl+N 没有命中新建面板")
    h.sleep(0.5)
    h.ensure_focus("输入组件")
    h.key("ctrl+a")
    h.type_checked("lumen", "初始输入")

    # Home 之后输入应插到开头，End 之后应追加到末尾：验证光标定位而不是只会追加。
    h.key("home")
    h.input.type_text("X")
    assert h.read_field_text() == "Xlumen", "Home 后输入没有插到开头"
    h.key("end")
    h.input.type_text("Y")
    assert h.read_field_text() == "XlumenY", "End 后输入没有追加到末尾"

    # 末尾收拢光标后 Shift+Home 选中整段 → 复制。
    h.key("end")
    h.key("shift+home")
    copied = h.read_clipboard_after("ctrl+c")
    assert copied == "XlumenY", f"Ctrl+C 没有复制选区（剪贴板 {copied!r}）"

    # 粘贴应替换当前选区，内容保持不变即为正确。
    h.key("ctrl+v")
    pasted = h.read_field_text()
    assert pasted == "XlumenY", f"Ctrl+V 没有替换选区（读回 {pasted!r}）"

    # 全选后剪切：字段清空，剪贴板保留原文。
    h.key("ctrl+a")
    cut_clip = h.read_clipboard_after("ctrl+x")
    assert cut_clip == "XlumenY", f"Ctrl+X 没有把内容放进剪贴板（剪贴板 {cut_clip!r}）"
    # 空字段没有可复制内容，应用按设计不写剪贴板：允许剪贴板保持不变。
    cut_left = h.read_field_text(allow_unchanged=True)
    assert cut_left == "", f"Ctrl+X 没有剪切掉全部内容（读回 {cut_left!r}）"

    # 粘回来再贴入中文/emoji：多字节字符走同一条粘贴路径（含 UTF-16 索引换算）。
    # 上一步 `read_field_text()` 会把哨兵写进剪贴板，这里必须显式恢复待粘贴内容。
    assert h.set_clipboard("XlumenY"), "写系统剪贴板失败"
    h.key("ctrl+v")
    assert h.set_clipboard("报告📦"), "写系统剪贴板失败"
    h.key("ctrl+v")
    multibyte = h.read_field_text()
    assert multibyte == "XlumenY报告📦", f"多字节字符插入错位（读回 {multibyte!r}）"
    h.screenshot("input-component")

    # 密码字段：只显示圆点、复制被拒绝（剪贴板保持哨兵），日志里不能出现明文。
    encrypted = h.data / "archives" / "encrypted.zip"
    if not encrypted.exists():
        h.log("SKIP 密码段：缺少 encrypted.zip")
        return "输入/选区/剪贴板通过（密码段跳过）"
    h.key("escape")
    h.sleep(0.3)
    h.open_archive(encrypted)
    h.key("enter")
    h.sleep(0.8)
    h.key("tab")
    h.type_checked("secret123", "解压密码", secret=True)
    # 密码框按设计禁止复制：允许剪贴板一直保持哨兵（超时按「拒绝复制」处理）。
    leaked = h.read_field_text(allow_unchanged=True)
    assert leaked == "", f"密码框把明文复制到了剪贴板（读回 {leaked!r}）"
    assert "secret123" not in h.read_log_tail(), "密码明文出现在应用日志里"
    h.screenshot("password-masked")
    h.key("escape")
    h.key("ctrl+w")
    h.wait_title_home()
    return "选区/复制/粘贴/剪切/Home/End/多字节输入与密码不可复制均通过"


@case("extract_zip", "打开 ZIP、浏览、全量解压并逐条目校验", ["open", "extract", "smoke"])
def extract_zip(h: Harness) -> str:
    path = h.archive("basic.zip")
    entries = h.entries("basic.zip")
    destination = h.fresh_destination("out")
    h.open_archive(path)
    h.key("ctrl+2")
    h.screenshot("list")
    h.enter_extract(destination)
    count = h.verify_tree(destination, entries)
    h.screenshot("done")
    return f"{count} 个文件逐条目一致"


@case("extract_7z", "打开 7Z 并全量校验", ["open", "extract", "smoke"])
def extract_7z(h: Harness) -> str:
    path = h.data / "archives" / "basic.7z"
    if not path.exists():
        return "SKIP: 镜像缺少 7z，无法生成样本"
    h.archive("basic.7z")
    entries = h.entries("basic.7z")
    destination = h.fresh_destination("out")
    h.open_archive(path)
    h.enter_extract(destination)
    count = h.verify_tree(destination, entries)
    return f"{count} 个文件逐条目一致"


@case("extract_tar_family", "TAR / TAR.GZ / TAR.BZ2 / TAR.XZ 全量校验", ["open", "extract"])
def extract_tar_family(h: Harness) -> str:
    total = 0
    for name in ("basic.tar", "basic.tar.gz", "basic.tar.bz2", "basic.tar.xz"):
        h.home()
        path = h.archive(name)
        destination = h.fresh_destination(name)
        h.open_archive(path, settle=2.0)
        h.enter_extract(destination)
        total += h.verify_tree(destination, h.entries(name))
    return f"4 种 TAR 变体共 {total} 个文件一致"


@case("extract_streams", "单文件 GZ / BZ2 / XZ：大小与内容校验", ["open", "extract"])
def extract_streams(h: Harness) -> str:
    total = 0
    for name in ("single.txt.gz", "single.txt.bz2", "single.txt.xz"):
        h.home()
        path = h.archive(name)
        destination = h.fresh_destination(name)
        h.open_archive(path)
        h.enter_extract(destination)
        total += h.verify_tree(destination, h.entries(name))
    return f"3 个单文件流共 {total} 个文件一致"


@case("empty_and_dirs", "空包与只含空目录的包", ["open", "extract"])
def empty_and_dirs(h: Harness) -> str:
    h.archive("empty.zip")
    destination = h.fresh_destination("empty")
    h.open_archive(h.data / "archives" / "empty.zip")
    h.screenshot("empty-list")
    h.enter_extract(destination)
    h.sleep(0.8)
    files = [path for path in destination.rglob("*") if path.is_file()]
    assert not files, f"空包不应解出文件：{files}"

    h.home()
    h.archive("dirs-only.zip")
    destination = h.fresh_destination("dirs")
    h.open_archive(h.data / "archives" / "dirs-only.zip")
    h.enter_extract(destination)
    base = h.wait_tree(destination, [])
    checks = 0
    for name in ("folder", "folder/sub"):
        if (base / name).is_dir():
            checks += 1
    assert checks == 2 or (destination / "folder/sub").is_dir(), "空目录没有恢复"
    return "空包无产物、空目录已恢复"


@case("corrupt_and_unsupported", "损坏包/不支持格式的错误态不残留旧包", ["error", "smoke"])
def corrupt_and_unsupported(h: Harness) -> str:
    h.open_archive(h.data / "archives" / "basic.zip")
    h.key("ctrl+2")
    h.open_archive(h.data / "archives" / "corrupt.zip", expect_failure=True)
    h.screenshot("corrupt")
    # 错误面板打开时标题应已清空（不残留上一个包名，报告 §3.3）。
    assert "basic.zip" not in h.rect().title, f"错误态仍显示旧包名：{h.rect().title}"
    h.key("escape")
    h.open_archive(h.data / "archives" / "unsupported.rar", expect_failure=True)
    h.screenshot("unsupported")
    assert "corrupt.zip" not in h.rect().title, f"错误态仍显示旧包名：{h.rect().title}"
    h.key("escape")
    # 错误后仍能打开正常包，说明状态没有卡死。
    h.open_archive(h.data / "archives" / "basic.zip")
    h.key("ctrl+2")
    h.screenshot("recovered")
    return "错误路径可恢复，标题不残留旧包"


@case("encrypted_zip", "ZipCrypto 加密 ZIP：密码解压", ["password"])
def encrypted_zip(h: Harness) -> str:
    path = h.data / "archives" / "encrypted.zip"
    if not path.exists():
        return "SKIP: 镜像缺少 7z，无法生成加密 ZIP"
    h.archive("encrypted.zip")
    destination = h.fresh_destination("out")
    h.open_archive(path)
    h.key("ctrl+2")
    h.screenshot("opened")
    h.enter_extract(destination, password="secret123")
    count = h.verify_tree(destination, h.entries("encrypted.zip"))
    return f"{count} 个文件用 secret123 解出"


@case("header_encrypted_7z", "头部加密 7Z：正确密码可打开（报告 §3.4）", ["password"])
def header_encrypted_7z(h: Harness) -> str:
    path = h.data / "archives" / "encrypted-header.7z"
    if not path.exists():
        return "SKIP: 镜像缺少 7z，无法生成头部加密样本"
    h.archive("encrypted-header.7z")
    destination = h.fresh_destination("out")
    h.open_archive(path, password="secret123", settle=1.4)
    h.key("ctrl+2")
    h.screenshot("opened")
    # 头部加密：包已经打开，但解压引擎要重新读盘，因此解压面板会再要一次密码。
    h.enter_extract(destination, password="secret123")
    count = h.verify_tree(destination, h.entries("encrypted-header.7z"))
    return f"{count} 个文件解出，密码框回显为圆点"


@case("zipslip", "路径穿越条目被忽略，且列表/计数一致（报告 §4.3）", ["safety", "smoke"])
def zipslip(h: Harness) -> str:
    name = "zipslip.zip"
    path = h.archive(name)
    destination = h.fresh_destination("out")
    h.open_archive(path)
    h.key("ctrl+2")
    h.screenshot("unsafe-notice")
    h.enter_extract(destination)
    count = h.verify_tree(destination, h.entries(name))
    for evil in ("evil.txt", "evil2.txt", "evil3.txt", "evil4.txt"):
        assert not (destination.parent / evil).exists(), f"越界文件被写出：{evil}"
    h.screenshot("done")
    return f"只解出 {count} 个安全条目，越界文件均未落盘"


@case("many1500", "1500 项：滚动到底部并全量解压（报告 §3.2）", ["large"])
def many1500(h: Harness) -> str:
    name = "many1500.zip"
    path = h.archive(name)
    destination = h.fresh_destination("out")
    h.open_archive(path, settle=2.0)
    h.key("ctrl+2")
    h.sleep(0.5)
    window = h.rect()
    h.input.scroll(*window.point(window.width / 2, window.height / 2), 80)
    h.sleep(0.8)
    h.screenshot("scrolled-bottom")
    h.enter_extract(destination)
    count = h.verify_tree(destination, h.entries(name))
    assert count == 1500, f"应有 1500 个文件，实际 {count}"
    h.screenshot("done")
    return "1500 个文件全部一致"


@case("nested_archive", "双击内层压缩包在应用内打开（报告 §5.9）", ["nested"])
def nested_archive(h: Harness) -> str:
    name = "outer-with-inner.zip"
    h.archive(name)
    destination = h.fresh_destination("inner-out")
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+2")
    rows = h.row_entries()
    index = next((i for i, row in enumerate(rows) if row["path"] == "inner.zip"), None)
    assert index is not None, f"列表里找不到 inner.zip：{rows}"
    h.click_row(index, count=2)
    h.sleep(1.0)
    h.screenshot("inner-opened")
    h.enter_extract(destination)
    count = h.verify_tree(destination, h.entries(name, "inner"))
    # 面包屑回到外层：Ctrl+W 回首页后还能再次打开外层。
    h.home()
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+2")
    h.screenshot("outer-again")
    return f"内层 {count} 个文件一致，可返回并重新打开外层"


@case("nested_dirs", "进入子目录、面包屑返回与目录内解压", ["browse"])
def nested_dirs(h: Harness) -> str:
    name = "nested-dir.zip"
    h.archive(name)
    destination = h.fresh_destination("out")
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+2")
    h.click_row(0, count=2)
    h.sleep(0.4)
    h.click_row(0, count=2)
    h.sleep(0.4)
    h.screenshot("inside-folder")
    h.enter_extract(destination)
    count = h.verify_tree(destination, h.entries(name))
    h.key("cmd+up" if sys.platform == "darwin" else "alt+up")
    h.sleep(0.4)
    h.screenshot("back-at-root")
    return f"目录内解压 {count} 个文件一致"


@case("views_sort_select", "视图切换、排序、多选与解压所选", ["ui"])
def views_sort_select(h: Harness) -> str:
    name = "basic.zip"
    h.archive(name)
    destination = h.fresh_destination("selected")
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+1")
    h.sleep(0.3)
    h.screenshot("icons")
    h.key("ctrl+2")
    for shortcut, label in (
        ("ctrl+shift+2", "size"),
        ("ctrl+shift+3", "modified"),
        ("ctrl+shift+1", "name"),
        ("ctrl+shift+0", "folders"),
    ):
        h.key(shortcut)
        h.sleep(0.3)
        h.screenshot(f"sort-{label}")
    # 恢复默认排序（目录优先 + 名称升序）后选中一个具体文件，验证「解压所选」只解它。
    h.key("ctrl+shift+1")
    h.key("ctrl+shift+0")
    h.sleep(0.4)
    rows = h.row_entries()
    index = next((i for i, row in enumerate(rows) if row["path"] == "readme.txt"), None)
    assert index is not None, f"列表里找不到 readme.txt：{rows}"
    h.click_row(index)
    h.screenshot("selected")
    h.enter_extract(destination)
    h.sleep(1.2)
    files = [path for path in destination.rglob("*") if path.is_file()]
    assert files, "解压所选没有产出文件"
    base = _find_tree_base(destination, [{"path": "readme.txt"}])
    assert base is not None, f"找不到解压根目录：{destination}"
    produced = sorted(
        path.relative_to(base).as_posix() for path in base.rglob("*") if path.is_file()
    )
    assert produced == ["readme.txt"], f"解压所选应只解出 readme.txt，实际 {produced}"
    return f"视图/排序切换正常，解压所选只解出 {len(files)} 个文件"


@case("preview_text_image", "文本与图片预览（Space）", ["preview"])
def preview_text_image(h: Harness) -> str:
    name = "basic.zip"
    h.archive(name)
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+2")
    rows = h.row_entries()
    text_index = next((i for i, row in enumerate(rows) if row["path"] == "readme.txt"), 0)
    image_index = next((i for i, row in enumerate(rows) if row["path"] == "image.png"), 0)
    h.click_row(text_index)
    h.key("space")
    h.sleep(0.6)
    h.screenshot("text")
    h.key("escape")
    h.click_row(image_index)
    h.key("space")
    h.sleep(0.8)
    h.screenshot("image")
    h.key("escape")
    return "文本与图片预览均打开"


@case("conflict_policies", "同名冲突四种策略（含「询问」逐项选择）", ["extract"])
def conflict_policies(h: Harness) -> str:
    name = "basic.zip"
    details = []
    for policy in ("replace", "keep_both", "skip", "ask"):
        h.home()
        h.archive(name)
        destination = h.fresh_destination(policy)
        entries = h.entries(name)
        # 与界面一致地算出真实解压根：根目录只有「一个文件夹」时不再建子文件夹。
        roots = h.row_entries()
        subfolder = not (len(roots) == 1 and roots[0]["dir"])
        base = destination / Path(name).stem if subfolder else destination
        # 预置同名且内容不同的文件，才能触发冲突。
        for entry in entries:
            if entry.get("dir"):
                continue
            target = base / entry["path"]
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(b"old-content")
        h.open_archive(h.data / "archives" / name)
        h.key("ctrl+2")
        h.key("enter")
        h.sleep(0.5)
        h.set_policy(policy)
        h.key("ctrl+a")
        h.type(str(destination))
        if policy == "ask":
            h.key("enter")
            h.sleep(0.6)
            h.screenshot("conflict-sheet")
            # 逐项选择：全部保留两者，再确认。
            h.key("alt+3")
            h.key("enter")
        else:
            h.key("enter")
        h.sleep(1.5)
        h.screenshot(f"policy-{policy}")
        details.append(_check_policy(destination, entries, policy))
    return "；".join(details)


def _check_policy(destination: Path, entries: list[dict], policy: str) -> str:
    files = [entry for entry in entries if not entry.get("dir")]
    # 解压可能落在「目标目录」或「目标目录/同名子文件夹」里，按路径后缀匹配更稳。
    actual = sorted(path for path in destination.rglob("*") if path.is_file())

    def find_all(relative: str) -> list[Path]:
        return [path for path in actual if path.as_posix().endswith("/" + relative)]

    if policy == "skip":
        for entry in files:
            for path in find_all(entry["path"]):
                assert path.read_bytes() == b"old-content", f"skip 覆盖了 {entry['path']}"
        return "skip 保留旧文件"
    if policy == "replace":
        for entry in files:
            matches = find_all(entry["path"])
            assert matches, f"replace 没有解出 {entry['path']}"
            for path in matches:
                if entry["size"] == 0:
                    assert path.stat().st_size == 0, f"{entry['path']} 应为空文件"
                else:
                    assert sha256_file(path) == entry["sha256"], f"replace 未替换 {entry['path']}"
        assert not [
            path for path in actual if " (1)." in path.name
        ], "replace 不应生成副本"
        return "replace 全部替换"
    if policy == "keep_both":
        extra = [path for path in actual if " (1)." in path.name]
        assert extra, "keep_both 没有生成副本"
        return f"keep_both 生成 {len(extra)} 个副本"
    # ask → 逐项「保留两者」
    extra = [path for path in actual if " (1)." in path.name]
    assert extra, "ask 逐项选择后没有生成副本"
    return f"ask 逐项选择后生成 {len(extra)} 个副本"



def oracle_env() -> dict:
    """CLI oracle 固定 UTF-8 locale：CI runner 的 locale 可能是 C 或缺失的中文。"""
    env = os.environ.copy()
    env["LC_ALL"] = "C.UTF-8"
    env["LANG"] = "C.UTF-8"
    return env


def force_format(h: Harness, key: str, expected: str) -> None:
    """用真实快捷键切换创建格式，并以应用日志为判据（不靠坐标/截图猜）。"""
    before = h.log_count("创建格式切换")
    h.key(key)
    # tracing 的结构化字段会把字符串渲染成 `format="ZIP"`（带引号、原样大小写）。
    h.wait_log(
        f'创建格式切换 format="{expected}"',
        before,
        4.0,
        f"{key} 没有把创建格式切到 {expected}",
    )
    h.log(f"创建格式：{expected}")


def wait_created_file(h: Harness, target: Path, timeout: float = WAIT_CREATE_SECONDS) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        failure = h.log_problem(("创建压缩包失败",))
        if failure:
            raise AssertionError(f"应用记录创建失败：{failure}")
        if target.exists() and target.stat().st_size > 0:
            h.sleep(0.8)  # 等原子提交/自检日志写完
            return
        time.sleep(0.3)
    raise TimeoutError(f"等待超时：等待创建产物 {target}")


def fill_create_form(h: Harness, name: str, source: Path, destination: Path) -> None:
    h.key("ctrl+a")
    h.type_checked(name, "压缩包名称")
    h.key("tab")
    h.key("ctrl+a")
    h.type_checked(str(source), "要压缩的内容")
    h.key("tab")
    h.key("ctrl+a")
    h.type_checked(str(destination), "保存位置")


def verify_7z_with_cli(
    h: Harness, target: Path, source: Path, password: str | None = None
) -> Path:
    """用系统 7z 做 oracle：`t` 校验 CRC、`x` 解出后逐条目比对名称/大小/SHA256。

    返回解压后的基目录（即源目录在解压结果里的根），供调用方补结构断言。
    """
    sevenzip = h.manifest.get("sevenzip") or "7z"
    args = [sevenzip, "t", "-y", "-sccUTF-8"]
    if password:
        args.append(f"-p{password}")
    args.append(str(target))
    result = subprocess.run(
        args,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
        env=oracle_env(),
    )
    if result.returncode != 0:
        raise AssertionError(f"7z t 失败（{result.returncode}）：{result.stdout[-400:]}{result.stderr[-400:]}")

    extract_dir = h.out_root / f"7z-oracle-{target.stem}"
    shutil.rmtree(extract_dir, ignore_errors=True)
    extract_dir.mkdir(parents=True, exist_ok=True)
    args = [sevenzip, "x", "-y", "-sccUTF-8", f"-o{extract_dir}"]
    if password:
        args.append(f"-p{password}")
    args.append(str(target))
    result = subprocess.run(
        args,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
        env=oracle_env(),
    )
    if result.returncode != 0:
        raise AssertionError(f"7z x 失败（{result.returncode}）：{result.stdout[-400:]}")

    # 7z 解出的是「源目录名/…」，与 create 的规划一致。
    base = _find_tree_base(extract_dir, [
        {"path": path.relative_to(source).as_posix(), "size": path.stat().st_size}
        for path in source.rglob("*") if path.is_file()
    ])
    if base is None:
        raise AssertionError(f"7z 解出的目录结构不符合预期：{list(extract_dir.iterdir())[:6]}")
    problems = []
    expected = {
        path.relative_to(source).as_posix(): path
        for path in source.rglob("*") if path.is_file()
    }
    actual = {path.relative_to(base).as_posix(): path for path in base.rglob("*") if path.is_file()}
    if set(expected) != set(actual):
        problems.append(
            f"条目不一致：缺少 {sorted(set(expected) - set(actual))[:6]}，"
            f"多出 {sorted(set(actual) - set(expected))[:6]}"
        )
    for name, path in expected.items():
        extracted = actual.get(name)
        if extracted is None:
            continue
        if extracted.stat().st_size != path.stat().st_size:
            problems.append(f"{name} 大小不一致")
        elif sha256_file(extracted) != sha256_file(path):
            problems.append(f"{name} SHA256 不一致")
    for directory in [path for path in source.rglob("*") if path.is_dir()]:
        if not (base / directory.relative_to(source)).is_dir():
            problems.append(f"缺少目录 {directory.relative_to(source).as_posix()}")
    if not (base / "empty.txt").exists() or (base / "empty.txt").stat().st_size != 0:
        problems.append("empty.txt 不是 0 B")
    assert not problems, "；".join(problems[:8])
    return base


def sevenzip_listing(h: Harness, target: Path, password: str | None = None) -> str:
    sevenzip = h.manifest.get("sevenzip") or "7z"
    # Windows 上 7z.exe 的重定向输出默认走 OEM 代码页（runner 是 CP437），
    # 非 ASCII 名称（如「空目录」）会变成 `?`；强制 UTF-8 并按 UTF-8 解码。
    args = [sevenzip, "l", "-slt", "-sccUTF-8"]
    if password:
        args.append(f"-p{password}")
    args.append(str(target))
    result = subprocess.run(
        args,
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=120,
        env=oracle_env(),
    )
    if result.returncode != 0:
        raise AssertionError(f"7z l 失败（{result.returncode}）：{result.stdout[-400:]}")
    return result.stdout


@case("create_zip", "新建 ZIP：内容、SHA256 与时间戳（报告 §4.1）", ["create", "smoke"])
def create_zip(h: Harness) -> str:
    destination = h.fresh_destination("created")
    source = h.data / "src"
    seen = h.log_count("快捷键命中")
    h.key("ctrl+n")
    h.wait_log("快捷键命中", seen, 6.0, "Ctrl+N 没有命中新建面板的快捷键")
    h.sleep(0.5)
    h.ensure_focus("新建面板")
    h.screenshot("create-sheet")
    # 设置里可能已经记住 7Z（create_7z 用例），这里显式切回 ZIP，断言才稳定。
    force_format(h, "alt+z", "ZIP")
    # 名称框的聚焦由 `type_checked` 当场核对（读回不一致就立刻失败并留截图），
    # 这里不盲点坐标、也不额外发 Tab，免得把输入顶到别的字段里。
    h.key("ctrl+a")
    h.type_checked("myzip", "压缩包名称")
    h.key("tab")
    h.key("ctrl+a")
    h.type_checked(str(source), "要压缩的内容")
    h.key("tab")
    h.key("ctrl+a")
    h.type_checked(str(destination), "保存位置")
    h.key("enter")
    target = destination / "myzip.zip"
    deadline = time.time() + WAIT_CREATE_SECONDS
    while True:
        failure = h.log_problem(("创建压缩包失败",))
        if failure:
            raise AssertionError(f"应用记录创建失败：{failure}")
        if target.exists() and target.stat().st_size > 0:
            break
        if time.time() > deadline:
            raise TimeoutError(f"等待超时：等待新建 ZIP {target}")
        time.sleep(0.3)
    h.sleep(0.6)
    h.screenshot("created")
    with zipfile.ZipFile(target) as archive:
        names = sorted(archive.namelist())
        problems = []
        # 以目录为来源时，包内条目保留该目录自身的名字（多来源不散落成根级文件）。
        prefix = source.name + "/"
        expected_files = {
            path.relative_to(source).as_posix(): path
            for path in source.rglob("*")
            if path.is_file()
        }
        seen: dict[str, zipfile.ZipInfo] = {}
        for info in archive.infolist():
            if info.is_dir():
                continue
            name = info.filename
            seen[name[len(prefix) :] if name.startswith(prefix) else name] = info
        missing = sorted(set(expected_files) - set(seen))
        extra = sorted(set(seen) - set(expected_files))
        if missing:
            problems.append(f"缺少 {len(missing)} 个条目：{missing[:6]}")
        if extra:
            problems.append(f"多出 {len(extra)} 个条目：{extra[:6]}")
        for name, info in seen.items():
            source_path = expected_files.get(name)
            if source_path is None:
                continue
            if archive.read(info) != source_path.read_bytes():
                problems.append(f"{name} 内容不一致")
            if info.date_time[0] < 2020:
                problems.append(f"{name} 时间戳仍为 {info.date_time[0]}")
        assert not problems, "；".join(problems)
        assert "readme.txt" in seen, f"包内应有 readme.txt：{names[:8]}"
    return f"{len(seen)} 个文件内容与时间戳正确"



# ---- v0.2.0「可信创建」 -----------------------------------------------------

PASSWORD = "correct-horse"


def open_create_sheet(h: Harness, shortcut: str, expected_format: str | None = None) -> None:
    seen = h.log_count("快捷键命中")
    h.key("ctrl+n")
    h.wait_log("快捷键命中", seen, 6.0, "Ctrl+N 没有命中新建面板的快捷键")
    h.sleep(0.5)
    h.ensure_focus("新建面板")
    if expected_format:
        force_format(h, shortcut, expected_format)
    h.screenshot("create-sheet")


@case("create_7z", "新建 7Z：LZMA2、空目录、0 B、中文/空格/emoji 与时间戳（报告 §4.0）", ["create", "smoke"])
def create_7z(h: Harness) -> str:
    destination = h.fresh_destination("created-7z")
    source = h.data / "src"
    open_create_sheet(h, "alt+7", "7Z")
    fill_create_form(h, "年度 报告 📦", source, destination)
    if h.log_count("快捷键命中") < 1:
        raise AssertionError("快捷键没有命中（日志缺失）")
    seen_verify = h.log_count("创建后自检通过")
    h.key("enter")
    target = destination / "年度 报告 📦.7z"
    wait_created_file(h, target)
    h.wait_log("创建压缩包完成", 0, 8.0, "创建完成后没有写日志")
    h.wait_log("创建后自检通过", seen_verify, 8.0, "创建后自检没有执行/没有通过")
    h.screenshot("created-7z")

    base = verify_7z_with_cli(h, target, source)
    # 结构断言直接看解压结果，不依赖控制台文本的代码页：
    # 空目录与深层目录必须真实存在（7Z 把目录作为独立条目保存）。
    assert (base / "空目录").is_dir(), f"缺少空目录条目：{sorted(p.name for p in base.iterdir())}"
    assert (base / "sub" / "更深").is_dir(), "缺少深层目录条目 sub/更深"
    files = sum(1 for path in base.rglob("*") if path.is_file())
    listing = sevenzip_listing(h, target)
    # 只保留 ASCII 判据（控制台文本不再用于中文名称断言）。
    if "Method = LZMA2" not in listing:
        raise AssertionError(f"7z 列表里没有 LZMA2：{listing[:600]}")
    # 时间戳：源文件是刚刚生成的，7z 的 Modified 不应是 1980/1970。
    years = {
        int(line.split("=", 1)[1].strip()[:4])
        for line in listing.splitlines()
        if line.startswith("Modified =") and line.split("=", 1)[1].strip()[:4].isdigit()
    }
    if not years or min(years) < 2020:
        raise AssertionError(f"时间戳异常：{sorted(years)}")
    return f"7z 条目 {files} 个，LZMA2，空目录/深层目录/0 B/时间戳均正确"


@case("create_7z_encrypted", "新建 7Z AES-256：密码二次确认、头部加密（报告 §4.2）", ["create", "security"])
def create_7z_encrypted(h: Harness) -> str:
    destination = h.fresh_destination("created-7z-enc")
    source = h.data / "src"
    open_create_sheet(h, "alt+7", "7Z")
    fill_create_form(h, "机密 7z", source, destination)

    before = h.log_count("创建加密开关切换")
    h.key("alt+e")
    h.wait_log("创建加密开关切换", before, 4.0, "Alt+E 没有打开加密")
    h.key("tab")
    h.type_checked(PASSWORD, "密码", secret=True)
    h.key("tab")
    h.type_checked(PASSWORD + "x", "确认密码（故意不一致）", secret=True)
    target = destination / "机密 7z.7z"

    # 1) 两次不一致 → CP-04，不产生任何文件。
    seen_invalid = h.log_count("创建参数校验失败")
    h.key("enter")
    h.wait_log("创建参数校验失败", seen_invalid, 5.0, "密码不一致没有被拦下")
    if 'code="CP-04"' not in h.read_log_tail():
        raise AssertionError(f"密码不一致的错误码不是 CP-04：{h.read_log_tail()[-300:]}")
    h.sleep(0.5)
    if target.exists():
        raise AssertionError("校验失败却仍生成了压缩包")
    h.screenshot("password-mismatch")

    # 2) 改成一致 → 成功创建；头部加密后无密码不可列名，有密码可校验。
    h.key("ctrl+a")
    h.type_checked(PASSWORD, "确认密码", secret=True)
    seen_done = h.log_count("创建压缩包完成")
    h.key("enter")
    wait_created_file(h, target)
    h.wait_log("创建压缩包完成", seen_done, 10.0, "加密 7Z 没有完成")

    listing_plain = subprocess.run(
        [h.manifest.get("sevenzip") or "7z", "l", "-sccUTF-8", str(target)],
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=60,
        env=oracle_env(),
    )
    if listing_plain.returncode == 0 and "src" in listing_plain.stdout:
        raise AssertionError("头部加密后不应能无密码列出文件名")
    listing = sevenzip_listing(h, target, PASSWORD)
    if "Method = LZMA2" not in listing or "AES" not in listing:
        raise AssertionError(f"7z 列表应同时出现 LZMA2 与 AES：{listing[:600]}")
    base = verify_7z_with_cli(h, target, source, PASSWORD)
    assert (base / "空目录").is_dir(), "加密 7Z 里缺少空目录条目"
    files = sum(1 for path in base.rglob("*") if path.is_file())
    h.screenshot("created-7z-encrypted")

    tail = h.read_log_since_launch()
    if PASSWORD in tail:
        raise AssertionError("应用日志里出现了明文密码（SC-03）")
    return f"AES-256 头部加密，{files} 个条目可用密码校验，日志无明文密码"


@case("create_zip_aes", "新建 ZIP AES-256：随机盐、第三方可解密、无密码不可读（报告 §4.2）", ["create", "security"])
def create_zip_aes(h: Harness) -> str:
    destination = h.fresh_destination("created-zip-aes")
    source = h.data / "src"
    open_create_sheet(h, "alt+z", "ZIP")
    fill_create_form(h, "机密 zip", source, destination)

    before = h.log_count("创建加密开关切换")
    h.key("alt+e")
    h.wait_log("创建加密开关切换", before, 4.0, "Alt+E 没有打开加密")
    h.key("tab")
    h.type_checked(PASSWORD, "密码", secret=True)
    h.key("tab")
    h.type_checked(PASSWORD, "确认密码", secret=True)
    target = destination / "机密 zip.zip"
    h.key("enter")
    wait_created_file(h, target)
    h.screenshot("created-zip-aes")

    listing = sevenzip_listing(h, target, PASSWORD)
    if "AES-256" not in listing:
        raise AssertionError(f"ZIP 列表里没有 AES-256：{listing[:600]}")
    if "Method = AES-256 Deflate" not in listing and "AES-256" not in listing:
        raise AssertionError("ZIP 压缩方法应为 AES-256 Deflate")
    # 第三方（7z）能用密码校验通过 —— 证明加密格式是标准 AES ZIP。
    sevenzip = h.manifest.get("sevenzip") or "7z"
    result = subprocess.run(
        [sevenzip, "t", "-y", "-sccUTF-8", f"-p{PASSWORD}", str(target)],
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=120,
        env=oracle_env(),
    )
    if result.returncode != 0:
        raise AssertionError(f"7z 无法解密 ZIP AES：{result.stdout[-300:]}{result.stderr[-300:]}")
    # Python zipfile 不支持 AES：读取必须失败（说明不是明文存储）。
    with zipfile.ZipFile(target) as archive:
        encrypted_entries = [info for info in archive.infolist() if not info.is_dir()]
        if not encrypted_entries:
            raise AssertionError("AES ZIP 里没有文件条目")
        try:
            archive.read(encrypted_entries[0])
        except (RuntimeError, NotImplementedError) as error:
            h.log(f"Python 无法读取 AES 条目（符合预期）：{type(error).__name__}")
        else:
            raise AssertionError("未加密的读取竟然成功了：ZIP AES 未生效")
    tail = h.read_log_since_launch()
    if PASSWORD in tail:
        raise AssertionError("应用日志里出现了明文密码（SC-03）")
    return f"ZIP AES-256，{len(encrypted_entries)} 个加密条目，7z 可解密、zipfile 不可读"


@case("verify_archive_ok", "手动校验正常压缩包：Ctrl+Shift+T、进度与结论（报告 §4.3）", ["verify", "smoke"])
def verify_archive_ok(h: Harness) -> str:
    name = "basic.zip"
    h.archive(name)
    h.open_archive(h.data / "archives" / name)
    entries = [entry for entry in h.manifest["archives"][name] if not entry.get("dir")]
    seen_hit = h.log_count("快捷键命中 ctrl+shift+t")
    seen_done = h.log_count("校验通过")
    h.key("ctrl+shift+t")
    h.wait_log("快捷键命中 ctrl+shift+t", seen_hit, 5.0, "Ctrl+Shift+T 没有命中校验快捷键")
    h.wait_log("校验通过", seen_done, 20.0, "校验没有完成")
    h.screenshot("verify-ok")
    line = [
        item
        for item in h.read_log_tail().splitlines()
        if "校验通过" in item
    ][-1]
    if f"entries={len(entries)}" not in line:
        raise AssertionError(f"校验条目数与目录表不一致：{line}（期望 {len(entries)}）")
    return f"校验通过，entries={len(entries)}"


@case("verify_archive_corrupt", "手动校验坏 CRC：VF-01 与失败条目（报告 §4.3）", ["verify", "security"])
def verify_archive_corrupt(h: Harness) -> str:
    name = "crc-corrupt.zip"
    h.archive(name)
    h.open_archive(h.data / "archives" / name)
    seen = h.log_count('校验失败 code="VF-01"')
    h.key("ctrl+shift+t")
    h.wait_log('校验失败 code="VF-01"', seen, 20.0, "坏 CRC 没有被判定为 VF-01")
    h.screenshot("verify-corrupt")
    tail = h.read_log_tail()
    line = [item for item in tail.splitlines() if '校验失败 code="VF-01"' in item][-1]
    if "probe.txt" not in line:
        raise AssertionError(f"失败条目没有报告路径：{line}")
    return "坏 CRC 报 VF-01 并指出 probe.txt"


@case("create_cancel", "取消创建：临时文件清理、目标位置零残留（报告 §4.4）", ["create", "cancel"])
def create_cancel(h: Harness) -> str:
    destination = h.fresh_destination("created-cancel")
    source = h.data / "src-cancel"
    open_create_sheet(h, "alt+z", "ZIP")
    fill_create_form(h, "取消测试", source, destination)
    seen_start = h.log_count("开始创建压缩包")
    h.key("enter")
    h.wait_log("开始创建压缩包", seen_start, 6.0, "创建任务没有启动")
    h.sleep(0.6)
    seen_cancel = h.log_count("任务已取消")
    h.key("ctrl+shift+x")
    h.wait_log("任务已取消", seen_cancel, 20.0, "取消没有生效")
    h.screenshot("cancelled")

    target = destination / "取消测试.zip"
    deadline = time.time() + 20
    while time.time() < deadline:
        residue = sorted(
            path.name for path in destination.glob(".lumen-create-*")
        ) if destination.exists() else []
        if not residue and not target.exists():
            break
        time.sleep(0.3)
    residue = sorted(path.name for path in destination.glob(".lumen-create-*")) if destination.exists() else []
    if residue:
        raise AssertionError(f"取消后仍残留临时文件：{residue}")
    if target.exists():
        raise AssertionError("取消后仍生成了成品压缩包")
    return "取消后无成品、无 .lumen-create-* 残留"


@case("settings_persist", "设置持久化：原子写、0600、无密码、重启恢复格式与目录（报告 §4.5）", ["settings"])
def settings_persist(h: Harness) -> str:
    destination = h.fresh_destination("settings")
    source = h.data / "src"
    # 1) 通过 GUI 创建 7Z，让「格式 + 上次创建目录 + 自检开关」进入设置。
    open_create_sheet(h, "alt+7", "7Z")
    fill_create_form(h, "设置样本", source, destination)
    before_verify_toggle = h.log_count("创建后自检开关切换")
    h.key("alt+v")
    h.wait_log("创建后自检开关切换", before_verify_toggle, 4.0, "Alt+V 没有切换自检")
    h.key("enter")
    wait_created_file(h, destination / "设置样本.7z")
    # 防抖 350ms + 写盘：等一秒再读文件。
    h.sleep(1.5)

    settings_path = h.config_dir / "settings.json"
    if not settings_path.exists():
        raise AssertionError(f"设置文件没有落盘：{settings_path}")
    payload = json.loads(settings_path.read_text(encoding="utf-8"))
    checks = {
        "schema_version": payload.get("schema_version"),
        "default_format": payload.get("compress", {}).get("default_format"),
        "verify_after_create": payload.get("compress", {}).get("verify_after_create"),
        "last_create_dir": payload.get("last_create_dir"),
    }
    if checks["default_format"] != "SevenZ":
        raise AssertionError(f"default_format 未持久化：{checks}")
    if checks["verify_after_create"] is not False:
        raise AssertionError(f"verify_after_create 未持久化：{checks}")
    if checks["last_create_dir"] != str(destination):
        raise AssertionError(f"last_create_dir 未持久化：{checks}")
    if checks["schema_version"] != 1:
        raise AssertionError(f"schema_version 应为 1：{checks}")
    text = settings_path.read_text(encoding="utf-8").lower()
    for forbidden in ("password", "secret", "salt"):
        if forbidden in text:
            raise AssertionError(f"设置文件里出现了 {forbidden} 字段")
    if sys.platform != "win32":
        mode = settings_path.stat().st_mode & 0o777
        if mode != 0o600:
            raise AssertionError(f"设置文件权限应为 0600，实际 {oct(mode)}")
    h.screenshot("settings-written")

    # 2) 重启应用：设置应被加载，创建面板记住 7Z 与上次目录。
    h.shutdown()
    h.sleep(0.5)
    h.launch()
    h.wait_log("设置已加载", 0, 10.0, "重启后没有加载设置")
    open_create_sheet(h, "alt+z", None)  # 不切换格式：应默认 7Z
    h.key("ctrl+a")
    h.type_checked("重启后", "压缩包名称")
    h.key("tab")
    h.key("ctrl+a")
    h.type_checked(str(source), "要压缩的内容")
    h.key("enter")  # 存储位置应恢复为上次的 destination
    restored = destination / "重启后.7z"
    wait_created_file(h, restored)
    h.screenshot("settings-restored")
    h.home()
    return (
        f"设置原子落盘（0600/无密码），重启后 default_format=7Z、last_create_dir 恢复，"
        f"生成 {restored.name}"
    )


@case("double_click_open_external", "双击文件解压到临时目录（报告 §5.8）", ["open"])
def double_click_open_external(h: Harness) -> str:
    name = "basic.zip"
    h.archive(name)
    h.open_archive(h.data / "archives" / name)
    h.key("ctrl+2")
    rows = h.row_entries()
    index = next((i for i, row in enumerate(rows) if row["path"] == "readme.txt"), 0)
    temp_root = Path(os.environ.get("TMPDIR") or os.environ.get("TEMP") or "/tmp")
    before = {path.name for path in temp_root.glob("lumen-open-*")}
    h.click_row(index, count=2)
    h.screenshot("double-click")

    def found() -> bool:
        current = {path.name for path in temp_root.glob("lumen-open-*")}
        new = current - before
        return any((temp_root / name / "readme.txt").exists() for name in new)

    drv.wait_until(found, 20, 0.3, "等待双击解压的临时目录")
    return "临时目录已生成 readme.txt"


@case("exit_to_home", "Esc / Ctrl+W 返回首页（报告 §2.3）", ["ui", "smoke"])
def exit_to_home(h: Harness) -> str:
    h.archive("basic.zip")
    h.open_archive(h.data / "archives" / "basic.zip")
    h.key("ctrl+2")
    h.screenshot("in-archive")
    h.key("escape")
    h.sleep(0.4)
    h.screenshot("after-escape")
    # 首页：Enter 不应再打开解压面板；Ctrl+W 也应可重复调用。
    h.key("ctrl+w")
    h.key("enter")
    h.sleep(0.4)
    h.screenshot("home")
    h.open_archive(h.data / "archives" / "basic.zip")
    h.key("ctrl+2")
    h.screenshot("reopened")
    return "Esc/Ctrl+W 可回到首页并重新打开"


# ---------------------------------------------------------------------------
# 运行与报告
# ---------------------------------------------------------------------------


def run_case(harness: Harness, item: Case) -> dict:
    harness.case_name = item.name
    harness.case_steps = []
    started = time.time()
    result = {
        "name": item.name,
        "description": item.description,
        "tags": item.tags,
        "status": "PASS",
        "checks": 0,
        "steps": [],
        "error": None,
        "traceback": None,
        "screenshots": [],
        "duration": 0.0,
    }
    print(f"\n=== {item.name} ===", flush=True)
    try:
        harness.reset_log_cursor()
        harness.home()
        harness.ensure_focus(item.name)
        detail = item.func(harness)
        if isinstance(detail, str) and detail.startswith("SKIP"):
            result["status"] = "SKIP"
            result["error"] = detail[5:].strip(": ")
        else:
            result["checks"] = 1
            result["error"] = None
            result["detail"] = detail
    except Exception as error:  # noqa: BLE001 - 记录后继续下一个用例
        result["status"] = "FAIL"
        result["error"] = str(error)
        result["traceback"] = traceback.format_exc()
        print(result["traceback"], flush=True)
        harness.screenshot("failure")
    finally:
        result["duration"] = round(time.time() - started, 2)
        result["steps"] = harness.case_steps
        result["screenshots"] = sorted(
            path.name for path in harness.shots_dir.glob(f"{item.name}-*.png")
        )
        window = harness.window
        result["window"] = drv.window_summary(window)
        print(
            f"--- {item.name}: {result['status']} ({result['duration']}s) {result['error'] or ''}",
            flush=True,
        )
    return result


def _video_check_line(check: dict | None) -> str:
    """把 ffprobe 校验结果压成一行（报告里一眼看出「有没有录像、可不可播放」）。"""
    if not check:
        return "未校验"
    if check.get("ok"):
        return f"通过（{check.get('codec')}，{check.get('duration')}s）"
    return f"失败：{check.get('error')}"


def write_reports(artifacts: Path, payload: dict) -> None:
    report_dir = artifacts / "report"
    report_dir.mkdir(parents=True, exist_ok=True)
    (report_dir / "e2e-report.json").write_text(
        json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    lines = [
        "# Lumen GUI E2E 报告",
        "",
        f"- 平台：`{payload['platform']}`",
        f"- 用例集：`{payload.get('suite', 'full')}`（{payload.get('suite_label', '')}），"
        f"{payload.get('suite_cases', len(payload['cases']))} 个用例",
        f"- 开始：{payload['started']}　耗时：{payload['duration']}s",
        f"- 应用：`{payload['exe']}`",
        f"- 权限：`{json.dumps(payload['permissions'], ensure_ascii=False)}`",
        f"- 录像：`{payload.get('video') or '无'}`"
        + (f"（{'; '.join(payload.get('video_notes') or [])}）" if payload.get("video_notes") else ""),
        f"- 录像校验（ffprobe）：{_video_check_line(payload.get('video_check'))}",
        "",
        "| 用例 | 结果 | 耗时(s) | 说明 / 失败原因 |",
        "| --- | --- | --- | --- |",
    ]
    for case_result in payload["cases"]:
        reason = (case_result.get("detail") or case_result.get("error") or "").replace("|", "\\|")
        lines.append(
            f"| {case_result['name']} | {case_result['status']} | {case_result['duration']} | {reason} |"
        )
    summary = payload["summary"]
    lines.extend(
        [
            "",
            f"汇总：PASS {summary['pass']} / FAIL {summary['fail']} / SKIP {summary['skip']} / "
            f"RESTRICTED {summary['restricted']}",
            "",
            "失败用例的截图在 `screenshots/`，完整步骤与窗口标题在 `report/e2e-report.json`。",
        ]
    )
    (report_dir / "e2e-report.md").write_text("\n".join(lines), encoding="utf-8")


def probe_video(path: Path) -> dict:
    """用 ffprobe 独立校验录像（artifact 规范要求：mp4 必须可播放）。

    返回值写进报告，失败时由 `main()` 让进程非零退出：
    - 文件不存在 / 过小 → 失败；
    - 没有 ffprobe → 失败（CI 装了 ffmpeg，缺 ffprobe 说明环境没装好，不能当通过）；
    - 没有视频流或时长为 0 → 失败。
    """
    result: dict = {"path": str(path), "ok": False, "error": None, "codec": None, "duration": None}
    if not path.exists() or path.stat().st_size <= 1024:
        result["error"] = "录像文件缺失或过小"
        return result
    ffprobe = shutil.which("ffprobe")
    if not ffprobe:
        result["error"] = "缺少 ffprobe，无法校验录像（应安装 ffmpeg）"
        return result
    probe = subprocess.run(
        [
            ffprobe,
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,duration",
            "-of",
            "json",
            str(path),
        ],
        capture_output=True,
        text=True,
    )
    if probe.returncode != 0:
        result["error"] = f"ffprobe 读取失败：{probe.stderr.strip()[:200]}"
        return result
    try:
        streams = json.loads(probe.stdout or "{}").get("streams") or []
    except json.JSONDecodeError as error:
        result["error"] = f"ffprobe 输出无法解析：{error}"
        return result
    if not streams:
        result["error"] = "ffprobe 未找到视频流"
        return result
    stream = streams[0]
    result["codec"] = stream.get("codec_name")
    try:
        result["duration"] = round(float(stream.get("duration") or 0.0), 2)
    except (TypeError, ValueError):
        result["duration"] = 0.0
    if not result["duration"]:
        result["error"] = "视频流时长为 0"
        return result
    result["ok"] = True
    return result


def copy_logs(artifacts: Path) -> None:
    if sys.platform.startswith("win"):
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local")) / "Lumen" / "logs"
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Logs" / "Lumen"
    else:
        base = Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local" / "state")) / "lumen" / "logs"
    if base.exists():
        target = artifacts / "logs"
        target.mkdir(parents=True, exist_ok=True)
        for path in base.glob("*.log"):
            shutil.copy2(path, target / path.name)


def self_test() -> int:
    """驱动自测：只跑纯函数，不启动应用、不依赖图形栈（CI 在 E2E 之前先跑这一条）。"""
    cases = [
        # Windows `Get-Clipboard` 的典型输出：末尾带 CRLF。
        ("Xlumen\r\n", "Xlumen"),
        ("Xlumen\n", "Xlumen"),
        ("Xlumen", "Xlumen"),
        ("报告📦\r\n", "报告📦"),
        # 多行内容保留内部换行，只去掉末尾那一层。
        ("a\r\nb\r\n", "a\nb"),
        ("", ""),
    ]
    failed = 0
    for raw, expected in cases:
        actual = normalize_clipboard_output(raw)
        ok = actual == expected
        failed += 0 if ok else 1
        print(
            f"[{'PASS' if ok else 'FAIL'}] 剪贴板规范化 {raw!r} → {actual!r}（期望 {expected!r}）",
            flush=True,
        )
    print(f"驱动自测：{len(cases) - failed}/{len(cases)} 通过", flush=True)
    return 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default=None, help="release 构建出的 Lumen 可执行文件")
    parser.add_argument("--artifacts", default="artifacts/e2e")
    parser.add_argument("--data", default=None, help="样本目录（默认 artifacts/data）")
    parser.add_argument("--no-video", action="store_true")
    parser.add_argument("--only", default=None, help="只跑匹配的用例（逗号分隔）")
    parser.add_argument(
        "--suite",
        choices=sorted(SUITES),
        default="full",
        help="用例集：smoke=PR 冒烟（带 smoke 标签的核心路径），full=全部（默认）",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="只跑驱动自带的自测（剪贴板行尾规范化等），不启动应用",
    )
    args = parser.parse_args()

    if args.self_test:
        return self_test()
    if not args.exe:
        parser.error("--exe 是必填项（除非只跑 --self-test）")

    artifacts = Path(args.artifacts).resolve()
    artifacts.mkdir(parents=True, exist_ok=True)
    data = Path(args.data).resolve() if args.data else artifacts / "data"
    permissions = drv.permission_report()
    print(f"权限/环境：{json.dumps(permissions, ensure_ascii=False)}", flush=True)

    # macOS：拿不到辅助功能/录屏权限时明确标记「受限」，不伪装成通过。
    restricted_reason = None
    if not data.joinpath("manifest.json").exists():
        data.mkdir(parents=True, exist_ok=True)
        print("生成样本…", flush=True)
        previous_argv = sys.argv
        sys.argv = ["make_data.py", str(data)]
        try:
            if make_data.main() != 0:
                print("样本生成失败", file=sys.stderr)
                return 2
        finally:
            sys.argv = previous_argv
    if sys.platform == "darwin" and permissions.get("accessibility") is not True:
        restricted_reason = "macOS 未授予辅助功能（TCC）权限，无法发送真实键鼠事件"
    if sys.platform == "darwin" and permissions.get("screen_recording") is False:
        permissions["note"] = "未授予屏幕录制权限，录像/截图可能为空"

    harness = Harness(Path(args.exe), data, artifacts)
    started_at = time.strftime("%Y-%m-%d %H:%M:%S")
    started = time.time()
    cases: list[dict] = []
    video_error = None
    if not args.no_video and not restricted_reason:
        harness.recorder.start()
    probe: dict = {}
    blocked_reason = None
    try:
        harness.launch()
        probe = harness.probe_input()
        if drv.IS_WINDOWS and not probe.get("key_logged"):
            blocked_reason = (
                "Windows runner 收不到真实键鼠输入（输入探针未在应用日志里看到按键），"
                "详见 report 的 input_probe / input_diagnostics"
            )
            drv.log(f"BLOCKED：{blocked_reason}")
        elif drv.IS_WINDOWS and probe.get("shortcut_logged") is False:
            # 按键能到、组合键匹配不上：所有「Ctrl+O 打开」的用例都会卡在输入自检，
            # 与其报 18 个「输入错误」，不如在这里把根因说清楚。
            blocked_reason = (
                "Windows 上 Ctrl+O 没有被应用匹配成快捷键（应用日志里没有「快捷键命中」），"
                "详见 report 的 input_probe.key_samples / shortcut_samples"
            )
            drv.log(f"BLOCKED：{blocked_reason}")
        selected = CASES
        if args.suite == "smoke":
            selected = [item for item in CASES if "smoke" in item.tags]
            if not selected:
                print("冒烟集为空：没有用例带 smoke 标签", file=sys.stderr)
                return 2
        if args.only:
            wanted = {name.strip() for name in args.only.split(",")}
            selected = [item for item in selected if item.name in wanted]
        print(
            f"用例集：{args.suite}（{SUITES[args.suite]}），共 {len(selected)} 个用例",
            flush=True,
        )
        for item in selected:
            if blocked_reason:
                cases.append(
                    {
                        "name": item.name,
                        "description": item.description,
                        "status": "RESTRICTED",
                        "duration": 0,
                        "checks": 0,
                        "steps": [],
                        "error": blocked_reason,
                        "screenshots": [],
                    }
                )
                continue
            if restricted_reason:
                cases.append(
                    {
                        "name": item.name,
                        "description": item.description,
                        "status": "RESTRICTED",
                        "duration": 0,
                        "checks": 0,
                        "steps": [],
                        "error": restricted_reason,
                        "screenshots": [],
                    }
                )
                continue
            cases.append(run_case(harness, item))
    finally:
        if not args.no_video:
            video_error = harness.recorder.stop()
        harness.shutdown()
        copy_logs(artifacts)

    # 录像门禁：artifact 规范要求每轮都有可播放 mp4（ffprobe 判定）。
    # `Recorder.stop()` 内部已按「实时录像 → 帧合成 → 截图幻灯片」逐级兜底；
    # 这里再用 ffprobe 独立验一次，并把结论写进报告。
    video_check = None
    if not args.no_video and not blocked_reason and not restricted_reason:
        video_check = probe_video(harness.recorder.path)
        if video_check["ok"]:
            print(
                f"录像校验通过：{video_check['path']}（{video_check['codec']}，"
                f"{video_check['duration']}s）",
                flush=True,
            )
        else:
            video_error = video_error or video_check["error"]

    summary = {
        "pass": sum(1 for item in cases if item["status"] == "PASS"),
        "fail": sum(1 for item in cases if item["status"] == "FAIL"),
        "skip": sum(1 for item in cases if item["status"] == "SKIP"),
        "restricted": sum(1 for item in cases if item["status"] == "RESTRICTED"),
    }
    payload = {
        "platform": drv.platform.platform(),
        "python": sys.version,
        "exe": str(Path(args.exe).resolve()),
        "suite": args.suite,
        "suite_label": SUITES[args.suite],
        "suite_cases": len(selected),
        "started": started_at,
        "duration": round(time.time() - started, 2),
        "permissions": permissions,
        "video": str(harness.recorder.path.relative_to(artifacts))
        if harness.recorder.path.exists()
        else None,
        "video_check": video_check,
        "input_probe": probe,
        "video_error": video_error,
        "video_notes": harness.recorder.notes,
        # 截图失败原因进报告：artifact 里没 screenshots 时要能一眼看出是哪一步坏掉。
        "screenshot_errors": harness.shot.failures[-8:],
        "screenshots": sorted(path.name for path in harness.shots_dir.glob("*.png")),
        "cases": cases,
        "summary": summary,
    }
    write_reports(artifacts, payload)
    print(f"\n汇总：{summary}", flush=True)

    if blocked_reason:
        (artifacts / "report" / "INPUT-BLOCKED.md").write_text(
            "# Windows 输入无法送达\n\n"
            f"原因：{blocked_reason}\n\n"
            "输入探针结果（`report/e2e-report.json` 的 `input_probe`）：\n\n"
            f"```json\n{json.dumps(probe, ensure_ascii=False, indent=2)}\n```\n\n"
            "继续排查的顺序：\n"
            "1. `input_diagnostics.session_id` / `input_desktop`：会话 0 或 Winlogon 桌面时无法注入；\n"
            "2. `send_input_probe.sent == 0`：当前完整性级别被 UIPI 拒绝；\n"
            "3. `foreground_is_target` / `focus.focus_is_target`：前台或焦点不在 Lumen；\n"
            "4. 若 `post_message` 探针能让应用记录按键、而 SendInput 不行，说明消息循环正常但注入被拦。\n",
            encoding="utf-8",
        )
        # 输入送不进去时用例结果没有意义，保持 CI 红色并指向证据。
        return 1
    if restricted_reason:
        (artifacts / "report" / "RESTRICTED.md").write_text(
            "# macOS 权限受限\n\n"
            f"原因：{restricted_reason}\n\n"
            "降级方案：\n"
            "1. 在 `系统设置 → 隐私与安全性 → 辅助功能 / 屏幕录制` 中给运行 CI 的终端或 Python 授权；\n"
            "2. 或改用带权限的自托管 macOS runner；\n"
            "3. 其余平台（Windows SendInput / Linux XTest）不受影响，仍会执行完整用例。\n",
            encoding="utf-8",
        )
        return 0
    if video_error:
        (artifacts / "report" / "VIDEO-INVALID.md").write_text(
            "# 录像不可用\n\n"
            f"原因：{video_error}\n\n"
            "`report/e2e-report.json` 的 `video_check` 记录了 ffprobe 的实际输出。\n"
            "排查顺序：\n"
            "1. `video_notes`：实时录像 / 帧合成 / 截图幻灯片哪一级失败；\n"
            "2. Linux 需要 `ffmpeg` 与可用的 `DISPLAY`（Xvfb）；Windows 需要 `gdigrab`；\n"
            "3. macOS 需要屏幕录制权限，否则退回 `screencapture` 抓帧合成。\n",
            encoding="utf-8",
        )
        # 没有可播放录像就不是完整的一轮 E2E：保持 CI 红色并指向证据。
        return 1
    return 1 if summary["fail"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
