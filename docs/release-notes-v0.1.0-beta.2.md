# Lumen v0.1.0-beta.2 发布说明

| 项目 | 内容 |
| --- | --- |
| 版本 | `0.1.0-beta.2`（未打 tag） |
| 日期 | 2026-12-20 |
| 平台 | Windows x64、macOS（通用）、Linux x64 |
| 范围 | 修正确性 / 可用性 / 稳定性，**不新增功能** |
| 校验 | 全量 233 条测试通过；fmt / clippy（`-D warnings`）/ build / `cargo deny` / Windows 交叉编译全绿；三平台 GUI E2E 各 19/19 |

## 这一版做了什么

上一版（`0.1.0-beta`）把「打开 → 浏览 → 解压 → 创建 ZIP」闭环打通，
但 Win11 真机报告暴露了一批交互与细节问题。这一版逐条修完，并把
**三平台 GUI E2E 接进 CI**，用真实系统键鼠去撞，把撞出来的真实缺陷一并修掉。

功能集合与 beta 完全一致：打开并浏览 ZIP / 7Z / TAR 家族 / GZ·BZ2·XZ 单文件流，
图标与列表视图、检查器、解压（四种同名策略）、创建 ZIP、文本与图片预览、
加密 ZIP 读取、任务中心与取消。

## 三平台 GUI E2E 结果

E2E 工作流：[`.github/workflows/e2e.yml`](../.github/workflows/e2e.yml)，
说明文档：[`docs/e2e.md`](e2e.md)。

| 平台 | 输入注入 | 录像 | 用例 | 结果 |
| --- | --- | --- | --- | --- |
| Windows（`windows-latest`） | Win32 `SendInput`（40 字节 `INPUT` 联合体） | `ffmpeg -f gdigrab` | 19 | **19/19 PASS** |
| macOS（`macos-latest`） | Quartz `CGEventPost`（真实键码 + 每事件显式 flags） | `screencapture` 抓帧 + ffmpeg 合成 | 19 | **19/19 PASS** |
| Linux（`ubuntu-latest` + Xvfb + openbox） | X11 `XTestFake*` | `ffmpeg -f x11grab` | 19 | **19/19 PASS** |

覆盖的 19 个用例：窗口行为（默认尺寸 / 拖动 / 缩放 / 双击最大化与还原）、
ZIP / 7Z / TAR 家族 / 单文件流解压、空文件与空目录、损坏与不支持格式、
加密 ZIP、头部加密 7Z、zip-slip、1500 条目目录、嵌套压缩包、嵌套目录、
视图与排序与选择、文本与图片预览、同名冲突四种策略、新建 ZIP、
双击打开外部程序、返回首页。

每个用例的产物都做**逐条目比对**（名称、大小、SHA256，含空文件 / 空目录 /
中文 / 空格 / emoji），并检查解压根目录下没有越界写入。每次运行产出
`report/`（JSON + Markdown）、`video/`、`screenshots/`、`logs/` 并作为 artifact 上传。

## 修复清单

### Windows 真机报告（Win11）

窗口：自绘标题栏三键（最小化 / 最大化 / 关闭）、标题栏拖动、八向缩放、
双击标题栏在最大化与还原之间切换、默认尺寸按工作区夹取、压缩包内新增「首页」。

打开与错误：头部加密 7Z 正确密码可打开、密码框回显开关、错误态不再残留旧包信息、
错误码不重复、按真实格式给出原因、打开对话框列出文件夹、内嵌压缩包在应用内打开。

解压与创建：单文件 GZ 不再显示 0 B、新建 ZIP 时间戳不再是 1980、zip-slip 计数一致、
任务面板不再自动弹出、失败带原因、同名策略逐项询问。

界面与输入：GUI 子系统（Windows 不再弹控制台黑框）且日志写平台日志目录、
矢量图标取代 Emoji、用途卡片铺满整行、高级选项内容补齐、
输入框支持 Ctrl+A / Ctrl+V 与光标与水平滚动与 IME 组字、
长文本 Toast 不再挤掉按钮、底部工具栏不再压住末行、动效改为 150–300 ms 非线性缓动、
双击条目语义（文件夹进入 / 压缩包应用内打开 / 文件解压后打开）。

