# Windows / macOS / Linux GUI E2E

Lumen 的 E2E 不是「调用 CLI 检查返回值」，而是**用真实系统键鼠事件驱动真实窗口**，
再对解压/创建产物做逐条目校验。目的：把 Win11 真机报告里的交互路径固化成可重复的 CI 检查。

- 工作流：
  - `.github/workflows/e2e.yml`：**唯一实现**（可复用 workflow，矩阵 / 构建 / 依赖 / artifact 都在这里）
  - `.github/workflows/e2e-smoke.yml`：PR 门禁 → `suite=smoke`
  - `.github/workflows/e2e-full.yml`：每日 03:00 UTC / 手动 / tag `v*` → `suite=full`
- 脚本：`tests/e2e/`
  - `make_data.py`：生成样本与 `manifest.json`（期望值）
  - `e2e_driver.py`：窗口定位、SendInput / XTest / CGEvent、录屏、截图
  - `run_e2e.py`：用例、校验、报告
- 产物：`report/`（JSON + Markdown）、`video/`、`screenshots/`、`logs/`

## 0. 用例集拆分（v0.2.0 之后）

| 用例集 | 触发 | 用例数 | 时间预算 | artifact 名 |
| --- | --- | --- | --- | --- |
| `smoke` | 每个 PR / merge_group | 9（核心路径） | 执行 ≤ 480s，硬上限 720s | `e2e-smoke-<OS>-<attempt>` |
| `full` | 每日 schedule、手动 dispatch、push tag `v*` | 27 | 单 job 75 min | `e2e-full-<OS>-<attempt>` |

- **只有一份脚本、一套判据**：冒烟集不是另一套用例，而是「带 `smoke` 标签的用例」。
  新增用例时在装饰器里决定是否进冒烟集（`@case("...", "...", ["open", "extract", "smoke"])`），
  两个入口因此不会漂移。
- 冒烟集覆盖的核心路径：输入组件、打开 ZIP/7Z、全量解压、新建 ZIP、新建 7Z、
  路径穿越（zipslip）、损坏包错误态、手动校验、返回首页。
- 全量集保留全部既有用例（含 1500 项、嵌套包、加密、冲突策略、设置持久化、取消创建）。
- 时间预算由 `e2e.yml` 的 `Check smoke time budget` 步骤执行：超过 480s 打 warning，
  超过 720s 直接失败（避免慢用例悄悄把 PR 反馈拖到十几分钟）。
- **录像门禁**：`run_e2e.py` 在结束时用 `ffprobe` 独立校验 mp4（必须有视频流、时长 > 0），
  不通过时写 `report/VIDEO-INVALID.md` 并以退出码 1 结束。`Recorder` 内部仍是
  「实时录像 → 帧合成 → 截图幻灯片」三级兜底，但**兜底也失败就必须红**。

### 如何手动触发全量

- GitHub UI：Actions → `e2e-full` → Run workflow（`suite` 可选 `full`/`smoke`）。
- GitHub CLI：

  ```bash
  gh workflow run e2e-full.yml --ref main -f suite=full
  gh run watch "$(gh run list --workflow=e2e-full.yml --limit 1 --json databaseId -q '.[0].databaseId')"
  ```

- 只跑本地某几个用例：`--only extract_zip,create_zip`（与 `--suite` 叠加）。
- 发布前：`git push origin v0.3.0` 会同时触发 `e2e-full`（tag 门禁）与 `ci.yml`。

## 1. 三平台矩阵

| 平台 | Runner | 键鼠 | 录像 | 截图 |
| --- | --- | --- | --- | --- |
| Windows | `windows-latest` | Win32 `SendInput`（`INPUT`/`KEYBDINPUT`，Unicode） | `ffmpeg -f gdigrab` | gdigrab / PyAutoGUI |
| Linux | `ubuntu-latest` + Xvfb + openbox | X11 `XTestFake*`（`libXtst`） | `ffmpeg -f x11grab` | x11grab / PyAutoGUI |
| macOS | `macos-latest` | Quartz `CGEventPost`（HID event tap） | `screencapture` 定时抓帧（3 fps 时移）→ `ffmpeg` 合成 | `screencapture` / PyAutoGUI |

说明：

- Windows 没有用 PyAutoGUI 的 `click()/write()` 作为主路径，而是直接调用
  `SendInput`：PyAutoGUI 底层也是 SendInput，但它的 `write()` 不支持 Unicode，
  且全局 FAILSAFE 会在鼠标移到屏幕角落时中断 CI。PyAutoGUI 仍用于截图兜底。
- 坐标全部由「窗口左上角 + 相对偏移」换算（`Window.point(dx, dy)`），
  不写死屏幕绝对坐标；窗口拖动/最大化后重新读取几何再计算。
- 所有等待都是轮询（`wait_until`），失败信息包含窗口标题、几何与截图名。

## 2. 覆盖范围

