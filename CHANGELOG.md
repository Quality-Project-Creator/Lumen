# 更新日志

本文件记录 Lumen 的版本变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [0.2.1] - 2026-12-20

主题「打包与图标」：三平台应用图标真正进入产物，Windows 有 NSIS 安装程序、Linux 有 AppImage、
macOS 有 dmg；功能与 0.2.0 一致。CI 分层（快速门禁 / 编译 / 性能 / 覆盖率）已合入 main。

### 新增

- **应用图标内嵌**：Windows 用 `embed-resource` 把 `docs/brand/lumen-app-icon.ico` 编进
  `lumen.exe`（资源 ID 1）；macOS `.app` 带 `Contents/Resources/AppIcon.icns` 与
  `CFBundleIconFile`/`CFBundleIconName`；Linux 提供 `lumen.desktop` 与 hicolor
  16/32/48/64/128/256/512/1024 PNG，并打进 AppImage。
- **Windows 安装程序（NSIS）**：安装目录选择、开始菜单与桌面快捷方式、卸载器与卸载注册表项、
  可选文件关联（只写 `OpenWithProgids`，不抢默认程序），产物 `lumen-windows-x64-setup-vX.exe`。
- **Linux AppImage**：`AppRun` + `.desktop` + 全套 hicolor 图标，保留原有 `tar.gz` 便携版。
- **macOS dmg**：内含 `Lumen.app` 与 `/Applications` 快捷方式，`hdiutil verify` 校验；
  仍然只做 ad-hoc 签名，不做公证。
- **UPX**：固定 5.3.1，仅压缩 Windows `lumen.exe` 与 Linux `lumen`，`upx -t` 校验，
  压缩率 ≥70% 只告警；NSIS 安装包不二次压缩。
- **文档**：新增 [docs/packaging.md](docs/packaging.md)（三平台打包方式、UPX 取舍、本地构建、命名规则）。

### 变更

- `release.yml` 产物从 3 个增加到 6 个（每平台「安装包 + 便携版」），
  `SHA256SUMS.txt` 同步为 6 行；发布正文区分安装包与便携版。
- 版本号 0.2.1；新增 `embed-resource` 构建依赖（MIT，仅 Windows target）。
- 品牌 PNG 补齐 16/48 两个尺寸，供 Linux hicolor 图标使用。

### 说明

- macOS **不使用 UPX**：会破坏代码签名/公证，且 UPX 不支持 arm64 Mach-O。
- Windows 安装包与 macOS 应用仍未做代码签名/公证，SmartScreen 与 Gatekeeper 可能提示。
- Linux `lumen.desktop` 使用 freedesktop 注册类别 `Categories=Utility;Archiving;`
  （规格文本里的 `Archiver` 不是注册类别）。

## [0.2.0] - 2026-12-20

主题「可信创建」：7Z 创建、AES-256 加密创建、创建后自检与手动校验、设置持久化。
单测/集成 319 项通过（新增 73 项；另有 1 项 512 MiB 性能冒烟默认 `#[ignore]`，由 CI `perf-smoke` 执行），Linux GUI E2E 27/27。

### 新增

- **7Z 创建**：LZMA2、三档强度（预设 1/6/9，字典 8/16/32 MiB）、时间戳（NTTime）、
  空目录与 0 B 文件、中文/空格/emoji 名称；固实块按未压缩字节分组（64 MiB/块），保证有界内存。
- **加密创建**：ZIP AES-256（随机盐，AE-1/AE-2）与 7Z AES-256（头部加密可选）；
  密码二次确认、最短 8 字符；密码不进入日志、诊断、设置与剪贴板；`SecretPassword` 析构清零。
- **创建后自检**：临时文件写完后只读重开、逐条目校验，通过才原子提交；失败返回 `CP-05`，
  目标位置不出现半成品，取消同样零残留。
- **手动校验**：对当前打开的压缩包逐条目校验，任务中心显示进度、可取消；失败条目列出路径与原因，
  返回 `VF-01`；密码错误仍是 `OPEN-04`。入口：标题栏「校验」按钮与 `Ctrl/Cmd+Shift+T`。
- **设置持久化**：创建/解压/视图默认值与上次创建、解压目录；原子写、0600、
  损坏回退（`settings.bad.json`）、高版本 schema 只读。
- **错误码**：`CP-04`（密码无效）、`CP-05`（自检失败）、`CP-06`（内容过于复杂）、`VF-01`（校验损坏）。

### 变更

- 创建入口统一为 `create_archive(&CreateOptions, ...)`，删除 `create_zip` / `CreateZipOptions`；
  `CreateOutcome` 增加 `format`、`encrypted`、`verified`。
- 创建面板：格式改为真实可选（ZIP/7Z），扩展名随格式变化；新增加密区块与「创建后自检」开关；
  高级选项的压缩方法文案跟随格式（Deflate / LZMA2）。