### 三平台 E2E 发现并修掉的真实缺陷

| 问题 | 根因 | 修复 |
| --- | --- | --- |
| macOS 界面完全没有文字 | `gpui-platform` 未启用 `font-kit`，字形加载为空 | 打开该特性 |
| Windows 标题栏拖不动、缩放无效 | `gpui_platform_windows` 未实现 `start_window_move` / `start_window_resize` | 平台层自己实现窗口移动 / 八向缩放 |
| Windows 双击标题栏后应用整体卡死（按键全部无响应） | 拖动曾借 `WM_NCLBUTTONDOWN` 交给系统，该消息进入同步泵消息的模态循环，把消息重入地分发回 GPUI（状态是 `RefCell`，不可重入） | 改为非阻塞：记录初始矩形 + 后台线程轮询按键状态 + `SetWindowPos` |
| 双击只能最大化、不能还原 | GPUI 的 `zoom_window()` 只做 `SW_MAXIMIZE`，已最大化时是空操作 | 平台层 `toggle_maximize()`：`IsZoomed` 判断后 `SW_MAXIMIZE` / `SW_RESTORE` |
| Windows 注入的键盘事件全部丢失 | E2E 驱动的 `INPUT` 只声明了 `KEYBDINPUT`（32 B），`SendInput` 静默返回 0 | 改为 40 B 联合体 + 断言结构尺寸 + 校验返回值（测试基建） |
| E2E 截图从未进入 artifact | 单帧截图把输出选项 `-frames:v` 放在 `-i` 之前，ffmpeg 每次失败，兜底分支又不可达 | 修正参数顺序 + 多级截图兜底 + 失败原因进报告 |

## 已知限制

1. **Windows 窗口拖动没有 Aero Snap**：拖动/缩放由应用自己 `SetWindowPos` 实现
   （为的是绝不重入系统模态循环），因此贴边吸附、拖到屏幕顶自动最大化的系统行为
   不存在。双击最大化、标题栏三键、八向缩放都正常。
2. **无障碍树未接入**：界面元素没有暴露给 Windows UIA / macOS AX / Linux AT-SPI，
   读屏软件目前只能读到窗口标题；这是后续版本的独立工作项。
3. **高级选项与分卷未做**：7Z 创建、加密创建、分卷压缩仍在排期，
   当前「高级选项」只包含已实现项。
4. **图标视图未虚拟化**：单目录上万项时建议切列表视图（列表是虚拟滚动的）；
   1500 条目场景已在 E2E 中验证可用。
5. **Linux 无原生三键**：`gpui_platform_linux` 未实现最小化 / 最大化，
   界面只画关闭键，另外两个动作交给桌面环境提供的标题栏。
6. **macOS 首次打开需授权**：应用未签名，需在「系统设置 → 隐私与安全性」允许；
   E2E 里的辅助功能 / 屏幕录制同理（CI 上会显式标记受限，不伪装成通过）。
7. **体积单位口径**（QA-019）：检查器的「大小」是压缩包文件体积，「解压后」是内容总量，
   不承诺与系统文件管理器逐字节一致。
8. **图片预览告警**（QA-022）：极少数 PNG 会触发 GPUI 图片管线的一条内部告警，
   该日志目标默认关闭、预览显示正常。

## 安装

当前仍为可执行压缩包（未签名、无安装器）：

- Windows：解压后运行 `lumen.exe`；本版起不再弹控制台窗口，日志在
  `%LOCALAPPDATA%\Lumen\logs\lumen.log`。
- macOS：解压得到 `Lumen.app`，首次打开需允许未签名应用；
  日志在 `~/Library/Logs/Lumen/lumen.log`。
- Linux：解压后 `./lumen [压缩包]`，需要 Vulkan 与 X11/Wayland 图形栈；
  日志在 `~/.local/state/lumen/logs/lumen.log`。

## 后续计划

- 设置页与深色模式、多语言（i18n）。
- 7Z 创建、加密创建、分卷压缩。
- 系统右键菜单与文件关联。
- 无障碍树接入（UIA / AX / AT-SPI）。
- 图标视图虚拟滚动。