| 用例 | 覆盖点 |
| --- | --- |
| `window_controls` | 默认窗口在工作区内、拖动标题栏、双击最大化、右边缘缩放 |
| `input_component` | 输入组件（`crates/lumen-ui/src/input.rs`）：Home/End 定位、Shift 选区、Ctrl+A/C/V/X、中文与 emoji 粘贴、密码框禁止复制 |
| `extract_zip` | 打开 ZIP、列表视图、全量解压 |
| `extract_7z` | 7Z 打开与解压 |
| `extract_tar_family` | TAR / TAR.GZ / TAR.BZ2 / TAR.XZ |
| `extract_streams` | GZ / BZ2 / XZ 单文件流（含大小显示，报告 §4.2） |
| `empty_and_dirs` | 空包、只含空目录的包 |
| `corrupt_and_unsupported` | 损坏包、RAR 不支持格式、错误后可恢复（报告 §3.3） |
| `encrypted_zip` | ZipCrypto 密码解压 |
| `header_encrypted_7z` | 头部加密 7Z 用正确密码打开（报告 §3.4） |
| `zipslip` | 路径穿越条目被忽略、无越界写入、计数一致（报告 §4.3） |
| `many1500` | 1500 项滚动到底、全量解压（报告 §3.2） |
| `nested_archive` | 双击内层压缩包在应用内打开、可返回外层（报告 §5.9） |
| `nested_dirs` | 进入子目录、Alt/⌘+↑ 返回（报告 §2.3） |
| `views_sort_select` | 图标/列表切换、按名称/大小/时间排序、目录优先、解压所选 |
| `preview_text_image` | 文本与图片预览 |
| `conflict_policies` | 替换 / 保留两者 / 跳过 / 询问逐项选择（报告 §3.6） |
| `create_zip` | 新建 ZIP 的内容、SHA256、时间戳不是 1980（报告 §4.1） |
| `create_7z` | 新建 7Z：LZMA2、空目录、0 B、中文/空格/emoji、时间戳（报告 §4.0） |
| `create_7z_encrypted` | 7Z AES-256 + 头部加密：密码二次确认拦截、无密码不可列名（报告 §4.2） |
| `create_zip_aes` | ZIP AES-256：7z 可解密、Python `zipfile` 不可读（报告 §4.2） |
| `verify_archive_ok` | Ctrl+Shift+T 手动校验正常包：条目数、结论日志（报告 §4.3） |
| `verify_archive_corrupt` | 坏 CRC：返回 VF-01 并指出失败条目（报告 §4.3） |
| `create_cancel` | 取消创建：无成品、无 `.lumen-create-*` 残留（报告 §4.4） |
| `settings_persist` | 设置原子写/0600/无密码，重启恢复 7Z 与上次目录（报告 §4.5） |
| `double_click_open_external` | 双击文件解压到临时目录（报告 §5.8） |
| `exit_to_home` | Esc / Ctrl+W 回首页并可重新打开（报告 §2.3） |

样本由 `make_data.py` 生成，覆盖：中文、空格、emoji 文件名、空文件、空目录、
深层路径、1500 项、嵌套包、4 种同名策略所需的冲突文件。

## 3. 校验规则（“校验所有内容”）

- 每个解压用例都对目标目录做递归比对：
  - 相对路径集合必须**完全相等**（多一个文件也算失败）；
  - 每个文件的大小、SHA256 与 `manifest.json` 一致；
  - 空目录必须存在；
  - zip-slip 用例额外断言目标目录之外没有 `evil*.txt`。
- 「解压根」自动识别：界面会按规格 6.7 智能建子文件夹（包内根目录只有一个文件夹时不建），
  所以比对时先定位真实根（目标目录或目标目录下的一层子目录），再逐条目比对。
- 新建 ZIP 用 Python `zipfile` 读取：条目名、内容 SHA256、时间戳年份 ≥ 2020。
- 新建 7Z 用系统 `7z` 作 oracle：`7z t` 校验 CRC，`7z x` 解出后逐条目比对
  名称/大小/SHA256，另外断言 `Method = LZMA2`、空目录条目存在、`Modified ≥ 2020`；
- ZIP AES 额外断言 `7z t -p` 通过、`7z l -slt` 显示 `AES-256`、Python `zipfile`
  读取条目抛 `RuntimeError/NotImplementedError`（说明不是明文存储）；
- 7Z 头部加密额外断言：无密码 `7z l` 失败、有密码可列名与校验；
- 密码安全：用例结束检查应用日志不含明文密码；
- 取消创建：触发后轮询目标目录，确认既无成品也无 `.lumen-create-*` 临时文件；
- 设置持久化：直接校验 `settings.json` 的字段（schema/default_format/verify/last_create_dir）、
  Unix 权限 0600、不含 `password/secret/salt`；随后重启应用并在 GUI 里再建一个包，
  用「落在上次目录 + `.7z` 扩展名」证明设置被真实加载。
- 单文件流用例校验解压后大小与内容（覆盖报告 §4.2 的 0 B 显示问题）。
- 冲突策略按语义校验（与解压根位置无关）：`skip` 不得出现新内容、`replace` 不得留旧内容
  也不得出现 ` (1)` 副本、`keep_both` / `ask` 必须出现 ` (1)` 副本。
- `7z` 只用于**生成**样本、以及创建类用例的**只读校验**（`t` / `l` / `x` 到临时目录）；
  期望值来自 Python 标准库计算出的哈希，不使用任何 CLI 代替 GUI 操作。

## 4. 失败与证据

- 用例失败：状态记 `FAIL`，保留 traceback、最后步骤、窗口标题/几何、
  `screenshots/<case>-failure.png`；进程继续跑后续用例，最后以退出码 1 让 CI 变红。
- 视频：整个 job 一段 mp4（`video/e2e-<platform>.mp4`）。
- 日志：运行结束把平台日志目录复制到 `logs/`
  （Windows `%LOCALAPPDATA%\Lumen\logs`、macOS `~/Library/Logs/Lumen`、
  Linux `$XDG_STATE_HOME/lumen/logs`）。
- 报告：`report/e2e-report.json`（机器可读）+ `report/e2e-report.md`（汇总表）。

## 5. macOS TCC（辅助功能 / 屏幕录制）

GitHub 托管 macOS runner **不能**脚本化授予 TCC 权限。脚本会：

