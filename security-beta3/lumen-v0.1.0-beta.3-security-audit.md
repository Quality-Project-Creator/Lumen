# Lumen v0.1.0-beta.3 安全门禁审计报告

| 项目 | 内容 |
| --- | --- |
| 审计对象 | Lumen `0.1.0-beta.2` 源码树（含未发布版本号的输入层重构），作为 v0.1.0-beta.3 的发布门禁 |
| 代码位置 | `/trae/shared/agv2_6d95371a85504319bd628bfd9b0d7b63a70a43aa/lumen/`（工作树，无 `.git`；只读审计，未改源码、未推送） |
| 变更范围 | 相对 `v0.1.0-beta.2`（commit `1bcdc9b`）：`crates/lumen-ui/src/{input.rs(新),lib.rs,root.rs,state.rs}`、`docs/{architecture,e2e,win11-report-fixes}.md`、`tests/e2e/run_e2e.py`；**归档/核心/平台层零改动**，`Cargo.toml` / `Cargo.lock` 未变（无新增依赖） |
| 源码指纹 | `crates/`+`docs/`+`.github/` 文件树 SHA-256 `9919c314…41bf`；`Cargo.lock` `2974bfe5…a46f` |
| 审计日期 | 2026-12-20 |
| 环境 | Debian 13 x86_64（5 vCPU / 9 GB）；Rust 1.100.1；cargo-deny 0.22.3；RustSec DB（随 cargo-deny 拉取）。沙箱缺 `cc`/`pkg-config`/Xvfb，本地构建用 rustup 自带 `rust-lld` + zig `cc` 作为 linker（仅构建手段，不改仓库） |
| 结论 | **不阻塞 v0.1.0-beta.3**。本轮 **0 个 P0、0 个 P1**；4 个 P2、5 个 P3，均为「本地 DoS / 内存驻留 / 健壮性 / 流程」类问题。上轮 P0/P1 修复全部回归通过（23/23 归档用例、2097 个畸形样本 0 panic）。发布前建议至少修掉 **LS-B3-01**（一行改动量），并补齐版本号与 required check 两项流程门禁 |

---

## 1. 结论与阻塞判定

| 判定项 | 结果 | 依据 |
| --- | --- | --- |
| 是否存在 P0（可直接击穿安全承诺） | **无** | 本轮无源码改动触及归档/路径/平台边界；上轮 5 个阻塞项回归全部 PASS（§4） |
| 是否存在 P1（可远程触发的高危/稳定复现） | **无** | 畸形归档 2097 样本 0 panic；输入组件 72,000 次随机编辑 0 panic；无 unsafe 新增 |
| 是否阻塞 beta.3 | **不阻塞** | 见 §3 各面验证；P2 项均需用户交互且影响有界 |
| 发布门禁必须完成（流程） | 1）`Cargo.toml` 版本仍为 `0.1.0-beta.2`，需 bump 并补 `CHANGELOG` 条目；2）`deny` 是否为 GitHub required check 需在仓库设置确认（代码不可读）；3）三平台 GUI E2E（新增 `input_component` 用例）需真机跑绿 |

> 严重级别口径沿用上轮：P0 = 击穿「解压不逃逸目标根 / 不执行不可信代码」承诺；P1 = 远程可触发、稳定复现、影响可用性/机密性；P2 = 需用户交互或有界影响；P3 = 加固/流程/文档。

---

## 2. 审计范围与方法

**范围**

1. `crates/lumen-ui/src/input.rs`（新，1025 行）及其在 `root.rs` / `state.rs` 的接线、删除的旧自绘输入代码。
2. `crates/lumen-platform/src/window.rs`（Windows 自绘标题栏拖拽/缩放/Win32 unsafe）、`shell.rs`、`env.rs`、`integration.rs`；`crates/lumen-app/src/main.rs` 的 `WH_GETMESSAGE` 钩子。
3. `crates/lumen-archive`（`archive.rs` / `extract.rs` / `paths.rs` / `formats/*`）、`crates/lumen-core`（`safety.rs` / `secret.rs` / `naming.rs`）——回归为主（代码未变）。
4. `.github/workflows/{ci,e2e,release}.yml`、`deny.toml`、`Cargo.lock`、`tests/e2e/run_e2e.py`。

