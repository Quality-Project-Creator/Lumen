# v0.1.0-beta Win11 真机报告修复记录

对应 `lumen-test/REPORT.md`（2026-12-19 修订版）。逐条列出处理结果、验证方式与未修原因；
E2E 设计见 [`docs/e2e.md`](e2e.md)。

## P0（阻断）

### §2.1 窗口没有最小化/最大化/关闭、不能拖动/缩放、双击顶栏不最大化

- **修复**：自绘标题栏三键（最小化 `minimize_window` / 最大化 `zoom_window` / 关闭
  `remove_window`）；标题栏铺一层拖动命中区（`start_window_move`），双击同一区域
  `zoom_window`；窗口四周 8 个缩放命中区（`start_window_resize`，4 边 + 4 角，5px/12px）。
  macOS 保留系统红黄绿按钮，不重复绘制；并开启 `app_owns_titlebar_drag`。
- **验证**：`tests/e2e/run_e2e.py::window_controls` 用真实鼠标拖动标题栏、双击最大化、
  拖右边缘改宽度；Linux 无窗口管理器时 zoom 断言会显式跳过并记录。
- **平台差异**：`gpui_platform_linux` 只实现了 `start_window_move` / `start_window_resize`，
  没有实现 `minimize_window` / `zoom_window`（调用是空操作）。因此 Linux 只画关闭键，
  最小化/最大化交给桌面环境提供的原生标题栏；Windows/macOS 三键齐全。
  E2E 在 Linux 上对「最大化」只做能力探测并显式跳过，不伪装成通过。
- **Windows 补修（第二轮真机 E2E 发现）**：`gpui_platform_windows` 同样没有实现
  `start_window_move` / `start_window_resize`，所以自绘标题栏在 Windows 上是「画得出来
  但拖不动」。现在由 `lumen-platform` 的 `window::begin_drag/begin_resize` 自己实现，
  `lumen-ui` 在平台层能处理时不再调用 GPUI 的空实现。
- **Windows 双击补修（第六轮真机 E2E 发现）**：双击改调 `window::toggle_maximize()`，
  用 `IsZoomed` + `ShowWindowAsync(SW_MAXIMIZE/SW_RESTORE)` 做真实的最大化/还原
  （GPUI 的 `zoom_window()` 只会最大化，已最大化时是空操作）；`on_mouse_down` 对
  `click_count >= 2` 不再启动拖动。驱动侧另有 `window_responding()`
  （`SendMessageTimeoutW(WM_NULL)`）在卡死时明确报「Lumen 无响应」。
- **Windows 拖动实现更换（第七轮真机 E2E 发现）**：原先用
  `ReleaseCapture + SendMessage(WM_NCLBUTTONDOWN, HTCAPTION/HT*)` 把拖动交给系统，
  该消息会进入**同步泵消息**的模态循环，把消息重入地分发回 GPUI（其 `App` 状态是
  `RefCell`，不可重入）——拖拽/连点标题栏之后应用整体卡死，窗口还能应答
  `SendMessage` 但按键再也不被处理。现在改为非阻塞实现：`begin()` 记录初始矩形，
  后台线程轮询 `GetAsyncKeyState(VK_LBUTTON)` + `SetWindowPos`（最小 820×520、
  30s 上限、`SWP_NOZORDER/NOACTIVATE`），主线程始终正常跑消息循环。
  代价是不再具备系统贴边吸附（Aero Snap），换取的是「绝不卡死」。
- 相关代码：`crates/lumen-ui/src/root.rs`（`title_bar` / `window_controls` / `resize_edges`）、
  `crates/lumen-app/src/main.rs`。

### §2.2 默认窗口超出工作区、底栏被任务栏盖住

- **修复**：启动窗口按主显示器 `visible_bounds()`（不含任务栏）居中并夹取到工作区内，
  同时设置最小尺寸 820×520。不再使用固定的 (120,120)+1180×760。
- **验证**：E2E `window_controls` 首段断言窗口矩形完全落在屏幕内；
  `initial_bounds` 单元逻辑由平台 API 保证。
- 说明：任务栏遮挡是「窗口高于工作区」的直接后果，窗口夹取后底栏不再被盖。

### §2.3 压缩包内没有退出/返回首页入口

- **修复**：
  - 标题栏左侧新增「首页」按钮（关闭当前压缩包与所有嵌套层）；
  - `Esc`：先关面板/预览 → 清选择 → 返回上一层目录 → 回首页；
  - `Ctrl+W`（macOS `⌘W`）关闭压缩包；新增 `CloseArchive` / `GoHomeAction`。
- **验证**：E2E `exit_to_home`：进入压缩包后 `Esc`/`Ctrl+W` 回首页，再重新打开成功；
  `nested_dirs` 验证 `Alt+↑`（macOS `⌘↑`）返回上一层。