1. 用 `AXIsProcessTrusted()` / `CGPreflightScreenCaptureAccess()` 探测；
2. 拿不到辅助功能权限时，把全部 GUI 用例标记为 `RESTRICTED`，
   写出 `report/RESTRICTED.md`，job 不误报成功而是明确标注受限；
3. 给出降级方案：在自托管 runner 的「隐私与安全性 → 辅助功能 / 屏幕录制」里
   给 Python/终端授权后重跑；Windows/Linux 仍执行完整用例。

这是唯一允许“非红”的受限分支；其他平台任何失败都会让 CI 变红。

## 6. 本地运行

Linux（最接近 CI）：

```bash
cargo build --release --locked
sudo apt-get install -y xvfb openbox xdotool ffmpeg p7zip-full mesa-vulkan-drivers
Xvfb :99 -screen 0 1600x1000x24 -ac +extension RANDR &
DISPLAY=:99 openbox &
python3 -m venv .venv-e2e
.venv-e2e/bin/pip install pillow
DISPLAY=:99 E2E_SCREEN=1600x1000 \
  VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  .venv-e2e/bin/python tests/e2e/run_e2e.py \
  --exe target/release/lumen --artifacts artifacts/e2e
```

- `E2E_SCREEN=宽x高`：无头环境的 `xrandr` 输出不一定可靠，显式告知屏幕尺寸；
  **必须与 Xvfb 的 `-screen` 一致**，否则 `ffmpeg x11grab` 会报
  `Capture area ... outside the screen size`，录像与截图全失败（用例仍可能通过，但 artifact 不合格，
  会被录像门禁判红）；
- `VK_ICD_FILENAMES`：无 GPU 时用 Mesa 的软件 Vulkan（lavapipe），否则 GPUI 起不来窗口；
- 没有窗口管理器时也能跑，但「最大化/缩放」断言会显式跳过并在报告里记录。

只跑冒烟集（PR 门禁的内容）：把上面的命令加上 `--suite smoke`。

Windows（管理员 PowerShell 安装 7zip/ffmpeg 后）：

```powershell
cargo build --release --locked
python -m pip install pyautogui pillow
python tests/e2e/run_e2e.py --exe target\release\lumen.exe --artifacts artifacts\e2e
```

macOS：

```bash
brew install p7zip ffmpeg
python3 -m venv .venv-e2e
.venv-e2e/bin/pip install pyautogui pillow pyobjc-framework-Quartz pyobjc-framework-ApplicationServices
caffeinate -dimsu .venv-e2e/bin/python tests/e2e/run_e2e.py \
  --exe target/release/lumen --artifacts artifacts/e2e
```

只跑某个用例：`--only extract_zip,create_zip`。

v0.2.0 起脚本会设置 `LUMEN_CONFIG_DIR=<artifacts>/config`，让设置文件写进本次 artifact，
避免上一次运行的默认格式/上次目录影响断言（`env::config_dir` 的测试钩子，生产环境不设则走平台惯例）。

### 等待与状态判据

- 所有等待都是轮询（0.25–0.3s），没有整段 sleep；超时上限：
  解压产物 45s、新建 ZIP 45s、打开压缩包 25s、回首页 12s；
- 「打开成功/回到首页」以**窗口标题**为判据：压缩包打开后标题变成
  `Lumen — basic.zip`（嵌套包是 `Lumen — outer.zip › inner.zip`），回首页恢复 `Lumen`；
- 「解压/创建失败」以应用自己的日志为判据：一旦出现 `解压失败`/`创建压缩包失败`
  立即失败并带上错误码与原因，不再干等超时（`OPEN-04 需要密码` 属正常流程，已排除）；
- 这两条让失败用例的耗时从 ~96s 降到几秒，避免一个失败拖垮整轮。

## 7. CI 迭代调试设计

Windows/macOS runner 无法在本地预演，因此脚本按“可在 CI 里迭代”设计：

- 每一步都有带时间戳的日志（stdout 实时 flush），失败能定位到具体动作；
- 每个用例独立：失败不中断后续用例，报告里逐条列出；
- 等待全部带超时与描述（例如“等待解压产物 …”），超时会带最后错误；
- 失败必留截图 + 窗口标题；报告/视频/日志全部作为 artifact 上传；
- 需要新依赖时在工作流内安装（7zip、ffmpeg、xdotool、openbox、pyobjc）。

建议在分支保护里把 `gui-e2e (windows-latest)` 设为 required check；
Linux/macOS 可先设为非阻断（macOS 受 TCC 限制），稳定后再全部设为 required。

### 本地/提交前验证记录

Linux（Xvfb 1600×1000 + openbox + lavapipe，`cargo build --release`）：