**方法**：静态逐行审读 + 复用并扩写上轮审计 harness（`harness/`，path 依赖直连被测 crate，不改仓库）+ 新增输入组件 fuzz + 变异测试 + 跨目标编译检查 + 依赖门禁。

**环境限制（影响结论强度，必须如实记录）**

- 沙箱无 Xvfb/图形栈，**未复跑 GUI E2E**；`input.rs` 的渲染/IME/剪贴板路径只能「代码审读 + 模型层动态测试 + CI 既有记录」三方印证。
- 无可用的 Windows/macOS 运行环境；平台层结论基于代码审读 + `cargo check --target x86_64-pc-windows-msvc`（`lumen-platform` 通过）。整个 `lumen` 二进制的 Windows 检查被 gpui `build.rs` 的 `llvm-rc` 缺失阻断（环境问题）。
- 沙箱缺 `pkg-config`/fontconfig 开发文件，`lumen` 二进制无法本地构建；可构建并全量跑测的是 `lumen-core`/`lumen-archive`/`lumen-platform`/`lumen-ui` 四个 crate。

---

## 3. 各审计面验证结果

### 3.1 输入组件 `crates/lumen-ui/src/input.rs` —— 通过（含 4 项非阻塞发现）

| 检查项 | 结论 | 验证方式 |
| --- | --- | --- |
| UTF-16 ↔ 字符索引换算溢出/panic | **无** | `replace_utf16` 对 `start`/`end` 双向夹取（`utf16_to_char` 末尾收敛、`end.max(start)`），`byte_index` 越界收敛到 `text.len()`；72,000 次随机操作（含反向范围、越界范围、拆代理对范围）0 panic |
| 代理对（emoji）边界 | **正确** | `utf16_offsets_inside_surrogate_pairs_are_clamped`：落在代理对中间的偏移向外取整到字符边界，`text_for_range` 返回的文本与 `adjusted_range` 自洽（两者用同一换算，不会给出「范围/文本不一致」的协议回复） |
| 越界/反向 UTF-16 范围 | **安全（行为需知悉）** | 反向范围 `5..2` 被收敛成「在末尾插入」而不是报错；不 panic、不切坏 UTF-8 |
| 选区操作 | **正确** | 不变式 fuzz：`cursor ≤ char_len`、`selection.start ≤ end ≤ char_len`、`selected_text()` 与按字符切片一致、`char_to_utf16(len) == text.encode_utf16().count()` |
| marked range（IME 组字） | **有缺陷（P3，LS-B3-05）** | `replace_utf16`/`insert`/`move_to` 会清 marked，`delete_*` 系列不清；陈旧范围对外被夹到文本长度内，不越界、不 panic |
| 密码框拒绝复制/剪切 | **有效** | `copy()` 在 `secret \|\| disabled \|\| !has_selection` 时直接返回 false 且不写剪贴板；`Ctrl+X` 仅在 `copy()` 成功后才删除；`root.rs` 已无其它剪贴板调用点（全仓仅 `input.rs` 使用 `write_to_clipboard`） |
| 密码框粘贴 | **允许（符合预期）** | `Ctrl+V` 走 `read_from_clipboard` → `insert`，不做特殊拦截 |
| 禁用态 | **短路完整但未被使用（P3 备注）** | `on_key_down`/`on_mouse_*`/`copy`/`replace_text_in_range`/`replace_and_mark_text_in_range`/`accepts_text_input` 均检查 `disabled`；但全仓无 `set_disabled(true)` 调用点，该分支是死代码，无法借 E2E 验证 |
| 超长 / 空 / 控制字符 / Bidi | **数据完整性 OK；性能有界但无上限（P2，LS-B3-03）** | Bidi/控制符原样保存（`set_text` 不改写）；空文本所有操作安全；60 万字符下单次按键 43.6 ms（debug），与文本长度线性（10 倍文本 9.9 倍耗时） |
| 密码明文生命周期 | **残留（P2，LS-B3-02）** | 表单侧 `take` 后交 `Archive`（Drop 清零）；但 `TextInput` 实体的 `TextModel.text` 与每次 `Changed` 的 `SharedString` 副本从不清理 |
| 外部赋值与渲染期同步 | **一致** | `text_input()` 每帧把表单值写回组件，`set_text` 不触发 `Changed`，无回写环；仅 `apply_name_fix`（失焦改名）会让光标跳末尾（可接受） |
| 禁用/提交键分派 | **未被组件吞掉** | 组件对 `enter/escape/tab` 直接 return，交给 `root.rs::on_root_key`；普通字符与非命令键 `stop_propagation`，空格不会冒泡成预览快捷键 |