- 设置默认 `clean_macos_metadata = false`，与面板默认一致（报告 §5.4）。
- 版本号 0.2.0；`sevenz-rust2` 显式启用 `compress`/`aes256`/`util` 特性。

### 修复

- ZIP 读取区分「密码错误」（`OPEN-04`）与「条目损坏」（`EX-04`），不再把所有读取失败都当作损坏。
- 替换已有压缩包改为最终原子替换（Windows 走备份-改名-回滚），避免「先删旧包后失败」丢文件。

### 安全修复（发布前安全审计）

- **7Z 加密 KDF**：`AesEncoderOptions` 默认 `num_cycles_power = 8`（仅 256 轮 SHA-256），
  改为 `19`（与 7-Zip 默认一致，库上限 24）；ADR-0008 与已知限制已披露。
- **临时文件符号链接竞态**：创建时不再按路径二次 `open` 临时文件，改为复用 `tempfile` 已创建的句柄。
- **7Z 写入 fd 有界**：来源文件惰性打开、EOF 立即关闭，1500 个小文件同处一个固实块也只有一个 fd；
  新增 1500 条目 7Z 创建/校验回归用例。
- **创建密码驻留**：`CreatePassword`/`CreatePasswordConfirm` 纳入失焦封存白名单，面板关闭时
  清空输入并清零表单副本。
- **7Z 校验 O(N²)**：改为单次打开、按固实块顺序单遍解码（O(N)），坏块跳过后继续后续块；
  自检默认开启时多条目 7Z 不再退化成卡死。
- **目标 == 来源**：压缩包保存成自己的唯一来源（`Replace`）会产出空包并毁掉原文件，现直接拒绝（`CP-01`）。
- **校验选项密码**：`VerifyOptions` 改用 `SecretPassword`，不实现 `Clone`、析构清零、`Debug` 打码。
- **临时残留清理限域**：只清理自身命名模式（前缀 + 6–16 位随机段 + 预期形态）且位于目标目录内的残留，
  普通文件要求硬链接数为 1，避免误删用户同名文件。
- **空间预检探针**：改用唯一文件名 + `create_new`，按 1 MiB 块真实写入并 `sync_all`，
  不再删除同名 probe，也不再对稀疏文件「假预留」。

## [0.1.0-beta.3] - 2026-12-20

输入层重构 + v0.1.0-beta.3 安全门禁审计的 4 个 P2 修复；本版**不新增功能**。
单测 246 通过，Linux GUI E2E 20/20（新增 `input_component`）。

### 变更：文本输入层重构

- 输入框改用仓库内**唯一**的输入实体 `crates/lumen-ui/src/input.rs::TextInput`：实现 GPUI 官方
  `EntityInputHandler` 协议，文字/选区底色/IME 组字下划线交给 `StyledText` 绘制，光标位置由
  `shape_line` 的真实字形推进量计算。删掉了原先散落在 `root.rs` 的自绘光标、命中测试与
  水平滚动估算，不再有双实现。
- 打开路径、创建名称/位置/内容、密码、解压密码、预览密码共 8 个字段统一走该组件，保持密码圆点与
  禁止复制、IME 组字、选区与 Ctrl/Cmd+A/C/V/X、Home/End/左右、水平滚动、焦点切换、Enter 提交、
  Esc 取消、禁用态与设计令牌配色。
- E2E 新增 `input_component` 用例：输入回读、选区、粘贴、多字节与密码不可复制。
- 品牌资产并入 `docs/brand/`（SVG / PNG 双底 / ICO / ICNS / `brand.md` / `preview.html`），
  README 顶部使用横版 lockup，并嵌入 GitHub Actions macOS runner 的 E2E 实拍截图。
  **本版不接应用图标**，二进制图标仍由构建流程决定。

### 修复：安全门禁审计（4 个 P2）

- **LS-B3-01 密码确认曾在 UI 线程同步打开压缩包**：改为与其他入口一致的
  `cx.spawn` + `background_executor` 链路，解析结果由 `AppState::apply_password_result` 收尾；
  同时补「开始用密码打开压缩包」日志（E2E 以此为判据）。
- **LS-B3-02 密码明文驻留在输入组件与事件副本**：`TextInputEvent::Changed` 不再携带文本
  （订阅方直接读实体）；`TextInput` 增加 `seal_secret` / `unseal_secret`，在**失焦、面板关闭、
  提交、整体替换、析构**五个时机抹掉组件内的明文（封存后只按表单长度画圆点，重新聚焦再回灌）。
  表单侧副本（提交必需）继续由 `PasswordForm::Drop` / `mem::take` 清零。