```
window_controls PASS   input_component PASS   extract_zip PASS   extract_7z PASS
extract_tar_family PASS   extract_streams PASS   empty_and_dirs PASS
corrupt_and_unsupported PASS   encrypted_zip PASS   header_encrypted_7z PASS
zipslip PASS   many1500 PASS   nested_archive PASS   nested_dirs PASS
views_sort_select PASS   preview_text_image PASS   conflict_policies PASS
create_zip PASS   double_click_open_external PASS   exit_to_home PASS
汇总：PASS 20 / FAIL 0 / SKIP 0 / RESTRICTED 0（含 256.8s mp4 录像与逐用例截图）

v0.2.0（可信创建，共 27 个用例）：

```
window_controls PASS   input_component PASS   extract_zip PASS   extract_7z PASS
extract_tar_family PASS   extract_streams PASS   empty_and_dirs PASS
corrupt_and_unsupported PASS   encrypted_zip PASS   header_encrypted_7z PASS
zipslip PASS   many1500 PASS   nested_archive PASS   nested_dirs PASS
views_sort_select PASS   preview_text_image PASS   conflict_policies PASS
create_zip PASS   create_7z PASS   create_7z_encrypted PASS   create_zip_aes PASS
verify_archive_ok PASS   verify_archive_corrupt PASS   create_cancel PASS
settings_persist PASS   double_click_open_external PASS   exit_to_home PASS
汇总：PASS 27 / FAIL 0 / SKIP 0 / RESTRICTED 0（371.6s，mp4 370.9s，h264，`ffprobe` 可播放）
```

Windows / macOS 由本工作流在托管 runner 上执行（本轮均 27/27）；前 3 次运行可能需要根据
runner 的实际分辨率/权限调整环境变量（见「已知限制」），这些都由报告里的
失败原因与截图直接定位。

## 8. 首轮三平台真机跑的结论与修复

首轮 CI（run 50507407983）暴露的问题和对应修复：

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| Windows job 0 用例、进程直接退出 | runner 的 stdout 是 cp1252，脚本启动时打印的中文「权限/环境」触发 `UnicodeEncodeError` | 脚本入口 `force_utf8_output()` 把 stdout/stderr 重配为 UTF-8；workflow 设 `PYTHONIOENCODING=utf-8`、`PYTHONUTF8=1` |
| macOS 15 个用例超时 | 驱动用「keyCode 0 + Unicode 串」打字，而 GPUI 的 macOS 后端用 `NSEvent.keyCode` + `UCKeyTranslate` 算字符 → 输入全变成 `a`，路径无效 | 驱动改为发送真实键码（ASCII 全表 + Shift），非 ASCII 走系统剪贴板 + ⌘V |
| macOS 界面一个字都没有（截图纯色块） | `gpui_platform_macos` 默认关闭 `font-kit`，字体发现被编译掉 | `gpui-platform` 显式开启 `font-kit` feature |
| macOS 键盘事件不稳定 | 只调了 `cx.activate(true)`，窗口没 `makeKeyAndOrderFront` | 建窗时 `window.activate_window()` |
| macOS 录像 0 字节 | `avfoundation` 在无显示设备的 runner 上抓不到帧（已改为默认不用） | 默认用 `screencapture -x` 以 3 fps 时移抓帧（`sips -Z 1280` 缩图）→ 结束后 ffmpeg 合成 mp4；仍失败则用运行期关键截图拼幻灯片，保证 artifact 里有可播放视频 |
| 整轮 1286s 逼近超时 | 每个失败用例都等满 90s | 收紧到 25–45s，并用「窗口标题 + 应用日志」做状态判据，失败立刻带原因退出 |

## 9. 第二轮（run 50513616264）的结论与修复

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| macOS 18 个用例卡在「打开 XX 未完成」，路径被输成 `?RUNNER?WORK?LUMEN?` | 逐字符发键时只在需要 Shift 的字符上调用 `CGEventSetFlags`；`U` 用过 Shift 之后状态粘住，后续 `/` 变 `?`、`2` 变 `@` | 每个字符事件都显式 `CGEventSetFlags(event, flags)`（含 `0`），Shift 不再是残留状态 |
| 输入错了只能等 25s 超时 | 没有输入回读 | 新增 `type_checked()`：全选 + 复制 + 读剪贴板（先写哨兵，避免读到旧内容）逐字符比对，不一致立刻失败并留截图；密码框按设计禁止复制，跳过自检且不打印明文 |
| Windows 19 个用例全败，Ctrl+O 唤不出面板、标题栏拖不动 | ① 进程未声明 DPI 感知，`GetWindowRect`/光标坐标被虚拟化；② 窗口不是前台，`SendInput` 的键打给了别的窗口；③ `gpui_platform_windows` 没实现 `start_window_move`/`start_window_resize`，自绘标题栏在 Windows 上根本无法拖动 | ① 启动即 `SetProcessDpiAwarenessContext(PER_MONITOR_V2)`（回退 `SetProcessDpiAwareness`/`SetProcessDPIAware`）；② 每次键鼠前 `ensure_foreground()`：`ShowWindow`+`SetForegroundWindow`，必要时 `AttachThreadInput` 抢前台并点一下标题栏，把前台窗口标题写进日志；③ 平台层新增 `lumen_platform::window`，用 `WM_NCLBUTTONDOWN` + `HT*` 命中码把拖拽/缩放交回系统（Windows 才生效） |
| Windows 按键名解析不出 | `SendInput` 只给了虚拟键，`wScan=0`；GPUI 从 `WM_KEYDOWN` 的 lParam 高位取扫描码 | 注入时补 `MapVirtualKeyW(vk, 0)`，方向键/Home/End 等加 `KEYEVENTF_EXTENDEDKEY` |
| Windows 视频缺 moov | `Recorder.stop()` 用 `SIGINT`，Windows 上无效，ffmpeg 变孤儿；`_is_playable` 只看体积，误判成功 | 停止改为向 ffmpeg stdin 写 `q` 并 wait（超时才 terminate→kill）；之后用 `ffprobe` 校验视频流，不通过就走帧/截图合成兜底 |

Windows 的窗口拖拽/缩放属于**应用缺陷**（真实用户也拖不动），修复写在平台层；
E2E 只是把它暴露出来。

## 10. 第三轮（run 50519017586）的结论与修复

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| macOS 只剩 `exit_to_home`：Esc/⌘W 后仍停在 `Lumen — basic.zip` | 上一个用例双击打开了外部程序（rdedit/预览），macOS 把前台交给了它，之后的按键全打在别的应用上 | 驱动新增跨平台 `ensure_foreground()`：macOS 用 `osascript` 把 Lumen 的进程设回 frontmost，Linux 用 `xdotool windowactivate`，Windows 用 `SetForegroundWindow`+`AttachThreadInput`+`SetFocus`；在每个用例开始、回首页、打开/解压前调用，`home()` 重试时再抢一次 |
| Windows 全部用例「输入完全没到应用」 | 需先区分「注入没发生」「前台/焦点不对」「会话隔离」 | 新增启动时的**输入探针** `probe_input()`：记录会话号、输入桌面名、前台/焦点窗口、`SendInput` 返回值与错误码、DPI、`GetWindowRect` vs DWM 矩形、点击坐标标注截图，并发送一次真实按键看应用 debug 日志有没有收到；收不到时再用 `PostMessage` 做对照（仅诊断） |
| Windows 按键日志读不到（诊断本身失效） | `read_log_tail` 用文本模式 `seek(字节偏移)`，日志含中文时是未定义行为，静默读不到内容 | 改为二进制模式读取再 `decode("utf-8", "replace")` |
| 点标题栏后普通字符键没有接收者 | 拖动命中区拿走了焦点，全局快捷键还能用，容易误判成「输入到达」 | 标题栏 `on_mouse_down` 里先 `cx.focus_self(window)` 再开始拖动 |

输入探针结果写入 `report/e2e-report.json` 的 `input_probe`；
Windows 上若探针判定按键未送达，整轮标记 RESTRICTED 并输出
`report/INPUT-BLOCKED.md`（含会话/桌面/焦点/注入返回值），同时保持 CI 红色。

## 11. 第四轮（run 50523866670）的结论与修复

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| Windows：鼠标点击到达、`SendInput` 键盘完全无效；会话/前台/焦点/UIPI 都正常 | 键盘版 `INPUT` 结构只声明了 `KEYBDINPUT`，没有联合体填充：x64 上是 32 字节，而 Win32 要求 40 字节（联合体按 `MOUSEINPUT` 对齐）。`cbSize` 不对 → `SendInput` 直接失败返回 0；而鼠标路径用的是含 `MOUSEINPUT` 的 40 字节结构，所以「只有键盘不通」 | 驱动改成模块级 `_INPUT`（`ctypes.Union` 含 mi/ki/hi）+ `_send_input()` 检查返回值并记录失败次数/错误码 |
| 之前无法判断「注入失败 / 消息没到 / 应用忽略」 | 缺少分层诊断 | 新增：①记事本对照（同一套调用能否出字）；②三种注入方式 `vk` / `scancode` / `KEYEVENTF_UNICODE` 分别在记事本和 Lumen 上记录结果；③`EnumWindows` 列出 Lumen 进程全部顶层窗口（class/title/pid/tid）+ 线程列表；④应用侧 `LUMEN_INPUT_TRACE=1` 时用线程级 `WH_GETMESSAGE` 钩子在 GPUI 之前记录 `WM_KEYDOWN/WM_CHAR`（默认关闭）；⑤点击坐标标注截图 |
| Windows artifact 缺 screenshots | 阻断分支没有任何用例截图，probe 的截图若失败目录就是空的；上传按子目录 glob 会整个漏掉 | 启动时固定截一张 `startup.png`；上传改成整目录 `artifacts/e2e/` + `if-no-files-found: ignore` |

## 12. 第五轮（旧实现覆盖新实现）的结论与修复

第四轮的修复方向是对的（`INPUT` 改成含 `MOUSEINPUT` 的联合体、x64 = 40 字节），
但驱动里 `Input` 类**后部还留着同名的旧方法**（旧的 `_windows_key` /
`_windows_unicode_key`，只声明 `KEYBDINPUT`，32 字节且不检查返回值）。
Python 后面的定义会覆盖前面的，于是 `hotkey()`、`type_text()` 与顶层探针实际
仍在走 32 字节的旧路径：`SendInput` 静默返回 0，事件被丢弃。

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| `vk`/`scancode` 在记事本和 Lumen 都能送达（`send_text` 走新实现），但 `hotkey("a")`、正常用例的 `type_text` 依旧无输入 | 同名旧方法定义在新实现之后，覆盖了 40 字节版本 | 删掉所有旧键盘实现，`Input` 只保留一套：`_send_input()`（校验返回值）+ `_keyboard_event(mode=vk/scancode/unicode)` + `send_text()` + `_windows_mouse()`；`hotkey`/`type_text`/探针全部走这条链 |
| 结构尺寸再次回归也无人发现 | 没有断言 | 模块加载时断言 `ctypes.sizeof(_INPUT) == 40`（x64）/`28`（x86），不对就直接 `AssertionError` |
| `type_text` 该用哪种注入方式不明确 | 三种方式混用 | 默认 `vk`（唯一在真机上验证过能送达 GPUI 并被根视图处理的方式）；非 ASCII 走剪贴板 + 真实 Ctrl/Cmd+V；`unicode` 只留给 `keyboard_layers()` 诊断 |
| Windows artifact 仍无 `screenshots/` | `Screenshot.capture()` 的兜底分支被错位塞到了 `annotate()` 的 `return` 之后（永远执行不到），函数体只剩 ffmpeg 一支；而 Windows/macOS 的截图命令把**输出**选项 `-frames:v 1` 放在了 `-i` 之前，ffmpeg 每次报错 → `capture()` 返回 `None` | 截图命令改成 `-f gdigrab -i desktop -frames:v 1 -y`（macOS 同理）；`capture()` 重写为「ffmpeg → PowerShell .NET `CopyFromScreen`（Windows）→ PyAutoGUI → PIL `ImageGrab`」逐级兜底，每种手段的失败原因记进 `screenshot_errors`；用例失败时固定截 `screenshots/<case>-failure.png` |

## 13. 第六轮（run 50530426669）的结论与修复

第五轮之后输入注入已经生效（`key_logged: true`、40 张截图、19 个用例都执行了），
但 **Windows 上应用在第一个用例的「双击标题栏」处卡死**，之后所有按键都石沉大海。

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| 18 个用例都卡在「压缩包路径输入错误」（剪贴板仍是 `LUMEN-E2E-CLIP-*` 哨兵），`lumen.log` 在 `19:38:37 标题栏按下` 之后再无任何记录 | 双击标题栏时第二次按下又调用了一次 `WM_NCLBUTTONDOWN`：该消息会进入系统的移动模态循环并同步泵消息，嵌套的第二层模态循环与第一层互相等待鼠标抬起，主线程再也回不到正常消息循环（窗口还在、标题还能读、`SetForeground` 也成功，所以之前的探针全都「通过」） | ①`root.rs` 在 `on_mouse_down` 里对 `click_count >= 2` 直接返回，不启动拖动；②平台层 `begin()` 用 `IN_MODAL_LOOP` 原子标志挡住重入（已在循环里就返回 `false`，交给 GPUI 兜底）；③双击改调 `window::toggle_maximize()`：`IsZoomed` 判断真实状态后 `ShowWindowAsync(SW_MAXIMIZE)` / `SW_RESTORE`，已最大化时会真的还原（GPUI 的 `zoom_window()` 只会最大化） |
| 卡死被误报成「输入错误」 | 没有任何「应用是否还在处理消息」的判据 | 驱动新增 `window_responding()`（`SendMessageTimeoutW(WM_NULL, SMTO_ABORTIFHUNG)`）：每次激活前先探测，卡死直接 `RuntimeError: Lumen 无响应…（hwnd/标题）`；探针结果写进 `input_probe.window_responding` |
| 快捷键是否真的命中无法判断 | 只看到 `WM_KEYDOWN wparam=17/79` 只能证明按键到达，不能证明 GPUI 把 `Ctrl+O` 匹配成了快捷键（`Ctrl+W` 的 `wparam=17/87` 确实到达过） | `OpenSheet` 动作里加 `快捷键命中 ctrl+o` 日志；`open_archive()` 用「日志新增这一行」当判据（`Harness.wait_log`），6s 内没有就直接失败并附窗口标题与日志尾部；启动探针也会按一次 Ctrl+O 记 `shortcut_logged`，Windows 上不命中则整轮 BLOCKED 并写明根因 |
| 双击最大化只有单向断言 | 用例只验证「变大」 | `window_controls` 增加「已最大化时再双击 → 还原」断言，`checks` 从 3 项变成 4 项 |

## 14. 第七轮（run 50533262196）的结论与修复

`window_controls` 4/4 通过、探针 `key_logged/shortcut_logged` 都是 `true`，
但 17 个打开类用例报「日志没有新增…日志尾部 `<空>`」。**截图证明窗口画面停在
首页且与上一张像素级一致**，`lumen.log` 在 `20:08:26.302` 之后不再增长 ——
应用又一次卡进了系统拖拽/缩放模态循环（该循环会应答 `WM_NULL`，所以
`window_responding` 仍是 `true`，按键却永远不被处理）。

| 现象 | 根因 | 修复 |
| --- | --- | --- |
| 拖拽/连点标题栏后应用整体卡死，日志停在 `双击标题栏（切换最大化）` | `WM_NCLBUTTONDOWN` 会让系统进入**同步泵消息**的模态循环，把消息重入地分发回 GPUI（`App` 状态是 `RefCell`，不可重入）。第六轮的 `click_count >= 2` 守卫没挡住：`MouseDownEvent.click_count` 在 Windows 后端两次按下都是 1（只有 `ClickEvent` 才计数），连点仍然会二次进入循环 | 彻底不再用系统模态循环：`window::begin_drag/begin_resize` 改为「记录初始矩形 + 光标位移」，在后台线程里 `GetAsyncKeyState(VK_LBUTTON)` 轮询 + `SetWindowPos`（`SWP_NOZORDER/NOACTIVATE`，最小 820×520，30s 上限）。主线程始终正常跑消息循环，不存在嵌套分发 |
| 日志读取报「尾部 `<空>`」，把根因指向日志 | `read_log_tail` 的游标停在 EOF 之外时永远返回空串，且没有任何提示 | 增加「文件变小就重置游标」保护（应用重启/轮转后仍能读），失败信息里带上 `size/offset`（`Harness.log_state()`），一眼区分「应用没写」与「我们没读到」 |
| E2E 自己的「抢焦点点击」会误触最大化 | `ensure_foreground` 每次都点标题栏正中；连续几次激活点击被系统判成双击 → 最大化/还原来回切 | 去掉这次点击，改用 `AttachThreadInput + SetForegroundWindow + SetFocus`，并用 `GetGUIThreadInfo(hwndFocus)` 校验；焦点仍不对时只记日志、不再点标题栏 |
| `create_zip` 名称输入读回哨兵 | 与上面同一个卡死（面板根本没打开） | `on_new_action` 加 `快捷键命中 ctrl+n`；`create_zip` 以该日志为判据，并新增 `create-sheet.png` 截图，名称框聚焦由 `type_checked` 当场核对 |

## 15. 已知限制

- Windows 的 `SendInput` 受 UIPI 影响：若 runner 以更高完整性级别运行其他窗口，
  输入可能被丢弃；CI 的普通用户会话不受影响。
- Linux 的窗口后端（`gpui_platform_linux`）没有实现最小化/最大化，只有移动与缩放：
  应用在 Linux 上只绘制关闭键，`window_controls` 对「双击最大化」做能力探测后
  显式跳过并写进步骤日志（不算通过）。
- Linux 的窗口原点用 `XTranslateCoordinates` 取（`xdotool getwindowgeometry` 的 Y
  带窗口装饰偏移，openbox 下差 24px，直接用会把点击整体下移一行）。
- Linux 的按键名要按 X11 keysym 映射（`enter` → `Return` 等）；否则
  `XStringToKeysym("enter")` 返回 NoSymbol，事件到应用里变成 `nosymbol`，回车失效。
- macOS 的录像不走 `avfoundation`（无显示设备的 runner 上抓不到帧），而是
  `screencapture -x` 以 3 fps 时移抓帧 + ffmpeg 合成 mp4（v0.2.0 实测：运行 578.7s
  对应 244s 时移录像）；两者都失败时退回「关键截图拼幻灯片」，
  并在报告的 `video_notes` 里写明出处。
- 自动化用键盘优先（Ctrl+O / Ctrl+N / Enter / Tab / Alt+方向），
  只有列表行选择、窗口拖动等必须用鼠标；UI 布局大改时只需更新 `run_e2e.py`
  顶部的尺寸常量（标题栏 52 / 面包屑 40 / 表头 28 / 行高 32）。
- 创建面板的格式/加密/自检都有键盘入口（`Alt+Z` / `Alt+7` / `Alt+E` / `Alt+V`），
  取消全部任务为 `Ctrl+Shift+X`；这些入口在界面上有文案提示，E2E 以应用日志
  「创建格式切换 format=…」「创建加密开关切换」「任务已取消」为判据，不点坐标。
- 7Z 的固实块上限 64 MiB（ADR-0008）：压缩率略低于 7-Zip 默认的无限固实块；
  7Z 手动校验是单次打开、按固实块顺序单遍解码，不依赖目录表顺序；
  重复名在 7Z 规范里本就不允许（ZIP 重名由读取端按名称索引合并）。
- **IME 组字无法注入**：三平台驱动都只发真实键鼠（XTest / SendInput / CGEvent），
  没有输入法协议通道，所以「候选窗 + preedit 下划线」这一段不能靠 E2E 触发。
  输入组件把组字结果落在 `input.rs` 的 `replace_and_mark_text_in_range`（应用日志
  「IME 组字」），由单测覆盖 UTF-16 范围、emoji/CJK 映射与 marked range 清除；
  `input_component` 用例覆盖与之同源的粘贴路径（含中文、emoji）与选区/剪贴板语义。
  真实输入法的候选窗仍需人工在桌面环境验证。

## 16. 输入组件的 E2E 判据（v0.1.0-beta.2 后重构）

输入层已从 `root.rs` 的自绘光标/命中/水平滚动整体换成唯一输入实体
`crates/lumen-ui/src/input.rs::TextInput`（实现 GPUI `EntityInputHandler`，
`StyledText` 画选区与组字下划线，`shape_line` 算光标与滚动）。判据随之更新：

| 行为 | 判据 |
| --- | --- |
| 输入组件已装配 | 启动日志每个字段一条 `输入组件就绪 input="…"`（`input_component` 断言本次启动 ≥ 8 条） |
| 输入与光标定位 | 输入后 `read_field_text()`（Ctrl+A + Ctrl+C + 剪贴板回读）逐字符比对；`Home`/`End` 后再输入必须落在开头/末尾 |
| 选区 | `End` → `Shift+Home` → `Ctrl+C`，剪贴板必须等于整段文本 |
| 粘贴 | 粘贴内容替换当前选区（读回值不重复、不吞字符） |
| 剪切 | `Ctrl+X` 后字段为空，剪贴板保留原文（先读剪贴板，再读字段，避免哨兵覆盖） |
| 密码 | 只显示圆点；`Ctrl+A/C` 不写入剪贴板（哨兵保持不变）；应用日志不含明文 |
| 密码确认走后台 | 回车确认后应用日志必须新增「开始用密码打开压缩包」（`header_encrypted_7z`；旧同步路径没有这条日志） |
| 提交/取消/切换 | Enter 提交、Esc 关闭、Tab 切换字段——全部冒泡到根视图处理，输入组件不吞这些键 |
| 剪贴板回读（驱动侧） | 一律「写哨兵 → 发快捷键 → 每 50 ms 轮询到剪贴板不再是哨兵」，上限 2 s；超时才失败并报出等待时长与最后内容。禁止「发完 Ctrl+C 固定 sleep 再读」——Windows 剪贴板异步写入，第五轮 `input_component` 就是这样被误判成「没有复制」。**行尾规范化**：Windows 的 `Get-Clipboard -Raw` 会在末尾补 CRLF，读回值统一 CRLF → LF 并去掉尾部换行后再比较（单行输入本来就把换行折平），否则严格相等断言会把 `"Xlumen\r\n"` 判成错误。拒绝复制（密码框、空字段）与剪贴板无工具的平台显式区分：前者按空串处理，后者跳过自检。规范化函数由 `python3 tests/e2e/run_e2e.py --self-test` 覆盖（CI 在跑 GUI 之前先执行） |

## 17. 当前结果与 artifact 结构（v0.2.0）

v0.2.0（可信创建）新增 7 个用例后共 **27** 个用例，三平台本轮实测均为 **27/27**：

| 平台 | 用例 | 结果 | 耗时 | 备注 |
| --- | --- | --- | --- | --- |
| Linux `ubuntu-latest`（Xvfb + openbox + lavapipe） | 27 | **27 PASS** | 8m10s | `XTestFake*`；`x11grab` 录像；双击最大化按已知差异显式跳过 |
| Windows `windows-latest` | 27 | **27 PASS** | 8m0s | 复用同一套驱动与判据（`SendInput` 40 B 联合体） |
| macOS `macos-latest` | 27 | **27 PASS** | 12m5s | `CGEventPost` 真实键码；录像为 `screencapture` 3 fps 时移 |

本地 Linux Xvfb 复跑同样 27/27（单轮约 371s，`x11grab` 录像 370.9s、`ffprobe` 可播放）。

### 冒烟集本地实测（2026-12-20，拆分后）

```
$ DISPLAY=:98 E2E_SCREEN=1920x1080 VK_ICD_FILENAMES=.../lvp_icd.json \
  python3 tests/e2e/run_e2e.py --exe target/release/lumen --suite smoke --artifacts artifacts/e2e-smoke