### 3.2 平台层 unsafe —— 通过（含 1 项 P2 健壮性）

| 检查项 | 结论 | 验证方式 |
| --- | --- | --- |
| `SetWindowPos` 参数与 HIT 码映射 | **正确** | 八向缩放逐边夹取 `MIN_WIDTH/MIN_HEIGHT`，宽高恒正；`SWP_NOZORDER\|NOACTIVATE\|NOOWNERZORDER` 不抢焦点、不改 Z 序 |
| 后台线程 vs UI 线程重入 | **风险已消除** | 明确不用 `WM_NCLBUTTONDOWN`（避免模态循环把消息重入 GPUI 的 `RefCell`）；`SetWindowPos` 跨线程只产生同步消息，在 UI 线程消息泵内处理，不嵌套分发 |
| 坐标一致性 / DPI | **一致** | `GetWindowRect` 与 `GetCursorPos` 同一坐标系取增量；Lumen 未设置 DPI 感知（全仓无 `SetProcessDpiAwareness*`），坐标由系统统一虚拟化 → 增量一致。跨屏切换会被系统位图缩放（体验问题，非安全问题） |
| `GetAsyncKeyState(VK_LBUTTON)` | **用法正确** | 按 `i16` 高位置位判「按下」，`>= 0` 即「已松开」；30 s 上限防止线程常驻 |
| 窗口句柄生命周期/竞态 | **有缺陷（P2，LS-B3-04）** | 后台线程以 `usize` 持有裸 `HWND`，无 `IsWindow` 校验；`active_window()` 取「本进程第一个可见顶层窗口」而非注释所说的 `GetForegroundWindow` |
| `EnumWindows` 回调 | **正确** | `LPARAM` 指向栈上 `Vec`，生命周期覆盖调用；回调返回 1 继续枚举；只收集同 PID 的可见顶层窗口 |
| 消息钩子 `WH_GETMESSAGE` | **正确但需知悉（P3，LS-B3-07）** | 线程级钩子、同进程回调、`code == HC_ACTION` 才解引用 `MSG` 前缀结构（`HWND/UINT/WPARAM/LPARAM` 与 `repr(C)` 布局一致）；默认关闭，`LUMEN_INPUT_TRACE=1` 时把每次 `WM_CHAR` 的字符码写入日志文件 |
| 外部命令（`shell.rs`） | **无注入面** | 全部 `Command::new(program).args(vec![...])`，不经 shell；`explorer /select,` 的路径来自本机文件系统（Windows 不允许文件名含 `"`） |
| 跨目标编译 | **通过** | `cargo check -p lumen-platform --target x86_64-pc-windows-msvc` exit 0 |

### 3.3 归档核心与解压路径 —— 回归通过，无新增攻击面