- **LS-B3-03 输入框无长度上限**：统一 4096 字符上限（`MAX_INPUT_CHARS`），
  `insert` / `replace_utf16` / `set_text` 一律按字符截断，粘贴超长内容不再引发逐键 O(n) 卡顿。
- **LS-B3-04 Windows 后台拖拽线程持有裸 `HWND`**：`run_drag` 每轮先 `IsWindow` 校验，
  `active_window()` 改为真正取 `GetForegroundWindow` 并校验 `IsWindow` + 本进程 PID，
  失败才退回枚举；`DRAGGING` 标志改由 RAII 守卫复位（线程 panic 也不会永久卡死拖拽）。

### 变更（发布流程）

- 版本号 `0.1.0-beta.2` → `0.1.0-beta.3`（`Cargo.toml` + `Cargo.lock` 同步，`--locked` 可用）。
- 门禁命令统一带 `--locked`（含 `cargo deny`），README 的校验命令同步更新。

### 已知限制

见 [docs/release-notes-v0.1.0-beta.3.md](docs/release-notes-v0.1.0-beta.3.md#已知限制)。

## [0.1.0-beta.2] - 2026-12-20

Windows 真机报告（Win11）逐条修复 + 三平台 GUI E2E 进 CI 后发现并修掉的真实缺陷。
本版**不新增功能**，只修正确性、可用性与稳定性；三平台 E2E 19/19 全绿。

### 修复：Windows 真机报告（§2 ~ §5）

- §2.1 自绘标题栏三键（最小化 / 最大化 / 关闭）可用；标题栏拖动、八向缩放可用；
  双击标题栏在「最大化 / 还原」之间切换。
- §2.2 启动窗口按主显示器工作区居中并夹取，125% 缩放下底栏不再被任务栏盖住。
- §2.3 压缩包内新增「首页」按钮，可关闭当前包与全部嵌套层。
- §3.4 头部加密 7Z 用正确密码可打开；密码框提供回显开关。
- §3.1 长文本 Toast 不再溢出挤掉 ✕ / 操作按钮。
- §3.2 底部工具栏不再压住列表末行。
- §3.3 错误态不再残留上一个包的信息；错误码不重复；按真实格式给出原因，
  不再一律写「不是有效的 ZIP」。
- §3.6 任务面板不再自动弹出、历史不再无限增长、失败带原因；
  首页空态不再残留工具栏；加密预览文案去重并补密码入口；
  「询问」模式改为逐项询问，切换策略后红字提示立即消失。
- §4.1 新建 ZIP 的时间戳不再是 1980-01-01。
- §4.2 单文件 GZ 不再显示 0 B。
- §4.3 zip-slip 计数与提示一致，失败带原因。
- §4.6 打开对话框会列出文件夹。
- §5.1 Windows 发布版改为 GUI 子系统，不再弹控制台黑框；日志写入
  `%LOCALAPPDATA%\Lumen\logs\lumen.log`（macOS 为 `~/Library/Logs/Lumen/`）。
- §5.2 界面图标改用矢量图标，不再用 Emoji 当图标。
- §5.3 用途卡片铺满整行。
- §5.4 macOS 专属的「清理辅助文件」不再在 Windows/Linux 默认勾选、不再占用高级选项。
- §5.5 高级选项内容补齐并按规格排布。
- §5.6 输入框支持 Ctrl+A / Ctrl+V、光标定位与水平滚动、密码回显、IME 组字。
- §5.7 动效改为 150–300 ms 非线性缓动。
- §5.8 双击条目语义：文件夹进入、压缩包在应用内打开、普通文件解压到临时目录后打开。
- §5.9 内嵌压缩包在本应用内打开（含嵌套层级的窗口标题）。

### 修复：三平台 GUI E2E 发现的问题

- **macOS 界面无文字渲染**：`gpui-platform` 未启用 `font-kit` 特性，字形加载为空。
- **Windows 拖动/缩放无效**：`gpui_platform_windows` 未实现
  `start_window_move` / `start_window_resize`，自绘标题栏「画得出来但拖不动」。
- **Windows 双击标题栏后整轮卡死**：拖动曾借 `WM_NCLBUTTONDOWN` 交给系统，
  该消息会进入同步泵消息的模态循环并把消息重入地分发回 GPUI（其状态是 `RefCell`，
  不可重入），拖拽/连点标题栏后主线程回不到正常消息循环。
  现改为非阻塞实现：记录初始矩形 + 后台线程轮询按键状态 + `SetWindowPos`。
- **Windows 键盘注入完全无效**：E2E 驱动的 `INPUT` 结构只声明了 `KEYBDINPUT`
  （32 B），`SendInput` 静默失败；改为 40 B 联合体并校验返回值（属测试基建修复）。
- **E2E 截图从未进入 artifact**：单帧截图命令把输出选项 `-frames:v` 放到 `-i` 之前，
  ffmpeg 每次失败且兜底分支不可达。
- 窗口标题反映压缩包层级（`Lumen — outer.zip › inner.zip`），作为 E2E 状态探针。

### 变更

- 版本号 `0.1.0-beta` → `0.1.0-beta.2`。
- CI 新增三平台 GUI E2E 工作流（`.github/workflows/e2e.yml`），真实键鼠驱动、
  逐条目校验产物、录像 + 截图 + JSON/Markdown 报告 + artifact。

### 已知限制

见 [docs/release-notes-v0.1.0-beta.2.md](docs/release-notes-v0.1.0-beta.2.md#已知限制)。

## [0.1.0-beta] - 2026-12-18

首个对外测试版：打通「打开 → 浏览 → 解压 → 创建 ZIP」闭环，三平台（Windows / macOS / Linux）
构建产物一致，安全审计与 QA 验收已通过。

### 新增

- 打开并浏览 ZIP / ZIPX / JAR / APK、7Z、TAR / TAR.GZ / TAR.BZ2 / TAR.XZ、GZ / BZ2 / XZ。
- 图标视图与列表视图、面包屑导航、历史前进/后退、检查器详情、多选与全选。
- 解压全部 / 解压所选：四种同名策略（询问 / 替换 / 保留两者 / 跳过）、完成后打开文件夹、任务中心与取消。
- 创建 ZIP：三档压缩强度、用途预设（通用分享 / Windows 用户 / 尽可能小）、清理 macOS 辅助文件、
  自动去重重复来源与互相包含的来源。
- 文本预览（≤ 2 MB）与图片预览（PNG / JPEG / GIF / WebP / BMP / ICO / TIFF / SVG，空格触发）。
- 加密 ZIP 读取（ZipCrypto / AES-256），密码面板与错误重试。
- 深色令牌未开放，界面按规格 5 的浅色设计令牌实现。

### 安全

- 条目路径一律过 `sanitize_entry_path`：拒绝 `..`、绝对路径、盘符、UNC、反斜杠变体；符号链接与硬链接不落盘（EX-03）。
- 目标根校验：压缩包名形如 `...zip` 时不再把 `..` 当作子文件夹名（LS-01）。
- 打开阶段上限：条目数 100,000、路径 64 层、`.tar.xz` 块解码内存 256 MiB（OPEN-06）。
- `.tar.xz` / `.xz` 改为流式解码，输出上限 `clamp(压缩包 × 50, 16 MiB, 8 GiB)`；
  临时文件写入系统临时目录，91 KB → 600 MB 的样本峰值 RSS 仅 5 MB（LS-03）。
- 解压总量 / 单条 / 膨胀比上限（EX-08），超限零写入；单条写入可取消（LS-04）。
- `Replace` 改为原子替换并带失败回滚，`KeepBoth` 用 `create_new` 语义降低 TOCTOU（LS-07）。
- 错误诊断与启动日志脱敏，不输出完整用户目录（LS-08）；密码不进入 `Debug`、用后清零（LS-09）。
- 崩溃残留（`.lumen-stage-*` / `.lumen-create-*` / `lumen-tarxz-*`）超过 24 小时自动清理（LS-10）。

### 修复

- 创建面板：鼠标点击可切换输入框焦点；面板内 Enter 直接提交；关闭面板后全局快捷键恢复；
  任务面板与提示条不再遮挡面板按钮。
- 创建表单：保存位置与「清理 macOS 辅助文件」开关不再被丢弃。
- 新建压缩包权限随 umask（常见 0644），不再固定 0600。
- 检查器「大小」显示压缩包文件体积，「解压后」单独一行显示内容总量（QA-019）。
- 解压：目标已有同名目录时按合并写入，不再误删目录内无关文件。
- 图片预览不再刷 `Corrupt deflate stream` 日志（默认关闭 GPUI 资源管线日志目标）。

### 已知问题

- **[P2] QA-019 口径**：压缩包体积与「解压后」总量分开显示，beta 阶段不承诺与系统文件管理器
  的四舍五入完全一致。
- **[P3] QA-021 权限**：新建包按 0666 与 umask 收敛；umask 比 0022 更严时以系统设置为准。
- **[P3] QA-022 图片解码噪音**：极少数 PNG 仍会让 GPUI 图片管线内部报一次解码告警（日志目标已关闭），
  预览显示不受影响；HEIC / AVIF 暂不支持预览。
- **[P3] QA-023 面板重排**：解压面板切换同名策略时说明行已固定占位，仍有 1px 级重排；
  图标视图未做虚拟滚动，单目录上万项时建议切到列表视图（计划 v0.1.1）。

[0.1.0-beta]: https://github.com/Quality-Project-Creator/Lumen/releases/tag/v0.1.0-beta