用例集：smoke（PR 冒烟集（打开/解压/创建/安全/校验/导航核心路径）），共 9 个用例
input_component PASS 18.31s   extract_zip PASS 7.13s    extract_7z PASS 6.21s
zipslip PASS 8.9s             corrupt_and_unsupported PASS 13.97s
create_zip PASS 7.78s         create_7z PASS 8.34s      verify_archive_ok PASS 3.89s
exit_to_home PASS 8.78s
录像校验通过：video/e2e-linux.mp4（h264，87.6s）
汇总：PASS 9 / FAIL 0 / SKIP 0 / RESTRICTED 0        耗时 88.46s（退出码 0）
```

- 执行 88.46s，远低于 480s 预算；含构建的 job 在热缓存下约 5 分钟，满足 PR 8 分钟出结论。
- artifact：`report/e2e-report.{json,md}`、`video/e2e-linux.mp4`（`ffprobe` 通过）、
  21 张关键步骤截图、`logs/lumen.log`、`data/`（样本 + manifest）。
- 同轮在 `:99`（屏幕 1364×1024）上先跑过一次：9 个用例同样 PASS，但因为
  `E2E_SCREEN=1920x1080` 与真实屏幕不一致，`ffmpeg x11grab` 报
  `Capture area ... outside the screen size`，录像与截图全部缺失 →
  新加的录像门禁写出 `report/VIDEO-INVALID.md` 并以退出码 1 结束（**用例全过但 artifact 不合格也是红**）。

beta.2 发布时的基线是 **Windows 19/19、macOS 19/19、Linux 19/19**，常规 CI 11/11 全绿。

每个平台的 artifact 是**整个 `artifacts/e2e/` 目录**（`if-no-files-found: ignore`，
任一子目录为空也不会漏掉其它目录）：

```text
artifacts/e2e/
├── report/
│   ├── e2e-report.json      # 每个用例的状态、耗时、步骤、窗口几何、截图清单
│   └── e2e-report.md        # 人读的汇总表（CI 末尾直接 cat）
├── video/
│   └── e2e-<platform>.mp4   # 全程录像（ffprobe 校验可播放，失败走截图兜底）
├── screenshots/             # 启动、探针标注图、每个关键步骤、失败证据
├── logs/
│   └── lumen.log            # 应用日志（含按键/窗口消息/快捷键命中等探针行）
├── data/                    # 样本与 manifest.json（期望值 oracle）
└── work/                     # 各用例的解压/创建产物（用于复现校验失败）
```

报告里额外的诊断字段（排查时先看这几个）：

- `input_probe.key_logged` / `input_probe.shortcut_logged`：按键与 **快捷键**是否
  真的被应用处理（后者依赖应用侧的 `快捷键命中 ctrl+o` 日志）。
- `input_probe.window_responding`：`SendMessageTimeoutW(WM_NULL)` 是否应答，
  用来区分「应用卡死」与「注入失败」。
- `screenshot_errors`：截图各手段的失败原因（为空说明截图链路正常）。
- `cases[].window` / `cases[].steps`：失败时的窗口几何与逐步日志。



## 18. v0.2.0 新增用例的判据（可信创建）

| 用例 | 动作（真实键鼠） | 判据 |
| --- | --- | --- |
| `create_7z` | Ctrl+N → Alt+7 → 名称/内容/位置 → Enter | 日志 `创建格式切换 format=7z`、`创建压缩包完成 verified=true`、`创建后自检通过`；`7z t` 通过；`7z x` 逐条目名称/大小/SHA256 与源一致；`空目录` 条目存在；0 B 文件为 0 B；`Method = LZMA2`；`Modified ≥ 2020` |
| `create_7z_encrypted` | Ctrl+N → Alt+7 → Alt+E → 密码/错误确认 → Enter → 修正 → Enter | 第一次出现 `创建参数校验失败 code=CP-04` 且无产物；修正后产物存在、`7z l` 无密码失败/有密码成功、`7z t -p` 通过、日志无明文密码 |
| `create_zip_aes` | Ctrl+N → Alt+Z → Alt+E → 两次密码 → Enter | `7z l -slt` 含 `AES-256`、`7z t -p` 通过、Python `zipfile.read` 抛异常、日志无明文密码 |
| `verify_archive_ok` | 打开包 → Ctrl+Shift+T | `快捷键命中 ctrl+shift+t` + `校验通过 entries=<清单文件数>` |
| `verify_archive_corrupt` | 打开坏 CRC 包 → Ctrl+Shift+T | `校验失败 code=VF-01` 且同一行含 `probe.txt` |
| `create_cancel` | 启动创建 → Ctrl+Shift+X | `开始创建压缩包` → `任务已取消`；目标目录无成品、无 `.lumen-create-*` |
| `settings_persist` | GUI 创建 7Z → 等 1.5s → 读文件 → 重启 → Ctrl+N 直接创建 | `settings.json` 字段/权限/无密码；重启日志 `设置已加载`；新包落在上次目录且扩展名 `.7z` |