| 上轮问题 | 本轮复验 | 证据 |
| --- | --- | --- |
| LS-01 目标根逃逸（`...zip`） | **PASS**：`resolve_destination` 单名白名单 + canonicalize 断言；`...zip` 解压目的地 = 所选目录，父目录无写入 | harness `t17` |
| LS-02 深路径 O(n²) | **PASS**：8192 层 1.15 ms 内 `OPEN-06` 拒绝；64 层正常；5 万条目 open 188 ms（后台线程） | `t10`/`t11` |
| LS-03 `.tar.xz` 内存放大 | **PASS**：9,968 B → 67 MB 样本 659 ms 内 `OPEN-06` 拒绝，物化文件位于系统临时目录 | `t09` |
| LS-04 总量/单条/比例上限 + 可取消 | **PASS**：305 KB → 300 MB 炸弹 487 µs 拒绝；取消后暂存清理 | `t08`/`t19`/`t20` |
| LS-07 `Replace` 原子性 | **PASS**：覆盖后原目录保留、无备份残留 | `t21` |
| LS-09 密码清零（表单/Archive） | **PASS（代码级）**：`OpenOptions` 手写 Debug 为 `***`，Drop 清零；**新增残留见 LS-B3-02（组件内副本）** | `t22` |
| LS-10 陈旧临时文件清理 | **PASS**：仅清理 >24 h 的 `.lumen-*` 残留 | `t23` |
| 符号链接/硬链接/预置链接逃逸 | **PASS**：ZIP/TAR/7Z 六类样本全部不落盘、不跟随 | `t02`–`t07`、`t18` |
| 畸形输入 panic | **0**：既有 597 变异 + 本轮新增 1500 变异（偏打中央目录/尾部，含截断与 0xFF 追加）= **2097 样本，0 panic** | `t14`、`mutate_extra` |
| 新攻击面 | 归档层本轮**零改动**，无新解析路径；UI 输入 → 创建/解压的边界仍由 `naming::validate_archive_name`（拒绝分隔符/控制字符/`.`/`..`/尾点）与 `sanitize_entry_path` 把关 | 代码审读 |

### 3.4 CI / 依赖门禁 —— 通过（3 项流程加固建议）

| 检查项 | 结论 |
| --- | --- |
| `cargo deny --all-features check` | **四项全 ok**（advisories/bans/licenses/sources），另报 2 条 `license-not-encountered` 警告（`NCSA`、`Unicode-DFS-2016` 白名单项当前未被任何依赖命中，属冗余而非风险） |
| 新增依赖 | **无**：`Cargo.lock` 与 beta.2 完全一致，本次重构只用了 `std` + 既有 `gpui` |
| workflow 注入面 | **未发现**：`run:` 脚本中无 `${{ github.event.* }}` / `head_ref` 插值；`${GITHUB_REF_NAME}` 走 shell 环境变量且已加引号（bash 不对变量值二次求值）；矩阵值为静态常量 |
| 权限最小化 | **建议收紧（P3）**：`release.yml` 在 workflow 级声明 `contents: write`，`package` 三个 job 也随之获得写权限；`ci.yml`/`e2e.yml` 未声明 `permissions`（走仓库默认） |
| Action 固定 | **P3**：`actions/checkout@v4`、`Swatinem/rust-cache@v2`、`softprops/action-gh-release@v2`、`taiki-e/install-action@v2`、`dtolnay/rust-toolchain@stable` 均按 tag/分支浮动（LS-15 残留） |
| 门禁参数 | **P3**：`ci.yml:115` 的 `cargo deny` 未带 `--locked`（团队规范要求全参数带 `--locked`）；`deny` 是否为 required check 仍需在仓库设置确认 |
| artifact 处理 | `release` 用 `merge-multiple` 合并三平台校验和并逐份非空校验（beta 的「只剩一行校验和」问题已修）；`e2e` 整目录上传，不会漏子目录 |

---

## 4. 上轮问题回归总表

| ID | 上轮级别 | 本轮状态 | 复验方式 |
| --- | --- | --- | --- |
| LS-01 | 严重 | 已修复，回归 PASS | harness `t17` |
| LS-02 | 高 | 已修复，回归 PASS（但密码路径绕过，见 LS-B3-01） | `t10`/`t11` |
| LS-03 | 高 | 已修复，回归 PASS | `t09` |
| LS-04 | 中 | 已修复 | `t08`/`t19`/`t20` |
| LS-05 | 中 | 已修复，本地 deny 四项 ok | `evidence/cargo-deny.txt` |
| LS-06 | 中 | 7Z 内存上限代码级已修 | 代码审读 |
| LS-07 | 低 | 已修复 | `t21` |
| LS-08 | 低 | 已修复 | `t15` |
| LS-09 | 低 | 表单/Archive 已修；**组件内新增副本未清零（LS-B3-02）** | `t22` + 代码审读 |
| LS-10 | 低 | 已修复 | `t23` |