### §3.4 头部加密 7Z 正确密码被拒 + 密码框无回显

- **根因**：密码面板的输入框复用了 `Field::ExtractPassword`，而 `field_mut` 只写到
  「解压」面板；密码面板的 `PasswordForm.input` 从未被写入，提交的永远是空密码，
  所以正确密码也被判为「需要密码」。
- **修复**：新增 `Field::PasswordPrompt` / `Field::PreviewPassword` 并正确映射到
  `PasswordForm.input` / 预览密码；密码类字段统一以圆点回显（数量与真实字符一致），
  光标、退格、Ctrl+A、粘贴都走同一套编辑状态；面板打开自动聚焦，回车提交。
- **验证**：
  - 新增 `crates/lumen-archive/tests/qa_sevenz_password.rs`：用 `sevenz-rust2` 现场生成
    **头部加密**（`-mhe=on` 等价）7Z，断言无密码/错误密码返回 `OPEN-04`，正确密码能列出并读出内容；
  - 新增 `state::tests::password_prompt_writes_into_password_sheet` 锁定字段映射；
  - E2E `header_encrypted_7z` 用真实键盘输入 `secret123` 打开并解压。
- **补充（GUI E2E 跑出来的两个连带问题，已修）**：
  1. 面板切换时焦点可能停在上一张面板的输入框上（打开失败 → 密码面板、
     打开面板 → 解压面板），这时打字落到看不见的框、回车也没人处理，界面像卡死。
     现在渲染时若「当前焦点不属于当前面板」就把焦点交给本面板主输入框；
     回车/Esc 的兜底判断也从「有没有输入框聚焦」改成「焦点是否在当前面板的输入框上」。
  2. 7Z 条目的 `encrypted` 标志之前恒为 `false`（`formats/sevenz.rs`），
     于是头部加密包打开后解压面板不显示密码框，解压必然失败。现在用
     `Archive::is_file_encrypted(index)` 判定，解压面板会显示密码框并进入 Tab 顺序。
- **说明**：解压时引擎会重新读盘，所以头部加密包在「解压」面板还要再输一次密码
  （打开密码只交给 `Archive` 持有并在销毁时清零，不额外缓存明文）。

### §5.1 控制台子系统、启动弹黑框、关黑框即杀进程

- **修复**：`main.rs` 增加
  `#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]`；
  发布版日志写入平台日志目录（Windows `%LOCALAPPDATA%\Lumen\logs\lumen.log`，
  macOS `~/Library/Logs/Lumen`，Linux `$XDG_STATE_HOME/lumen/logs`），5 MB 轮转；
  debug 构建仍输出 stderr 方便开发。
- **验证**：`cargo build --release` 的 PE Subsystem 由 Windows CI 构建产物保证
  （Linux 本地无法检查 PE 头）；E2E 在发布 exe 上运行，若仍有控制台窗口会额外出现
  `conhost` 且关闭行为异常，实际用例可发现；日志由 E2E 从日志目录复制进 artifact。

### §5.8 双击语义

- **修复**：双击条目：文件夹 → 进入；压缩包 → 应用内打开；普通文件 → 解压到系统临时目录
  （`lumen-open-*`）后调用系统默认程序打开（`shell::open_path`）；预览仍只保留空格键。
- **验证**：E2E `double_click_open_external` 断言临时目录里出现 `readme.txt`；
  `nested_archive` 双击 `inner.zip` 进入内层；`nested_dirs` 双击文件夹进入。

### §5.9 内嵌压缩包应在本应用内打开

- **修复**：双击内层压缩包时把条目物化到临时文件（上限 512 MB）→ `Archive::open` →
  压栈；面包屑显示 `outer.zip › inner.zip › 子目录`，点击任一层可回退；
  临时文件随层弹出销毁，异常退出由启动清理兜底。
- **验证**：E2E `nested_archive` 进入内层后全量解压并校验 `deep.txt`，再回外层重新打开。

## P1（体验 / 正确性）

### §3.1 长文本 Toast 溢出击掉 ✕/操作按钮

- **修复**：Toast 固定宽度、文本中间省略（保留首尾路径），按钮 `flex_shrink_0`；
  完整文本仍保留在任务面板。输入框超长改为跟随光标水平滚动（不再头部截断 + `…`）。
- **验证**：E2E 长目标路径解压用例截图 + `extract_streams`/`many1500` 的完成 Toast；
  布局由固定宽度与 `min_w(0)` 保证不会撑出窗口。

### §3.2 底部工具栏压住列表末行

- **修复**：图标网格与列表都预留 `FOOTER_RESERVE` 底部内边距（列表在滚动容器内留白），
  最后一行可以滚动到工具栏上方。
- **验证**：E2E `many1500` 滚到底部截图（`scrolled-bottom`）。

