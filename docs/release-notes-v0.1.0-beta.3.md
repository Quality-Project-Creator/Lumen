# Lumen v0.1.0-beta.3 发布说明

| 项目 | 内容 |
| --- | --- |
| 版本 | `0.1.0-beta.3`（未打 tag） |
| 日期 | 2026-12-20 |
| 平台 | Windows x64、macOS（通用）、Linux x64 |
| 范围 | 输入层重构 + 安全门禁审计 4 个 P2 修复，**不新增功能** |
| 校验 | 单测 246 通过；fmt / clippy（`-D warnings`）/ test / build / `cargo deny` / Windows 交叉编译全绿（全部带 `--locked`）；Linux GUI E2E **20/20** |
| 安全结论 | `v0.1.0-beta.3` 安全门禁审计：**不阻塞发布**（0 个 P0、0 个 P1），本轮 4 个 P2 全部修掉 |

## 这一版做了什么

两件事：把文本输入层换成官方协议的单一实现，然后把安全门禁审计给出的 4 个 P2 全部修掉。
功能集合与 `0.1.0-beta.2` 完全一致：打开并浏览 ZIP / 7Z / TAR 家族 / GZ·BZ2·XZ 单文件流，
图标与列表视图、检查器、解压（四种同名策略）、创建 ZIP、文本与图片预览、
加密 ZIP 读取、任务中心与取消。

## 安全门禁审计：4 个 P2 的修法

审计报告：`lumen-v0.1.0-beta.3-security-audit.md`（结论行：不阻塞 beta.3）。

| ID | 问题 | 修法 | 验证 |
| --- | --- | --- | --- |
| LS-B3-01 | 密码确认走 `Archive::open_with` 在 UI 线程同步打开，整窗冻结且无日志 | `confirm_password` 改为 `cx.spawn` + `background_executor`，与 `open_path_in_background` 同一条链路；结果由 `AppState::apply_password_result` 收尾（成功替换压缩包并关面板，失败计数 + 提示、面板保持打开）。补「开始用密码打开压缩包」「密码正确，压缩包已打开」日志 | 单测 `password_sheet_reports_background_result`；E2E `header_encrypted_7z` 以新增日志行为判据 |
| LS-B3-02 | 密码明文驻留在 `TextInput.model.text` 与 `Changed` 事件副本 | ① `TextInputEvent::Changed` 不再携带文本，订阅方直接读实体；② `TextInput` 增加 `seal_secret` / `unseal_secret`：**失焦、面板关闭、提交、整体替换、析构**五个时机抹掉组件内明文，封存后只按表单长度画圆点，重新聚焦时再回灌；③ `TextModel::wipe()` 复用 `lumen_core::wipe_secret` 覆盖缓冲区 | 单测 `wipe_clears_text_and_selection`；E2E `input_component` 断言密码不出现在剪贴板与日志 |
| LS-B3-03 | 输入框无长度上限，粘贴超长文本后逐键 O(n)、每帧整串 shaping | 统一 4096 字符上限 `MAX_INPUT_CHARS`；`insert` / `replace_utf16` / `set_text` 一律按**字符**截断（不切坏 UTF-8），插入前先按剩余空间截断入参，不把超长内容搬进缓冲区 | 单测 `insert_truncates_at_char_limit`、`utf16_replace_and_set_text_truncate` |
| LS-B3-04 | Windows 后台拖拽线程持有裸 `HWND` 不校验；`active_window()` 与注释不符 | `run_drag` 每轮先 `IsWindow` 校验，句柄失效立即退出；`active_window()` 先取 `GetForegroundWindow` 并用 `IsWindow` + 本进程 PID 校验，失败才退回枚举可见顶层窗口；`DRAGGING` 改由 RAII 守卫复位（线程 panic 也不会让拖拽永久失效） | `cargo check --workspace --target x86_64-pc-windows-msvc --locked`；Windows 真机 E2E 在 CI 上复跑窗口用例 |

> 说明：LS-B3-02 的「表单副本」必须保留到提交为止（提交就是读它），
> 它继续由 `PasswordForm::Drop` / `mem::take` 清零；本次修的是**组件内**与**事件里**的额外副本。
> 因为「失焦即抹掉组件副本、聚焦再回灌」，用户已输入但未提交的密码不会丢，界面圆点也不会闪。

## 输入层重构（本版一并发布）

- 输入框只剩一个实现：`crates/lumen-ui/src/input.rs::TextInput`，实现 GPUI 官方
  `EntityInputHandler`；文字、选区底色、IME 组字下划线交给 `StyledText::with_highlights`，
  光标位置与水平滚动由 `WindowTextSystem::shape_line` 的真实字形推进量计算。
- 删除了原先在 `root.rs` 里自绘的光标闪烁、命中测试与滚动估算，没有保留双实现。
- 8 个字段（打开路径、创建名称/位置/内容、密码、解压密码、预览密码）统一走该组件，
  保持密码圆点与不可复制、IME 组合、选区与 Ctrl/Cmd+A/C/V/X、Home/End/左右、
  水平滚动、焦点切换、Enter 提交、Esc 取消、禁用态与设计令牌配色。