---

## 5. 遗留项 LS-11 ～ LS-15 现状

| ID | 上轮级别 | 现状 | 说明 |
| --- | --- | --- | --- |
| LS-11 重复 ZIP 条目 | 低 | **未变** | 仍按名称建索引，后者覆盖前者；列表只显示一条（`duplicate entries listed: [("a.txt",1)]`，读取得到最后一份内容 `"B"`）。`docs/architecture.md` §13.1 已登记为后续版本项 |
| LS-12 权限位保留 | 低 | **未变** | 解压不写回 mode 位（不设 setuid/setgid，安全上更保守）；创建侧固定 `0o666` 由 umask 收敛。已在文档登记 |
| LS-13 Windows 保留名 | 低 | **未变** | 仍缺 `CONIN$`/`CONOUT$` 与上标数字变体；`cfg!(windows)` 才启用该组校验，Linux/macOS 不拦 `:`/`*`。影响面：仅在 Windows 落盘时由系统拒绝，不产生逃逸 |
| LS-14 控制字符/Bidi 显示 | 低 | **未变（有新增关注点）** | `sanitize` 拒绝控制字符，但错误文案 `“{raw}”…` 仍原样回显不可信名称；本轮输入组件也不改写 Bidi（正确）。建议统一做转义显示（`\u{202E}` 形式） |
| LS-15 许可证/SBOM/固定 | 信息 | **部分改善** | `LICENSE` + `LICENSE-MIT` + `LICENSE-APACHE` 已就位，第三方许可在 `docs/architecture.md` §7 手工维护；**SBOM 仍未产出**；Action 与 `rust-toolchain` 仍浮动（`channel = "stable"`） |

---

## 6. 发现详情（P2）

### LS-B3-01（P2）密码确认路径在 UI 线程同步打开压缩包，绕过 LS-02 的后台打开