### §3.3 错误态残留旧包信息、错误码重复、一律写「不是有效的 ZIP」

- **修复**：打开失败先 `close_archive()` 再显示错误面板，标题/面包屑/检查器/计数不再残留；
  错误面板底部只显示一次错误码（诊断文本不再拼接错误码）；损坏包/不支持格式的文案
  由具体格式与 `ErrorCode` 生成，不再把所有格式都说成 ZIP。
- **验证**：E2E `corrupt_and_unsupported` 先开后坏包/`.rar` 再打开正常包，截图与恢复流程通过。

### §4.1 新建 ZIP 时间戳变成 1980

- **修复**：创建 ZIP 时把源文件 mtime（Unix 秒）转成 DOS 时间写入每个条目；
  目录条目同样带时间。新增 `lumen_core::units::utc_parts` 做时间换算。
- **验证**：新增 `qa_report_fixes::created_zip_keeps_source_timestamp` 断言读回时间与源 mtime
  相差 ≤2 秒；E2E `create_zip` 用 Python `zipfile` 断言年份 ≥ 2020。

### §4.2 单文件 GZ 大小显示 0 B

- **修复**：GZ 读取尾部 ISIZE 作为解压后大小；BZ2/XZ 头部不声明大小时界面显示「—」，
  不再误报 0 B（列表、检查器一致）。
- **验证**：新增 `qa_report_fixes::gzip_single_member_reports_uncompressed_size`；
  E2E `extract_streams` 校验解压后内容与大小。

### §4.3 zip-slip 计数矛盾、失败无原因

- **修复**：列表/状态栏与详情统一按「可见条目」计数，额外显示
  「另有 N 个不安全条目已忽略」；空文件夹页也给出同样说明；解压失败的任务记录
  「路径：具体原因」，不再只有「未能解压」。
- **验证**：E2E `zipslip` 断言只解出 `safe.txt`，越界文件未落盘；截图保留提示文案。

### §4.6 打开对话框不列文件夹

- **修复**：打开面板同时列出子文件夹与压缩包，新增「上一级」与当前路径；
  文件夹可点击进入。
- **验证**：E2E 的所有 `Ctrl+O` 流程都依赖该面板；`corrupt_and_unsupported` 截图可见列表。

### §3.6 任务面板自动弹出/历史无限/失败无原因

- **修复**：创建/解压后不再自动弹面板（顶栏「任务」手动打开）；历史最多保留 20 条，
  超出时淘汰最早的已结束任务；失败任务显示首个失败条目的路径与具体错误；
  Toast 仍只给一句短摘要。
- **验证**：`state` 单元测试覆盖任务登记与结果；E2E 截图确认面板不再遮挡检查器。

### §3.6 首页空态残留工具栏

- **修复**：底部浮动工具栏只在「已打开压缩包且无错误」时渲染。
- **验证**：E2E `exit_to_home` 的 `home` 截图。

### §3.6 加密预览文案重复、预览层无密码入口

- **修复**：预览错误只显示 `error.detail()`（不再 `标题：同样的标题`）；
  加密条目预览层直接提供密码输入框与「解密预览」按钮，用输入的密码重新打开压缩包读取条目。
- **验证**：新增预览密码字段与自动聚焦；E2E `encrypted_zip` / `header_encrypted_7z` 覆盖密码流程。

### §3.6 「询问」不是逐项询问、切换策略红字不消失

- **修复**：「询问」在解压前先扫描冲突，弹出逐项面板（每项可选 替换/保留两者/跳过，
  另有全部替换/全部保留/全部跳过）；确认后把逐项策略传给解压引擎。
  切换任意策略立即清除上一轮红字；说明文案改为「逐项列出冲突」。
- **验证**：新增 `qa_report_fixes::ask_policy_reports_conflicts_and_uses_per_item_choice`
  与 `find_conflicts`；E2E `conflict_policies` 覆盖四种策略（Ask 路径用逐项面板）。
- 限制：逐项面板一次列出所有冲突项（长列表可滚动），不是写一个问一个的阻塞式对话框；
  行为上等价于「逐项选择后再写」，避免后台线程与 UI 同步阻塞。

### §5.4 macOS 清理选项在 Windows/Linux 默认勾选、占着高级选项

- **修复**：所有用途预设默认关闭清理；选项改名为「清理系统隐藏文件
  （.DS_Store、__MACOSX、Thumbs.db）」，放在「高级选项」里，默认不勾选。
- **验证**：`preset` 单元测试、`qa_forms` 断言默认 false；E2E `create_zip` 不依赖该选项。

### §5.5 高级选项内容缺失/错位

- **修复**：高级选项现在只展示真实存在的设置：压缩方法 `Deflate`（当前唯一）、
  清理系统隐藏文件；不再用无关选项占位。
