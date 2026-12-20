# Lumen 技术架构设计（v0.1）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.1 |
| 日期 | 2026-12-17 |
| 作者 | 系统架构师 |
| 依据 | 《Lumen 产品原型规格 v0.1》、[arczip.app](https://arczip.app/) 产品结构、团队项目概览 |
| 状态 | 可执行：工程骨架已按本文落地，详见第 14 章验证记录 |
| 关联文档 | `docs/adr/0001`–`0007`、`CONTRIBUTING.md`、`.github/workflows/ci.yml` |

---

## 1. 目标与范围

### 1.1 本文解决的问题

1. 用一套 Rust workspace 承载「三平台一致的压缩包工作台」，明确每个 crate 的职责与依赖方向；
2. 说明 GPUI 如何与领域状态、后台任务协作，避免 UI 层长出业务逻辑；
3. 收敛跨平台差异（文件管理器、废纸篓、右键、文件关联、快捷键文案）到单一抽象层；
4. 给出压缩格式与依赖选型的结论、许可证判断与替代方案；
5. 给出错误模型、安全模型、测试策略与 CI 门禁，使「CI 持续全绿」可操作。

### 1.2 v0.1（MVP）范围

- 打开 ZIP / 7Z / TAR 家族 / GZ·BZ2·XZ 单文件流（只读）；
- 浏览目录（图标/列表视图的数据与导航能力）、检查器信息；
- 解压全部 / 解压所选，带路径穿越防护、暂存落盘、取消清理；
- 创建 ZIP（三档强度、清理 macOS 辅助文件、同名策略）；
- 三平台 CI：fmt / clippy / test / build 矩阵。

### 1.3 明确不在 v0.1

RAR 解压（见 ADR-0003）、Lumen Mini、7Z 创建、加密创建、分卷、系统右键、深色模式、多语言、压缩包编辑。原理由：先保证「打开 → 浏览 → 解压 → 创建 ZIP」闭环的正确性与安全性，其余按规格 3.1 排期。

---

## 2. 架构总览

### 2.1 分层

```
┌─────────────────────────────────────────────────────────────┐
│ lumen-app          进程入口：日志、命令行参数、开窗           │
├─────────────────────────────────────────────────────────────┤
│ lumen-ui           GPUI 视图、设计令牌、窗口状态（AppState） │
├──────────────────────────┬──────────────────────────────────┤
│ lumen-archive            │ lumen-platform                    │
│ 格式识别/读取/解压/创建   │ 目录、文件管理器、废纸篓、系统集成 │
├──────────────────────────┴──────────────────────────────────┤
│ lumen-core         错误模型、条目模型、路径安全、任务、设置    │
└─────────────────────────────────────────────────────────────┘
```

依赖方向严格单向（`cargo` 会在编译期阻止反向依赖）：

```
lumen-app -> lumen-ui -> lumen-archive -> lumen-core
                    \-> lumen-platform -> lumen-core
```

### 2.2 为什么这样切

| 切分 | 原因 | 反例（不这样做会怎样） |
| --- | --- | --- |
| 领域逻辑与 GPUI 分离 | 状态机、安全规则可在无显示环境（CI、容器）里跑测试 | UI 测试只能靠人眼看，回归成本高 |
| 压缩库后端独立成 crate | 格式支持演进频繁，替换库不影响 UI | 换库时要改几十处视图代码 |
| 平台差异单独成 crate | 三端行为差异集中评审，避免 `cfg` 散落 | 每加一个平台能力都要 grep 全仓库 |
| 统一错误类型 | 错误码同时喂给日志、UI、测试断言 | 文案与错误码各写一套，逐渐漂移 |

### 2.3 一次「解压」的数据流

```
用户点「全部解压」
  → lumen-ui::LumenApp::extract_current()
      取 AppState.archive（lumen-archive::Archive）
      组装 ExtractOptions（目标、覆盖策略、所选条目）
  → lumen-archive::extract_archive()
      sanitize_entry_path()（lumen-core::safety）
      写入目标目录内的私有暂存区
      逐项提交（rename），返回 ExtractOutcome
  → UI 更新 status / 任务中心
```

骨架阶段这一步是同步调用；正式实现改为后台执行器（见 5.4），领域层接口不变。

---

## 3. Cargo workspace 结构

```
Lumen/
├── Cargo.toml                 # workspace、共享依赖、lint 策略
├── rust-toolchain.toml        # stable + rustfmt/clippy
├── rustfmt.toml
├── deny.toml                  # 许可证与安全公告门禁
├── crates/
│   ├── lumen-core/            # 无 IO 的领域层
│   │   └── src/{error,format,item,safety,preset,settings,task,units}.rs
│   ├── lumen-archive/         # 压缩包能力
│   │   └── src/{archive,create,extract,paths}.rs
│   │       src/formats/{zip,tar,sevenz,stream,mod}.rs
│   ├── lumen-platform/        # 跨平台抽象
│   │   └── src/{env,shell,integration,shortcuts}.rs
│   ├── lumen-ui/              # GPUI 视图
│   │   └── src/{theme,state,components,root}.rs
│   └── lumen-app/             # 二进制 `lumen`
│       └── src/main.rs
├── docs/{architecture.md,adr/}
├── .github/workflows/{ci.yml,release.yml}
└── CONTRIBUTING.md
```

### 3.1 模块边界（谁能做什么）

| crate | 可以做 | 不可以做 |
| --- | --- | --- |
| `lumen-core` | 纯计算、serde 模型、错误码、路径安全判定 | 读写文件、依赖 gpui、依赖压缩库 |
| `lumen-archive` | 读写磁盘、调用压缩库、暂存/原子落盘 | 弹窗、读用户设置、依赖 gpui |
| `lumen-platform` | 调用系统命令、目录解析、平台文案 | 处理压缩包、持有 UI 状态 |
| `lumen-ui` | 渲染、把点击翻译成状态变更、调用 archive/platform | 直接调用 `zip::*` 等底层库、写业务规则 |
| `lumen-app` | 组装依赖、进程级日志、窗口创建 | 承载业务逻辑（会被逐层下移） |

### 3.2 依赖与版本策略

- 所有第三方版本写在工作区 `[workspace.dependencies]`，子 crate 用 `.workspace = true` 引用，保证「一处升级、全仓一致」。
- 内部 crate 走 `path` 依赖，不做版本号声明，避免发布链问题。
- `Cargo.lock` 随仓库提交：这是应用而非库，锁文件是可复现构建的一部分（也记录了 `libc` 等关键间接依赖的实际版本）。
- 新增依赖必须说明：用途、许可证、是否引入 C 构建、维护活跃度（见 CONTRIBUTING「依赖准入」）。

---

## 4. 压缩包能力层设计

### 4.1 统一门面

```rust
// lumen-archive
pub struct Archive { /* info + entries + backend + password */ }
impl Archive {
    pub fn open(path) -> Result<Self>;
    pub fn open_with(path, OpenOptions) -> Result<Self>;   // 密码
    pub fn entries(&self) -> &[EntryMeta];
    pub fn read_entry<W: Write>(&mut self, path: &str, w: &mut W) -> Result<u64>;
    pub fn read_preview(&mut self, path: &str, limit: usize) -> Result<PreviewData>;
}
```

后端用内部 `enum Backend` 静态分发，而不是 `Box<dyn Trait>`：

- 每个后端的生命周期差异很大（ZIP 需要文档保持打开、`.tar.xz` 需要中间临时文件），枚举比 trait 对象更容易表达；
- 避免为「只有 4 个实现」的接口引入动态派发与对象安全约束；
- 新格式（v0.2 的 ISO、v0.3 的 7Z 写）加一个枚举分支即可。

### 4.2 目录读取策略

| 格式 | 打开时 | 读单条目 |
| --- | --- | --- |
| ZIP | 解析中央目录，缓存 `name -> index` | 复用已打开的 `ZipArchive`，流式解压 |
| 7Z | 解析头与条目表 | 复用 `ArchiveReader`，`for_each_entries` 流式 |
| TAR 家族 | 顺序扫描一次目录 | 重新打开并按名查找（骨架阶段，O(n)） |
| 单文件流 | 合成一个逻辑条目 | 重新打开解压流 |

已知取舍：TAR 家族按需重开在超大归档上有 O(n²) 风险，v0.2 引入「目录索引缓存 + 定位信息」后消除；当前优先保证正确性与内存上限。

### 4.3 解压执行模型（安全模型的核心）

```
目标目录/
├── .lumen-stage-<random>/     ← 私有暂存（0700，随机名）
│   └── 照片/城市/a.jpg
└── 照片/…                     ← 全部写完后才出现
```

1. **校验**：每个条目的包内路径先过 `sanitize_entry_path`；
2. **隔离**：内容写进目标目录内的暂存区（同盘，`rename` 原子）；
3. **提交**：全部写完后逐项移动到目标，提交前对父目录做 `canonicalize` 复核；
4. **清理**：取消/失败时 `TempDir` 析构，目标目录零残留。

已知限制：提交阶段「已移动一半后磁盘写满」无法整体回滚，v0.2 用提交日志（journal）+ 反向操作补齐；此限制在 `extract.rs` 顶部与 ADR-0005 明示。

### 4.4 创建 ZIP / 7Z 的规则（v0.2.0「可信创建」）

创建只有一个门面 `create_archive(&CreateOptions, progress, cancel)`，格式差异在
`crates/lumen-archive/src/create/{zip,sevenz}.rs` 内静态分发；条目规划
`create/plan.rs` 是唯一实现（ZIP / 7Z 不各自决定「打包什么」）。

**事务顺序**（范围 3.2）：

```
预检（来源/名称/格式/密码/空间）
  → 规划条目（路径规范化、去符号链接、过滤 macOS 辅助文件、去重、排除目标自身、CP-06 上限）
  → 目标目录内私有临时文件 .lumen-create-*.<ext>（0666 & umask）
  → 写入 + flush + sync_all
  → 只读重开临时文件，逐条目校验（名称/大小/CRC）
  → 通过 → 原子改名提交；失败/取消 → 删除临时文件，目标位置零残留
```

- 条目名统一 `/`，中文/emoji 按 UTF-8 写入；空目录写成真实目录条目，0 B 文件写成有 CRC 的空流；
- 单个文件夹作为根保留（`照片集/...`）；多个来源各以自己的名字作为根，避免散落文件；
- 7Z 使用 LZMA2；三档强度分别映射到 LZMA2 预设 1/6/9 与 8/16/32 MiB 字典；
  固实块按**未压缩字节**分组，上限 64 MiB（`SOLID_BLOCK_BYTES`），组间 flush，保证 PC-01 的
  有界内存（实测 512 MiB 输入峰值 RSS ≈ 187 MiB）；
- 时间戳：ZIP 写 DOS 时间（1980–2107），7Z 写 NTTime（UTC），目录条目不写时间；
- 同名策略：询问 / 替换 / 保留两者（`照片 (1).zip`）/ 跳过，与解压共用 `OverwritePolicy`；
  「替换」不在开始时删旧包，而是最后原子替换（Windows 不支持覆盖改名时走「备份 → 改名 → 删备份」并回滚）；
- 清理 macOS 辅助文件：`__MACOSX/`、`.DS_Store`、`Thumbs.db`、`desktop.ini`（默认关闭，可在高级选项勾选）。

**加密（范围 3.4）**：

| 格式 | 算法 | 头部/文件名加密 | 实现 |
| --- | --- | --- | --- |
| ZIP | AES-256（AE-1/AE-2，随机盐） | 不支持 | `zip` 的 `aes-crypto` 特性 |
| 7Z | AES-256 | 可选 | `sevenz-rust2` 的 `AesEncoderOptions` + `set_encrypt_header` |

密码在归档层用 `SecretPassword` 持有：不实现 `Clone`、`Debug` 显示 `***`、`Drop` 清零；
`CreateOptions` 手写 `Debug`。校验规则（非空、≥8 字符、格式匹配）在 UI 与归档层**各做一次**，
归档层不信任 UI。密码不进入日志、诊断、设置文件与剪贴板。

**创建后自检（范围 3.5）**：`create_archive` 在临时文件阶段调用 `verify_archive`，只有
`VerifyOutcome::failures` 为空才提交；失败返回 `CP-05` 并删除临时文件。`verify_after_create`
默认开启，可由设置/面板关闭（关闭时 `CreateOutcome.verified == false`，不谎称已校验）。

**手动校验**：`verify_archive` 只读遍历，写入 `LimitedSink`（不落盘），逐条目上报进度并检查取消；
ZIP 按**条目序号**读取（读取端按名建索引，重名只保留一条），7Z 单次打开、按固实块顺序
**单遍解码**（O(N)，坏块跳过后继续后续块）。
缺密码/密码错误 → `OPEN-04`；内容损坏 → `VF-01`（`VerifyOutcome.failures` 记录前 100 条）。
条目数/层级/单条/总量/膨胀比沿用解压侧上限。

**设置（范围 3.6）**：`lumen-platform::settings::SettingsStore` 负责读写，路径
`<配置目录>/settings.json`（Windows `%APPDATA%\Lumen`、macOS `~/Library/Application Support/Lumen`、
Linux `$XDG_CONFIG_HOME/lumen`）。写入为「同目录临时文件 + `sync_all` + rename」，Unix 权限 0600；
解析失败把原文件改名为 `settings.bad.json` 并回退默认值；`schema_version` 高于当前程序时只读加载。
UI 侧 350 ms 防抖落盘，并在 `on_app_quit` 通过全局快照补一次保存。设置里没有密码字段。

---

## 5. GPUI 集成方式

### 5.1 版本与 API 基线

- 依赖 `gpui = "0.3.0"` 与 `gpui-platform = "0.3.0"`（包名 `gpui_platform`）。0.3 起平台后端独立成 crate，入口统一为 `gpui_platform::application().run(...)`。
- 选 0.3 而非 0.2.2 的关键原因：0.2.2 经由 `gpui_http_client → zed-async-tar → xattr 0.2.3` 依赖 `libc::ENOATTR`，而 `libc >= 0.2.190` 已移除该常量，导致在现代工具链上无法编译；0.3 已移除该传递依赖。
- 只使用 GPUI 的公共 API：`div()` 元素、`prelude` 中的样式/交互 trait、`Context::listener`、`Render`、`WindowOptions`。不复制 Zed 内部组件。
- 0.3 的具体约束（已体现在代码中）：
  - 需要滚动/点击的元素必须先 `.id(...)`（`StatefulInteractiveElement` 的前提）；
  - `cx.open_window(...)` 返回 `Task`，用 `detach_and_log_err_with_backtrace(cx)` 处理错误；
  - `cx.new(...)` 需要引入 `AppContext`。

### 5.2 视图与状态

```
LumenApp (GPUI entity)
└── AppState (纯 Rust)
    ├── archive: Option<Archive>        # 已打开的压缩包（含后端句柄）
    ├── current_dir: String             # 包内当前路径
    ├── selection: BTreeSet<String>
    ├── inspector_visible / view_mode
    └── error / status                  # 已脱敏的展示文案
```

- `AppState` 不出现任何 `gpui::*` 类型，可以在普通 `#[test]` 里构造与断言；
- 视图层只做两件事：读状态渲染、把事件写回状态（`cx.listener` → `state.select_only(...)` → `cx.notify()`）；
- 派生数据（可见子项、面包屑、状态文案）放在 `AppState` 方法里，不散落在 `render` 中。

### 5.3 布局映射（规格 5.1）

| 区域 | 高度/宽度 | 实现 |
| --- | --- | --- |
| 标题栏 + 命令栏 | 52 | `title_bar()`，平台控件安全区后续按 `cfg` 留白 |
| 面包屑 | 40 | `breadcrumb()`，芯片点击跳级 |
| 内容区 | 自适应 | `browser()` / `empty_state()`，`overflow_y_scroll` |
| 检查器 | 300 | `inspector()`，可折叠 |
| 浮动条 | 44 | `floating_bar()`，骨架阶段作为底栏，视觉阶段改为绝对定位 |

设计令牌集中在 `lumen-ui::theme`（颜色 + 尺寸），组件不得直接写十六进制色值。

### 5.4 后台执行（正式实现的落点）

骨架阶段解压是同步调用，目的是先让「正确性」可被观察。正式实现按下述形态迁移，领域层接口不变：

```rust
cx.spawn(async move |this, cx| {
    let task = cx.background_executor().spawn(async move {
        extract_archive(&mut archive, &options, &progress_sink, &cancel)
    });
    let result = task.await;
    this.update(cx, |this, cx| { this.state.apply_task_result(result); cx.notify(); })
})?;
```

约束：
- `Archive` 需要 `Send`（当前后端均满足）；如未来某后端不满足，改为在后台线程内部持有；
- 进度回调通过 `ProgressSink` 注入，UI 侧用 `Entity::update` 包装，节流到每帧最多一次；
- 取消用 `CancelToken`（`Arc<AtomicBool>`），执行层在条目边界检查。

### 5.5 性能要点

- 目录首屏只渲染可见行（GPUI 的滚动容器 + 行高 32，后续接虚拟列表）；
- 缩略图/预览异步加载并限流（规格建议同时 4 个）；
- 大目录（>200 项）不做同步合计大小，改用异步汇总（规格 8.5）。

---

## 6. 跨平台抽象

### 6.1 抽象面

| 能力 | API | Windows | macOS | Linux |
| --- | --- | --- | --- | --- |
| 常用目录 | `env::{home,downloads,desktop,documents}_dir` | Known Folders | NSSearchPath | XDG |
| 在文件管理器中显示 | `shell::reveal_in_file_manager` | `explorer /select,` | `open -R` | `xdg-open` 父目录 |
| 打开文件/目录 | `shell::open_path` | shell open | `open` | `xdg-open` |
| 移入废纸篓 | `shell::move_to_trash` | 回收站 | 废纸篓 | 回收站 |
| 文案 | `shell::{file_manager_name,trash_name}` | 资源管理器/回收站 | 访达/废纸篓 | 文件管理器/回收站 |
| 快捷键键帽 | `shortcuts::keycap` | `Ctrl+O` | `⌘O` | `Ctrl+O` |
| 文件关联 | `integration::register_associations` | 安装包写 HKCU | 文档类型注册 | MIME 关联 |
| 系统右键 | `integration::context_menu_capability` | v0.2 | v0.2 | v0.2 |

### 6.2 原则

1. **差异只做翻译，不做分叉**：按钮顺序、文案结构三端一致，只有名称/键帽/窗口控件不同；
2. **能力显式化**：未实现的能力返回 `Capability::NotImplemented`，UI 显示「后续版本支持」，不静默失败；
3. **命令构造与执行分离**：`reveal_command()` 是纯函数，可在任意平台断言参数，只有真正执行才拉起进程；
4. **禁止在 UI 里写 `cfg(target_os)`**：确需平台分支时加到 `lumen-platform`。

### 6.3 尚未落地的系统能力（明确排期）

| 能力 | 版本 | 备注 |
| --- | --- | --- |
| 文件关联注册 | v0.1（安装包） | 便携版走系统设置手动指定 |
| Windows 资源管理器右键 | v0.2 | HKCU 注册，免管理员 |
| macOS 服务 / 快速操作 | v0.2 | Finder 扩展 v0.3 |
| Linux Dolphin / Nautilus 动作 | v0.2 | Flatpak 沙箱需单独说明 |
| 系统级快速预览 | v1.0 | |

---

## 7. 压缩库选型与许可证

### 7.1 结论表

| 格式 | 读取 | 创建 | 依赖 | 许可证 | 说明 |
| --- | --- | --- | --- | --- | --- |
| ZIP/ZIPX/JAR/APK | ✅ | ✅ | `zip 9.9`（`deflate-flate2`） | MIT | 纯 Rust；ZIP64、UTF-8 文件名、ZipCrypto/AES 读取 |
| 7Z | ✅ | ⏳ v0.3 | `sevenz-rust2 0.28` | Apache-2.0 | 纯 Rust；不捆绑 7-Zip 二进制 |
| TAR / TAR.GZ | ✅ | ✅（TAR v0.2） | `tar 0.4` + `flate2 1` | MIT/Apache-2.0 | `flate2` 用 rust_backend（miniz_oxide） |
| TAR.BZ2 | ✅ | ⏳ | `bzip2 0.6` | MIT/Apache-2.0 | 默认 `libbz2-rs-sys`（纯 Rust） |
| TAR.XZ / XZ | ✅ | ⏳ | `lzma-rust2 0.26` | MIT/Apache-2.0 | 纯 Rust；**流式**解码（`XzReader`），`.tar.xz` 边解边写到**系统临时目录**的临时文件，输出有大小/膨胀比上限、块字典有内存上限（见 13.1） |
| GZ | ✅ | ⏳ | `flate2` | MIT/Apache-2.0 | 单文件流 |
| RAR / RAR5 / CBR | ❌ v0.1-beta | ❌ | 无 | — | 见 7.2 |
| ISO | ❌ | ❌ | 无 | — | v0.2 只读 |
| DMG | ❌ | ❌ | 无 | — | 不做（macOS 专属） |

辅助依赖（全部为宽松许可证，`deny.toml` 已列入白名单）：`tempfile`、`walkdir`（MIT/Apache-2.0）、`serde`/`serde_json`（MIT/Apache-2.0）、`tracing`（MIT）、`dirs`（MIT/Apache-2.0）、`trash`（MIT）、`open`（MIT）、`gpui`（Apache-2.0）。

### 7.2 RAR 的决策（回应规格 12.4 第 1 条）

- 常见 Rust RAR 方案（`unrar`）绑定 UnRAR 源码，其许可证**禁止用于实现 RAR 压缩算法**，对解压器的分发有额外限制，且各平台的动态链接方式不同；
- v0.1-beta 明确不含 RAR。检测到 RAR 时返回 `OPEN-03`，文案引导使用系统工具，不做「假装支持」；
- v0.2 的两个选项（届时由 ADR 决定）：
  1. 调用系统 `unrar`/`bsdtar`（缺失时提示安装），零许可风险、零体积成本；
  2. 引入 `unrar` crate 并在「关于 → 开源许可」逐条披露，需要法务确认分发方式；
- 无论哪个选项，都不影响 ZIP/7Z/TAR 主链路。

### 7.3 7Z 的决策（回应 12.4 第 3、6 条）

- 读取用 `sevenz-rust2`（纯 Rust，Apache-2.0），不内置 7-Zip 可执行文件，避免体积与许可争议；
- 创建排到 v0.3，与「加密创建、分卷」一起评审，避免首版出现压缩正确性事故；
- `sevenz-rust2` 的内存上限默认受控（`new_with_memory_limit` 路径可配置），可缓解压缩包炸弹。

### 7.4 依赖准入规则

新增依赖必须同时满足：

1. 许可证在 `deny.toml` 白名单内（否则先改白名单并在 PR 说明）；
2. 不要求用户安装 C 工具链（CI 三平台直接可构建）；确需 C 时提供纯 Rust 替代或改用系统能力；
3. `cargo deny check` 无未豁免的安全公告；
4. 说明维护状态（最近一次发布、issue 响应）与替代方案。

---

## 8. 错误模型

### 8.1 结构

```rust
pub struct LumenError {
    code: ErrorCode,                                   // OPEN-02 / EX-03 / CP-01 ...
    detail: String,                                    // 面向用户的「为什么」
    source: Option<Box<dyn Error + Send + Sync>>,      // 仅供诊断，不直接展示
}
```

- `ErrorCode` 是稳定契约：编码、标题、严重级别、是否可重试都挂在它上面；
- `LumenError::diagnostic()` 输出脱敏文本（`/home/alice/...` → `~/...`），供「查看详情」复制；
- UI 不接触底层库错误类型；`source` 只用于日志与诊断。

### 8.2 错误码表（v0.2.0 落地部分）

| 码 | 触发 | 恢复动作 | 级别 |
| --- | --- | --- | --- |
| `OPEN-01` | 文件不存在 | 重新选择 | Error |
| `OPEN-02` | 非压缩包/损坏 | 重试/换文件 | Error |
| `OPEN-03` | 格式不支持（含 RAR/ISO） | 用系统工具打开 | Error |
| `OPEN-04` | 需要密码 | 输入密码 | Info |
| `OPEN-05` | 分卷缺失 | 补齐分卷 | Error |
| `EX-01` | 磁盘已满 | 换位置 | Error |
| `EX-02` | 权限拒绝 | 换位置/改权限 | Error |
| `EX-03` | 路径穿越/符号链接 | 跳过条目 | Warning |
| `EX-04` | 条目损坏 | 跳过 | Error |
| `EX-05` | 同名冲突 | 替换/保留两者/跳过 | Info |
| `EX-06` | 源包被移动 | 重新定位 | Warning |
| `EX-07` | 路径过长 | 缩短名称 | Error |
| `CP-01` | 名称非法 | 修改名称 | Error |
| `CP-02` | 目标同名 | 替换/保留两者 | Info |
| `CP-03` | 空间不足（预估/写入时） | 换位置 | Error |
| `CP-04` | 密码无效（空、<8 字符、两次不一致、格式不支持该加密） | 修改密码 | Error |
| `CP-05` | 创建后自检失败（临时文件已丢弃） | 重试/换格式 | Error |
| `CP-06` | 待压缩内容过于复杂（条目数 > 100000 或层级 > 64） | 分批压缩 | Error |
| `VF-01` | 校验发现损坏条目 | 重新获取压缩包 | Error |
| `TASK-01` | 用户取消 | — | Info |
| `APP-01` | 内部异常 | 重试/复制诊断 | Error |

### 8.3 传播规则

- `lumen-archive` / `lumen-platform` 对外只返回 `LumenError`，禁止把 `zip::result::ZipError`、`io::Error` 泄漏到 UI；
- 底层错误统一 `with_source` 附加，保证日志可排障；
- 每次转换都必须给出「用户能做什么」，否则就是文案缺陷（测试会检查错误码标题非空）。

---

## 9. 任务与进度

`lumen-core::TaskQueue` 是纯状态机：

- 并发上限 3，第 4 个进入 `Queued`；任一任务结束自动提升队首；
- 进度优先按字节（`processed_bytes/total_bytes`），无总量时按条目数，二者都缺失时为不确定态（UI 显示斜纹进度）；
- 单任务失败只把该任务置 `Failed(message)`，不影响其他任务；
- UI 只读 `TaskQueue::records()` 与 `overall_fraction()`，不自己维护计数。

骨架阶段的 UI 解压是同步执行，因此任务中心尚未接入；`TaskQueue` 已被单元测试覆盖，接入时不需要改领域层。

---

## 10. 安全设计

| 风险 | 措施 | 代码位置 |
| --- | --- | --- |
| 路径穿越 | 归一化 + 拒绝绝对路径/`..`/盘符/UNC；提交前 `canonicalize` 复核 | `lumen-core::safety`、`lumen-archive::extract` |
| 符号链接逃逸 | v0.1 一律不落盘（条目显示为被拦截） | `extract.rs` |
| 覆盖 | 默认「询问」，替换走暂存事务 | `extract.rs`、`create.rs` |
| 暂存 | 目标目录内私有临时目录，随机名，随 `TempDir` 清理 | `extract.rs` |
| 原子性 | 先写暂存，`rename` 提交；创建 ZIP 用临时文件 + `persist` | `extract.rs`、`create.rs` |
| 取消 | `CancelToken` 在条目边界检查，失败立即清理 | `lib.rs`、`extract.rs` |
| 密码 | 不写日志、不进 `diagnostic()`；v0.1 只保存在内存 | `Archive` 的 `password` 字段 |
| 隐私 | 无遥测、无网络请求；本骨架不引入 HTTP 依赖 | 全局 |
| 压缩包炸弹 | 提交前可加入「声明总量/压缩比」阈值（v0.2） | 待补 |

---

## 11. 测试策略

| 层级 | 范围 | 做法 | 当前状态 |
| --- | --- | --- | --- |
| 单元测试 | 路径安全、错误码、单位格式、任务队列、设置序列化、预设映射、平台命令构造 | 纯函数，无 IO | 已覆盖 |
| 集成测试 | 创建 ZIP → 打开 → 读取 → 解压全链路；路径穿越；取消清理；同名策略；GZ 流；预览截断 | `crates/lumen-archive/tests/roundtrip.rs`，使用 `tempfile` | 已覆盖 |
| 视图状态测试 | 目录导航、选区、状态文案、面包屑 | `lumen-ui::state` 内联测试（不启动 GPUI） | 已覆盖 |
| UI 冒烟 | 窗口能否创建、首屏渲染、按钮可点 | 后续用 GPUI `test-support` 的 headless 能力 | 待补（v0.1.1） |
| 跨平台 | 三平台 `cargo test --workspace` | GitHub Actions 矩阵 | 已配置 |
| 性能 | 1 万条目首屏 ≤ 300ms | 后续基准测试（`divan` 或自建计时断言） | 待补 |

测试约定：

- 所有涉及磁盘的测试必须使用 `tempfile`，禁止写 `~/` 或仓库目录；
- 断言错误时优先断言 `ErrorCode` 而不是文案，文案可以改，码不能；
- 新增格式后端必须补「正常读取 + 损坏样本 + 路径穿越样本」三类用例。

---

## 12. CI 方案

### 12.1 工作流

`.github/workflows/ci.yml`，触发：`push` 到任意分支、`pull_request`。

| Job | 平台 | 内容 | 失败即阻断 |
| --- | --- | --- | --- |
| `fmt` | ubuntu | `cargo fmt --all -- --check` | 是 |
| `clippy` | ubuntu / macos / windows | `cargo clippy --workspace --all-targets -- -D warnings` | 是 |
| `test` | 三平台矩阵 | `cargo test --workspace --all-targets` | 是 |
| `build` | 三平台矩阵 | `cargo build --workspace --release` | 是 |
| `deny` | ubuntu | `cargo deny check`（许可证/公告/重复） | 是 |

### 12.2 缓存与耗时

- 使用 `Swatinem/rust-cache@v2`，按 `runner.os` 与 `Cargo.lock` 生成 key；`shared-key: lumen` 让 clippy/test/build 复用同一份缓存；
- 依赖变更（`Cargo.lock` 变动）才会失效；
- `concurrency` 以 `workflow + ref` 分组，PR 连续推送自动取消旧任务。

### 12.3 Linux 构建依赖（GPUI）

GPUI 在 Linux 需要系统图形/字体库，CI 安装：

```
libasound2-dev libfontconfig1-dev libfreetype6-dev libwayland-dev
libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
libvulkan-dev libssl-dev pkg-config
```

macOS/Windows 使用 runner 自带工具链，无需额外安装。

### 12.4 发布打包路径

`.github/workflows/release.yml`，触发 `v*` 标签：

| 平台 | 产物 | 后续增强 |
| --- | --- | --- |
| Windows | `lumen.exe` → `lumen-<ver>-windows-x64.zip` | MSI（WiX）、文件关联注册 |
| macOS | `.app` 目录结构 → `lumen-<ver>-macos.tar.gz` | 签名/公证、DMG、文档类型注册 |
| Linux | 可执行文件 → `lumen-<ver>-linux-x64.tar.gz` | AppImage/Flatpak、MIME 关联 |

骨架阶段只产出可运行压缩包，安装器与签名在 v0.1.1 补齐；发布流程的「制品命名 + 校验和」先固定下来，避免后续改名导致下载链接失效。

### 12.5 门禁规则（与 CONTRIBUTING 对应）

- `main` 分支保护：要求 CI 全绿 + 至少 1 次 review；
- 禁止直接 push `main`；所有改动走 PR；
- 依赖变更需附 `cargo deny` 结果说明；
- 安全相关改动（`safety.rs`、`extract.rs`）必须有新增测试。

---

## 13. 已知限制与后续里程碑

| # | 限制 | 影响 | 计划 |
| --- | --- | --- | --- |
| 1 | 解压提交阶段无法整体回滚 | 极端磁盘写满时可能留下部分文件 | v0.2 提交日志 |
| 2 | TAR 家族读单条目 O(n) | 超大 TAR 解压偏慢 | v0.2 目录索引 |
| 3 | 修改时间未做时区换算 | ZIP 显示打包时记录的墙上时间；TAR/7Z 显示 UTC | v0.2 接本地时区（`time` 或平台 API） |
| 4 | 图标视图一次性渲染全部条目 | 单目录上万项时滚动不如列表流畅（QA 已确认 v0.1-beta 不修，列表视图仍是虚拟滚动） | **v0.1.1 虚拟化网格** |
| 5 | 文件选择为应用内面板（路径 + 候选） | 没有系统原生对话框，也没有拖放 | v0.2 接 `rfd`/portal，拖放再做 |
| 6 | RAR/ISO 未支持 | 格式覆盖少两类 | v0.2（先系统工具，再评估库） |
| 7 | GPUI 0.3 API 仍在演进 | 升级需回归布局与交互 | 每次升级走 ADR-0002 复审 |
| 8 | 文本输入按 key_event 处理 | 中文等 IME 组合输入不完整 | v0.2 接 `EntityInputHandler` |
| 9 | 设置页未实现 | 只有创建/解压面板内的选项 | v0.1.1 六页设置（规格 UI-03） |

### 13.1 安全审计（v0.1-beta）后的硬上限

安全审计报告 `lumen-v0.1-beta-security-audit.md` 的阻塞项已修复，实现侧新增了下列**固定上限**；
它们是有意为之的行为边界，调整时需要同步更新本文与错误码文案：

| 上限 | 值 | 错误码 | 位置 |
| --- | --- | --- | --- |
| 打开时条目数 | 100,000（含隐式目录） | `OPEN-06` | `archive.rs::MAX_OPEN_ENTRIES` |
| 打开时路径层级 | 64 层 | `OPEN-06` | `archive.rs::MAX_ENTRY_DEPTH` |
| `.tar.xz` 物化输出 | `clamp(压缩包 × 50, 16 MiB, 8 GiB)` | `OPEN-06` | `formats/tar.rs::xz_output_limit` |
| `.tar.xz` 单块解码内存 | 256 MiB（字典 + 解码器开销） | `OPEN-06` | `formats/tar.rs::MAX_XZ_DECODER_KB` |
| 解压输出总量 | `min(压缩包 × 200, 32 GiB)`（分母下限 1 MiB） | `EX-08` | `extract.rs::ExtractOptions::total_limit` |
| 单条解压输出 | 8 GiB | `EX-08` | `extract.rs::MAX_ENTRY_OUTPUT` |
| 7Z 头部元数据内存 | 256 MiB | `OPEN-06` | `formats/sevenz.rs::MAX_MEMORY_KB` |
| 崩溃残留清理 | 超过 24 小时 | — | `cleanup.rs` |

配套行为：

- 打开与服务端解压**都在后台线程**执行（`root.rs::open_path_in_background`、`start_extract_job`），不再阻塞 UI；
- `.tar.xz` / `.xz` 用 `lzma-rust2` 的 `XzReader` **流式解码**：边解边写、边写边计数，
  超限在解出上限的那一刻停止，内存与压缩包展开大小无关（复验：91 KB → 600 MB 样本
  VmHWM 5.1 MB / 0.45 s（debug），3.0 MB / 0.13 s（release）；修复前 1.23 GB / 11.4 s）；
- `.tar.xz` 物化文件写入**系统临时目录**（`lumen-tarxz-*`），压缩包所在目录即使是只读也能打开；
- 解压面板在超过上限或膨胀比 > 100 时给出**解压前提示**，超限时执行层直接拒绝且不产生任何写入；
- 解压过程中单条写入即可取消（100 ms 级响应），取消按 `TASK-01` 收尾并清理暂存；
- `Replace` 改为同盘原子替换（Windows 退化为「备份 → 换名 → 删备份」，失败回滚）；
- `ensure_implicit_dirs` 由 O(n²) 改为线性（每个条目只拼一次前缀）。

仍留在后续版本的项：解压权限位保留（LS-12）、重复 ZIP 条目显式提示（LS-11）、
bidi/控制字符显示转义（LS-14）、许可证与 SBOM 合规（LS-15）。

### 13.2 QA 验收（v0.1-beta）后的交互与预览

| 项 | 结论 | 实现位置 |
| --- | --- | --- |
| 创建面板鼠标切换输入框 | 输入框在 `mouse_down` 即取焦点（`on_click` 要等 mouse up，易被拖动打断）；点击/拖拽按真实字形命中定位光标 | `input.rs::TextInput` |
| 面板内 Enter 提交 | Enter/Space/Tab 不由输入组件消费，冒泡到根视图 `on_root_key` 按状态分派（提交 / 取消 / 切换字段） | `root.rs::on_root_key`、`input.rs` |
| 关闭面板后快捷键失效 | 无面板时 render 把焦点收回根视图 | `root.rs::render` |
| 文本输入（v0.1.0-beta.2 后重构） | 唯一输入实体 `input.rs::TextInput`：实现 GPUI `EntityInputHandler`，`StyledText` 画选区/组字下划线，`shape_line` 算光标与滚动，密码不可复制 | `input.rs`、`root.rs::text_input` |
| 输入长度上限（LS-B3-03） | `MAX_INPUT_CHARS = 4096`，`insert` / `replace_utf16` / `set_text` 一律按字符截断，避免粘贴超长内容后逐键 O(n) 与每帧整串 shaping | `input.rs::TextModel` |
| 密码明文生命周期（LS-B3-02） | 事件不携带文本、订阅方读实体；组件在失焦/面板关闭/提交/替换/析构时封存并清零（封存后只按表单长度画圆点）；表单副本由 `mem::take` + `Drop` 清零 | `input.rs::{seal_secret,wipe}`、`root.rs::seal_secret_inputs`、`state.rs::PasswordForm` |
| 密码确认走后台（LS-B3-01） | `confirm_password` 用 `cx.spawn` + `background_executor` 调 `Archive::open_with`，结果交给 `apply_password_result` 收尾，并记「开始用密码打开压缩包」 | `root.rs::confirm_password`、`state.rs::apply_password_result` |
| 任务面板/Toast 遮挡确认按钮 | 面板或预览打开时不绘制 `deferred` 的任务面板与提示条 | `root.rs::render` |
| 图片预览（BR-08） | 空格预览 PNG/JPEG/GIF/WebP/BMP/ICO/TIFF/SVG：读出条目字节交给 GPUI 图片管线，单张上限 32 MiB；HEIC/AVIF 等解码不了的格式给出「解压后打开」提示 | `state.rs::PreviewState::image_bytes`、`root.rs::{load_preview,preview_image_source}` |
| 保存位置与「清理 macOS 辅助文件」 | `CreateForm::to_options` 显式透传全部表单字段 | `state.rs` |
| 重复/重叠来源 | 创建前按条目名去重，不再让底层以 `InvalidArchive` 失败 | `create.rs` |
| AES-256 ZIP | `zip` 打开 `aes-crypto`（纯 Rust 的 aes/hmac/pbkdf2/sha1） | 根 `Cargo.toml` |
| 依赖许可证门禁 | `deny.toml` 允许 `NCSA`（rav1e ← image/avif ← gpui 的 AND 表达式）与 `0BSD`/`MIT-0` | `deny.toml` |
| 包级「大小」口径（QA-019） | `ArchiveInfo.file_size` 记录压缩包文件体积，「解压后」单列显示内容总量 | `archive.rs`、`root.rs::inspector_archive` |
| 新建包权限（QA-021） | 临时文件按 0666 创建，由内核按 umask 收敛（常见 0644），不再固定 0600 | `create.rs::temp_archive_builder` |
| 图片解码日志噪音（QA-022） | 默认过滤器关闭 `gpui::asset_cache` / `gpui::assets` 目标，预览仍正常 | `lumen-app/src/main.rs::init_tracing` |
| 解压面板高度跳动（QA-023） | 策略说明行固定 16px 占位，切换策略不再改变面板高度 | `root.rs::extract_sheet` |
| 发布工程 | 版本 `0.1.0-beta`、`LICENSE` / `LICENSE-MIT` / `LICENSE-APACHE`、`CHANGELOG.md`、发布说明 | 仓库根、`docs/release-notes-v0.1.0-beta.md` |

---

## 14. 验证记录

> 记录本次骨架在交付环境中的实际验证结果；仓库恢复后 CI 会持续复验。

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | ✅ 通过 |
| 静态检查 | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 0 warning |
| 单元/集成测试 | `cargo test --workspace --all-targets --locked` | ✅ 221 通过（QA 验收 66 条 + 安全复验回归；其中 QA 补丁 0006 后基线为 218） |
| 依赖门禁 | `cargo deny --all-features check`（cargo-deny 0.22.3） | ✅ advisories / bans / licenses / sources 全绿（含 rav1e 的 NCSA） |
| 调试构建 | `cargo build -p lumen --locked` | ✅ 产出可执行文件（`0.1.0-beta`） |
| 发布构建 | `cargo build --workspace --release` | ✅ 通过 |
| 安全 PoC 复核 | 审计样本 `pocs/*`（见交付报告） | ✅ LS-01/02/03 已阻断；`tar-xz-block-600m.tar.xz`（91,648 B → 600 MiB）打开被 `OPEN-06` 拒绝，VmHWM 5.1 MB / 0.45 s（debug）、3.0 MB / 0.13 s（release） |
| X11 冒烟运行 | `DISPLAY=:99 lumen pack.zip`（Xvfb + lavapipe） | ✅ 窗口正常显示；打开/浏览/解压/创建/预览按预期工作 |

> `gpui_platform` 必须显式开启 `x11` 后端（见 `Cargo.toml`）：不开启时进程会以 headless 模式启动，
> 表现为「进程活着但没有窗口」，这个问题在 0.3.0 的默认 feature 里不会自行修正。
| 三平台矩阵 | GitHub Actions `ci.yml` | 仓库恢复后首次 push 触发 |

### 本次执行环境

- Linux x86_64、headless（无 X11/Wayland 显示），Rust stable 1.100.1；
- 容器内没有系统 C 工具链与 `pkg-config` 开发包，为完成 GPUI 依赖的 C 构建与链接，临时用 `zig cc` 充当 `CC/CXX/AR/linker`（仅限本机验证，不进入仓库，也不影响 CI：CI 使用 runner 原生工具链并安装 Linux 图形库）；
- 交付的工程骨架本身不依赖任何本地工具链技巧，`rust-toolchain.toml` 只声明 stable + rustfmt + clippy。

CI 首次运行后请把矩阵结论回填到本节。