**位置**：[root.rs:3116-3123](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/root.rs#L3116-L3123) → [state.rs:884-901](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/state.rs#L884-L901) → `Archive::open_with`。

**问题**：`confirm_password()` 直接调用 `state.open_with_password()`，后者同步执行 `Archive::open_with()`。其余打开入口（`open_path_in_background`、嵌套包、预览、解压）都在 `background_executor` 里执行，只有这条路径留在 UI 线程。

**影响**：用户输入密码并确认时，打开过程（`.tar.xz` 流式物化、最多 10 万条目录解析）会在 UI 线程完成，界面冻结。上限受归档层预算约束（`.tar.xz` 物化上限 `max(压缩包×50, 16 MiB)`、硬顶 8 GiB、解码器内存 256 MiB；条目 ≤10 万、深度 ≤64），实测同量级操作在 0.2–0.7 s 量级，慢盘/大包下可达数秒。此外该路径**没有任何日志**（`open_path_in_background` 才有「开始打开压缩包」），排障困难。

**复现步骤**：
1. 准备头部加密 7z/zip（harness `pocs/` 或 `qa` 样本）；
2. 打开压缩包 → 出现密码面板 → 输入任意密码 → 回车；
3. 观察窗口整个冻结（无法重绘/响应输入），直到打开完成或报错。

**修复建议**：照搬 `open_path_in_background`——把 `Archive::open_with(path, OpenOptions::with_password(pw))` 放进 `cx.spawn` + `background_executor`，回调里再做 `apply_open_result` 等价的状态切换（密码所有权一并 move 进闭包，保持「不复制明文」）。同时补一条「开始用密码打开」的日志。

---

### LS-B3-02（P2）密码明文驻留在输入组件与事件副本中，未按 LS-09 清零

**位置**：[input.rs:56-64](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L56-L64)（`TextModel.text`）、[input.rs:518-522](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L518-L522)（`Changed { text: SharedString }`）、[state.rs:874-882](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/state.rs#L874-L882)、[secret.rs](file:///workspace/Lumen-o8bcvmze/crates/lumen-core/src/secret.rs)。

**问题**：LS-09 的修复只覆盖「表单字段 → `OpenOptions` → `Archive`」这条链（`mem::take` + Drop 清零）。输入层重构后，密码同时存在于：
1. `TextInput.model.text`（`String`，组件内，`take_password_input` 后只被下一次 `set_text("")` 清成长度 0，`String::clear` 不覆写堆内存）；
2. 每次键入产生的 `TextInputEvent::Changed { text }` 副本（`SharedString`，drop 时同样不清零）；
3. `preview_password` 的 `clone()` 副本（既有，见 `root.rs` 预览/嵌套打开处）。

**影响**：明文密码在进程堆中可比预期活得更久（直到分配器复用）。需要本地攻击者具备读取进程内存/核心转储的能力，属「纵深防御退化」，不构成远程可利用漏洞，但违反规格 10.2 与仓库自述的 LS-09 承诺。

**复现步骤（静态 + 可选动态）**：
1. 静态：`TextInput` 无 `Drop`，全仓无对 `TextModel.text` 的 `wipe_secret`；
2. 动态（Windows/Linux 真机）：密码面板输入 `secret123` → 确认 → 关闭面板，用调试器/`gcore` 在进程堆中搜索仍可命中 `secret123`。

**修复建议**：
1. 组件侧在密码字段失焦/提交后调用 `wipe_secret(&mut model.text)`（`TextModel` 增加 `wipe()`），并对外提供 `set_secret(false)` 之外的显式清理；
2. `TextInputEvent` 对 `secret` 字段不携带明文（改为 `Changed { len }` 或让订阅方直接读实体）；
3. 给 `TextModel` 加 `Drop`（`secret` 字段为真时清零）或改用 `zeroize::Zeroizing<String>`；
4. 预览路径避免 `preview_password.clone()`，改为借用/一次性 move。

---

### LS-B3-03（P2）输入框无长度上限：粘贴超长文本后每次按键 O(n)，每帧整串 shaping

**位置**：[input.rs:122-130](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L122-L130)、[input.rs:334-339](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L334-L339)、[input.rs:807-846](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L807-L846)、[root.rs:1505-1516](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/root.rs#L1505-L1516)。

**问题**：`TextModel` 用「字符索引」建模，`byte_index` / `char_len` / `char_to_utf16` 都是 `chars()` 全量遍历；`render()` 每帧 `display_text()` 复制整串并 `shape_line` 全串排版。没有任何字段长度上限，粘贴 1 MB 文本即可进入该状态。

**实测（debug 构建，`harness/tests/input_fuzz.rs`）**：单次「插入 + 退格」在 6 万字符时 4.4 ms、60 万字符时 43.6 ms（比值 9.9×，即 O(n) 而非 O(n²)）。渲染侧的 `shape_line` 未能在无图形环境下测量，成本只会更高（且每帧执行）。

**影响**：用户粘贴超长内容（路径/文件名/分隔符列表）后输入明显卡顿，可通过诱导用户「粘贴这段路径」实施轻量 DoS。不涉及数据损坏。

**复现步骤**：新建面板 → 在「名称」或「要压缩的内容」框 `Ctrl+V` 粘贴 ≥1 MB 单行文本 → 继续输入/移动光标，观察逐键卡顿。

**修复建议**：按字段设硬上限（名称 255 字符、路径 4 KiB、来源列表 64 KiB），超限截断并给出提示；`byte_index` 改走缓存的字符边界表（`Vec<usize>`）或改为按字节游标 + `floor_char_boundary`。

---

### LS-B3-04（P2）Windows 后台拖拽线程持有裸 `HWND` 且不校验，目标窗口选取与注释不符

**位置**：[window.rs:180-195](file:///workspace/Lumen-o8bcvmze/crates/lumen-platform/src/window.rs#L180-L195)、[window.rs:197-271](file:///workspace/Lumen-o8bcvmze/crates/lumen-platform/src/window.rs#L197-L271)、[window.rs:293-311](file:///workspace/Lumen-o8bcvmze/crates/lumen-platform/src/window.rs#L293-L311)。

**问题**：
1. `begin()` 把 `HWND` 转 `usize` 交给后台线程，线程最长存活 30 s；期间没有 `IsWindow(hwnd)` 校验，窗口销毁后仍在 `SetWindowPos` 同一句柄值（句柄回收后可能操作到别的窗口，属低概率但确实存在的 TOCTOU）；
2. `active_window()` 的文档注释写「优先 `GetForegroundWindow`」，实际未调用，只 `EnumWindows` 取**第一个**同进程可见顶层窗口——将来出现次级窗口/对话框时可能拖动或最大化错窗口；
3. `DRAGGING` 静态标志无 panic 兜底：若拖拽线程在 `store(false)` 之前 panic（debug 下算术溢出等），拖拽/缩放将永久失效，且 `root.rs` 会回落到 Windows 上为空的 `start_window_move()`。

**影响**：健壮性/正确性缺陷，非内存安全问题（Win32 对无效句柄返回 FALSE，不崩溃）。当前 Lumen 只有一个主窗口，实际触发条件苛刻。

**复验步骤（需 Windows 真机）**：
1. 在「打开」面板弹出时拖动标题栏，确认被移动的是主窗口而不是面板（若为独立窗口）；
2. 拖拽过程中用 `Alt+F4` 关闭窗口，确认进程正常退出、无残留线程/异常；
3. 快速连点标题栏 20 次，确认不会卡死（对照第五/六轮 `WM_NCLBUTTONDOWN` 死锁）。

**修复建议**：`run_drag` 每轮先 `IsWindow(hwnd)`；`active_window()` 先试 `GetForegroundWindow()` 并校验 `GetWindowThreadProcessId == 本 PID`，再退回枚举；用 RAII guard 保证 `DRAGGING` 复位；双击/拖拽前校验 `IsWindow`.

---

## 7. 发现详情（P3）

| ID | 问题 | 位置 | 建议 |
| --- | --- | --- | --- |
| LS-B3-05 | `delete_backward`/`delete_forward`/`delete_word_*` 不清 `marked`，IME 组字下划线与 `marked_text_range` 上报滞后一个编辑（对外已夹到文本长度内，不越界） | [input.rs:132-200](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L132-L200) | 删除类操作统一 `self.marked = None`（或在 `delete_selection` 内清） |
| LS-B3-06 | `TextModel` 派生 `Debug`，任何 `{:?}` 日志都会输出明文（含密码） | [input.rs:55](file:///workspace/Lumen-o8bcvmze/crates/lumen-ui/src/input.rs#L55) | 手写 `Debug` 对 `secret` 输出 `***`，或去掉 `Debug` 派生 |
| LS-B3-07 | `LUMEN_INPUT_TRACE=1` 时 `WH_GETMESSAGE` 钩子把每次 `WM_CHAR` 的字符码写入日志文件；E2E 默认开启（`run_e2e.py:122`）并上传 artifact，密码测试的按键码会进产物 | [main.rs:204-256](file:///workspace/Lumen-o8bcvmze/crates/lumen-app/src/main.rs#L204-L256)、`tests/e2e/run_e2e.py:122` | 钩子里对 `WM_CHAR` 只记「有字符」不记 `wparam`，或仅在非密码字段记码值；E2E 产物注明含按键码 |
| LS-B3-08 | CI 门禁参数与供应链：`cargo deny` 未带 `--locked`；`release.yml` 的 `contents: write` 覆盖到所有 job；所有 Action 用 tag 而非 commit SHA；`rust-toolchain.toml` 浮动 `stable` | `ci.yml:115`、`release.yml:7`、各 `uses:` | deny 补 `--locked`；`permissions` 收到 `publish` job；Action 固定 SHA（可用 Dependabot）；如需可复现构建再锁工具链版本 |
| LS-B3-09 | `tests/e2e/run_e2e.py:196` 的 `self._log_error = None` 在 `return` 之后，是不可达死代码（`_log_error` 全仓无读取方） | `tests/e2e/run_e2e.py:196` | 删除该行；若是想重置缓存，挪到 `read_log_tail()` 里 |
| LS-B3-10（备注） | `set_disabled` 无调用点；`root.rs:455`/`3982` 的注释仍写「用 `WM_NCLBUTTONDOWN` 交回系统」，与 `window.rs` 现行 `SetWindowPos` 实现不一致 | `input.rs:414`、`root.rs:453-458` | 需要禁用态就真的用起来（如解压进行中禁用目标路径），否则删除；同步注释 |

---

## 8. 发布前建议（按优先级）

1. **[流程·必须]** `Cargo.toml` / `Cargo.lock` 版本仍是 `0.1.0-beta.2`，发布 beta.3 前 bump 并补 `CHANGELOG`；否则产物、tag、`--version` 三者不一致。
2. **[流程·必须]** 三平台 GUI E2E 跑绿（新增 `input_component` 用例），并确认 `deny` 是 required check。
3. **[建议·非阻塞]** 修 LS-B3-01（约 20 行改动，消除 UI 线程打开 + 补日志）。
4. **[建议·非阻塞]** 修 LS-B3-02（密码组件侧清理），把 LS-09 的承诺补齐。
5. **[建议·非阻塞]** 给输入字段加长度上限（LS-B3-03），顺带解决 `byte_index` 的 O(n)。
6. **[下个迭代]** LS-B3-04 的 `IsWindow`/前台窗口校验，与 Windows 拖拽专项 E2E 一起做。

---

## 9. 证据索引

| 文件 | 内容 |
| --- | --- |
| `evidence/environment.txt` | 主机、工具链、linker 变通说明 |
| `evidence/change-scope.txt` | 相对 beta.2 的 diffstat、文件树与 `Cargo.lock` 指纹 |
| `evidence/repo-tests.txt` / `repo-tests-ui.txt` | 仓库既有测试：`lumen-core` 71、`lumen-archive` 111、`lumen-platform` 11、`lumen-ui` 49（41 单测 + 8 集成）→ **242 passed / 0 failed** |
| `evidence/gates.txt` | `cargo fmt --check` 通过、clippy（四 crate，`-D warnings`）通过；workspace 全量的环境限制说明 |
| `evidence/cargo-deny.txt` | `cargo deny --all-features check`：advisories/bans/licenses/sources 全 ok（exit 0） |
| `evidence/windows-target-check.txt` | `lumen-platform` Windows 目标编译通过；`lumen` 二进制检查被 `llvm-rc` 缺失阻断 |
| `evidence/archive-regression.txt` | 上轮 harness 23 个用例 + 关键时序证据（深路径/炸弹/50k 条目/重复条目/密码 Debug/Debug 脱敏） |
| `evidence/mutation.txt` | 新增 1500 个畸形变异样本，**panic=0**（另有 harness `t14` 的 597 个，合计 2097） |
| `evidence/input-fuzz.txt` | 输入模型 72,000 次随机操作 **0 panic**；单次编辑耗时与线性度 |
| `evidence/pocs-sha256.txt` | 复用/新增 PoC 样本校验和（`harness/pocs/`） |
| `harness/` | 审计 harness 源码（`tests/archive_regression.rs`、`tests/input_fuzz.rs`、`tests/mutate_extra.rs`、`Cargo.toml`） |

**复跑方式**（沙箱内示例，`zig cc` 仅作 linker）：

```bash
export PATH=/tmp/tools:$PATH \
       CC=/tmp/tools/cc \
       CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=/tmp/tools/cc
cd <repo> && cargo test --locked -p lumen-core -p lumen-archive -p lumen-platform -p lumen-ui
cd <repo>/security-beta3/harness && cargo test --offline
```

---

*本报告为只读审计结论：未修改 `/trae/shared/.../lumen/` 任何文件，未推送提交，未写入任何凭据。*