- **未做**：分卷大小、算法/字典/固实块、线程数、文件名编码、加密文件名等尚未实现，
  按报告「没有实现的项目宁可先不显示」的要求**不展示**，避免假选项。
  这些需要先扩展 `create_zip` 的写入能力（当前仅 ZIP + Deflate），属于后续版本范围。

### §5.3 用途卡片没有铺满整行

- **修复**：三张用途卡片改为 `flex_1` 三等分、等宽、统一 8px 间距，铺满对话框整行；
  沿用 20px 页边距与统一网格。

### §5.2 Emoji 当界面图标

- **修复**：新增自绘矢量图标组件 `components::Icon`（`canvas` + `PathBuilder` 描边），
  覆盖文件/文件夹/图片/压缩包/锁/勾/叉/警告/信息/搜索/首页/窗口三键/箭头；
  标题、空态、条目、检查器、Toast、任务、面板标题、勾选框全部换掉 emoji 与字符符号。
- **验证**：`components` 单元测试断言条目图标映射；E2E 截图人工检查视觉一致性。

### §5.6 输入框：Ctrl+A/V、光标、水平滚动、密码回显、IME

- **修复**：
  - 自维护光标（按字符计），支持 ←/→/Home/End/Delete/Backspace、Ctrl+Backspace 删词；
  - Ctrl/Cmd+A 全选、Ctrl/Cmd+C 复制、Ctrl/Cmd+V 粘贴（全选后输入整体替换）；
  - 超长文本按光标水平滚动，光标可见；密码字段圆点回显；
  - Tab / Shift+Tab 在面板字段间循环；面板打开自动聚焦；
  - 实现 GPUI `EntityInputHandler` 并通过 `ElementInputHandler` 注册输入目标，
    平台 IME 组字结果走 `replace_text_in_range` 写入当前字段，候选窗位置由
    `bounds_for_range` 提供。
- **后续（输入层重构）**：上面这套自绘实现已整体删除，替换为 `crates/lumen-ui/src/input.rs`
  里的唯一输入实体 `TextInput`（实现官方 `EntityInputHandler` + `ElementInputHandler`，
  选区底色与 IME 组字下划线交给 `StyledText` 的 `with_highlights`，光标与水平滚动由
  `shape_line` 的真实字形宽度计算，密码字段拒绝复制）。gpui 0.3.0 没有上层输入组件，
  社区 `gpui-component` 要求 `gpui >= 0.3.10`，与本仓库锁定的版本不兼容，因此这里按官方
  协议实现，不再在 `root.rs` 里手写光标/命中/滚动逻辑。
  已知差距：Linux 无头环境无法注入 IME 协议，组字路径由单测
  （`input.rs::tests`，含 UTF-16 与 emoji/CJK 映射）覆盖，应用日志记为「IME 组字」。
- **验证**：`input.rs::tests` 覆盖光标移动/选区替换/全选删除/Home-End/按词删除/
  UTF-16 映射/换行折平；`state` 侧保留 `set_field_text`、`next_field` 与面板字段顺序的
  单测；E2E 新增 `input_component` 用例（选区、Ctrl+A/C/V/X、Home/End、中文/emoji、
  密码不可复制），密码/创建/打开等原有流程继续用真实键盘输入。

### §5.7 增加 150–300ms 非线性缓动

- **修复**：新增 `lumen_ui::animation`：弹窗/预览/Toast/任务面板进入使用 180ms
  ease-out-back（末端轻微过冲），作用是元素自身的 `opacity`/位移，不触发整窗重绘；
  GPUI 会自动遵循系统「减少动效」。
- **未做**：列表选中、视图切换、目录切换的过渡尚未加动画（这些是高频交互，
  逐帧动画收益有限且容易造成视觉噪声），后续可按需用同一曲线补上。

## 未修项与原因

| 编号 | 状态 | 原因 |
| --- | --- | --- |
| §2.4 无障碍树几乎为空 | 未修 | 需要为每个自绘元素建立 GPUI accessibility 节点，属于独立的无障碍专项；本次未改动，避免影响已稳定的交互 |
| §5.5 分卷/算法/线程等高级参数 | 未实现 | 写入端目前只支持 ZIP + Deflate；按报告要求不展示假选项 |
| §5.7 选中/视图切换动画 | 部分 | 浮层动画已完成；高频列表动画暂未加 |
| §5.6 IME 组字下划线、整窗重绘 | 部分 | 已接 `EntityInputHandler`；marked range 未单独绘制，输入框未拆 Entity |

## 安全不变量

未改动路径穿越（`sanitize_entry_path`）、符号链接、密码清零、体积/膨胀比上限等逻辑；
新增的「逐项冲突策略」只影响命中同名文件时的落盘方式，仍按清洗后的相对路径写入；
新增 `SecretString` 在销毁时清零密码，`ConflictForm` 不再实现 `Clone`，避免多份明文副本。