## 测试与 E2E

| 项目 | 结果 |
| --- | --- |
| 单测 / 集成测试 | **246 passed / 0 failed**（beta.2 为 233 → 输入层重构 242 → 本版 246） |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过 |
| `cargo test --workspace --all-targets --locked` | 通过 |
| `cargo build --workspace --release --locked` | 通过 |
| `cargo deny --all-features --locked check` | advisories / bans / licenses / sources 四项 ok |
| `cargo check --workspace --target x86_64-pc-windows-msvc --locked` | 通过 |

Linux GUI E2E（Xvfb + openbox + XTest 真实键鼠，`ffmpeg -f x11grab` 录像）：

| 平台 | 输入注入 | 录像 | 用例 | 结果 |
| --- | --- | --- | --- | --- |
| Linux（本地 Xvfb） | X11 `XTestFake*` | `ffmpeg -f x11grab` | 20 | **20/20 PASS** |
| Windows（`windows-latest`） | Win32 `SendInput` | `ffmpeg -f gdigrab` | 20 | 合并后由 CI 跑（beta.2 基线 19/19） |
| macOS（`macos-latest`） | Quartz `CGEventPost` | 抓帧 + ffmpeg 合成 | 20 | 合并后由 CI 跑（beta.2 基线 19/19） |

- 本轮录像 `ffprobe` 可播：h264 / 1600×1000 / 3813 帧 / 254.2 s / 12.7 MB；截图 42 张。
- 用例集在 beta.2 的 19 个之外新增 `input_component`（输入回读、选区、Ctrl+A/C/V/X、
  Home/End、多字节粘贴、密码不可复制）。
- 密码链路判据：`header_encrypted_7z` 现在要求应用日志新增「开始用密码打开压缩包」，
  确保回车确认走的是后台打开链路而不是旧同步路径。

## 已知限制

1. **输入长度上限 4096 字符**（新增）：粘贴更长的内容会被截断到 4096 字符，
   不提示、不报错（与系统单行输入框的截断语义一致）。路径/名称的真实上限仍由
   `naming::validate_archive_name` 与文件系统决定。
2. **密码「表单副本」存活到提交**：组件内、事件内的副本已清零，但表单要为提交保留一份，
   提交后由 `take` + `Drop` 清零。这是提交语义决定的最小残留。
3. **Windows 窗口拖动没有 Aero Snap**：拖动/缩放由应用自己 `SetWindowPos` 实现
   （为避免重入系统模态循环），贴边吸附、拖到屏幕顶自动最大化不存在；
   双击最大化、标题栏三键、八向缩放正常。
4. **无障碍树未接入**：界面元素未暴露给 UIA / AX / AT-SPI，读屏软件只能读到窗口标题。
5. **高级选项与分卷未做**：7Z 创建、加密创建、分卷压缩仍在排期。
6. **图标视图未虚拟化**：单目录上万项时建议切列表视图（列表虚拟滚动）。
7. **Linux 无原生三键**：`gpui_platform_linux` 未实现最小化 / 最大化，界面只画关闭键。
8. **macOS 首次打开需授权**：应用未签名，需在「系统设置 → 隐私与安全性」允许。
9. **体积单位口径**（QA-019）与**图片预览告警**（QA-022）沿用 beta.2 说明。

## 品牌与文档

- 品牌资产并入 [`docs/brand/`](brand/)：`brand.md`、`preview.html`、`svg/`、
  `png/{dark,transparent}/`、`lumen-app-icon.ico`、`lumen-app-icon.icns`。
- README 顶部使用横版 lockup（`docs/brand/svg/lumen-lockup-horizontal.svg`），
  功能段落嵌入 GitHub Actions macOS runner 的 E2E 实拍截图
  （`docs/images/ci-e2e-macos.png`）。
- **本版不接应用图标**：`cargo` 构建产物与安装包仍使用构建流程默认图标，
  接入应用图标（`build.rs` / Info.plist / `.rc`）留待后续版本。

## 安装

- Windows：解压后运行 `lumen.exe`，日志在 `%LOCALAPPDATA%\Lumen\logs\lumen.log`。
- macOS：解压得到 `Lumen.app`，首次打开需允许未签名应用；日志在 `~/Library/Logs/Lumen/lumen.log`。
- Linux：解压后 `./lumen [压缩包]`，需要 Vulkan 与 X11/Wayland 图形栈；
  日志在 `~/.local/state/lumen/logs/lumen.log`。

## 后续计划

- 设置页与深色模式、多语言（i18n）。
- 7Z 创建、加密创建、分卷压缩。
- 系统右键菜单与文件关联、应用图标接线。
- 无障碍树接入（UIA / AX / AT-SPI）。
- 图标视图虚拟滚动。
