# 参与 Lumen 开发

本文是提交代码的**唯一流程说明**。与 `docs/adr/` 冲突时，以 ADR 为准并提 PR 修正本文。

## 1. 环境准备

| 平台 | 依赖 |
| --- | --- |
| 三平台 | Rust stable（`rust-toolchain.toml` 已声明），`rustfmt`、`clippy` |
| Linux | `libasound2-dev libfontconfig1-dev libfreetype6-dev libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev libssl-dev pkg-config` |
| macOS | Xcode Command Line Tools |
| Windows | MSVC 工具链（Rust 安装器默认选项） |

```bash
cargo build            # 构建全部 crate
cargo test --workspace # 跑单测 + 集成测试
cargo run -p lumen -- 照片集.zip
```

## 2. 分支模型

- `main` 受保护：只接受 PR，必须 CI 全绿 + 至少 1 次 review；
- 分支命名：`feat/<scope>-<一句话>`、`fix/<scope>-<一句话>`、`docs/<主题>`、`chore/<主题>`；
  - scope 取值：`core`、`archive`、`platform`、`ui`、`app`、`ci`、`docs`；
  - 示例：`feat/archive-zip64-read`、`fix/core-path-traversal`；
- 分支生命周期短：合并后删除，避免长期分支积累冲突。

## 3. 提交规范

采用 Conventional Commits：

```
<type>(<scope>): <一句话说明>

<可选：为什么这么做，以及取舍>
<可选：影响面 / 迁移提示>
```

- `type`：`feat`、`fix`、`refactor`、`perf`、`test`、`docs`、`build`、`ci`、`chore`；
- `scope` 与分支命名一致；
- 一条提交只做一件事；格式化与逻辑改动分开提交；
- 不提交 `target/`、依赖缓存、密钥、个人路径、测试生成的压缩包；
- 提交信息用中文写清楚「为什么」，代码本身负责「是什么」。

示例：

```
fix(core): 拒绝以空格结尾的 ZIP 条目名

Windows 会把 "a.txt " 静默截断为 "a.txt"，与压缩包内声明不一致，
可能导致覆盖同名文件。改为在 sanitize 阶段直接拒绝并返回 EX-03。
```

## 4. PR 规范

- 标题与提交信息同格式；
- 描述必须包含：背景（为什么）、改动（做了什么）、验证（跑了什么命令/覆盖了哪些平台）、风险（已知限制）；
- 单个 PR 建议 ≤ 400 行有效改动；超出时拆分，并说明拆分顺序；
- 涉及以下目录必须附带测试：`crates/lumen-core/src/safety.rs`、`crates/lumen-archive/src/{extract,create}.rs`；
- 依赖变更需说明：用途、许可证、是否引入 C 构建、替代方案（见第 6 节）。

## 5. CI 门禁（与本地等价命令）

| 门禁 | 本地命令 |
| --- | --- |
| 格式 | `cargo fmt --all -- --check` |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` |
| 测试 | `cargo test --workspace --all-targets` |
| 构建 | `cargo build --workspace --release` |
| 许可证/公告 | `cargo deny check`（需先 `cargo install cargo-deny`） |

约定：

- CI 红 = 不能合并；不要用「下个 PR 再修」的方式绕过；
- 平台差异导致的失败，以 CI 结果为准，并在 PR 里贴出失败日志摘要；
- 禁止 force-push `main`，禁止跳过 hooks（`--no-verify`）。

## 6. 依赖准入

新增依赖必须满足（详见 ADR-0003）：

1. 许可证在 `deny.toml` 白名单内；
2. 三平台可直接构建，不要求用户安装 C 工具链；
3. 无未豁免的安全公告；
4. 在 PR 描述中给出：用途、维护状态、为什么不用标准库/现有依赖。

不要在子 crate 里写死版本号，统一加到 `[workspace.dependencies]`。

## 7. 代码规范

- **分层**：遵守 ADR-0001 的依赖方向；`lumen-ui` 不得直接调用 `zip`、`std::fs` 之外的底层库；
- **错误**：对外只返回 `LumenError`；禁止把第三方错误类型泄漏到 UI；`detail` 不能包含密码；
- **panic**：生产代码不使用 `unwrap`/`expect`（测试可以使用）；确实不可恢复时用 `debug_assert!` 并在文档说明；
- **平台分支**：只在 `lumen-platform` 内写 `cfg`；
- **文案**：动词开头、无感叹号、说明「发生了什么 + 为什么 + 下一步」；
- **注释**：解释「为什么」与约束，不复述代码；公开 API 用 `///`；
- **格式化**：`rustfmt.toml` 已固定，禁止在 PR 中手工调整无关格式。

## 8. 版本与发布

- 版本遵循 SemVer；v0.x 阶段允许破坏性变更，但需在 release notes 标注；
- 发布由 `v*` 标签触发 `release.yml`，先出 draft release，人工检查产物与校验和后再发布；
- 每次发布更新 `docs/architecture.md` 的「验证记录」与相关 ADR 状态。

## 9. Issue 与安全

- Issue 模板要素：复现步骤、期望/实际、平台与版本、涉及的压缩包格式；
- 错误提示中带 `OPEN-*`/`EX-*`/`CP-*` 码时，请一并贴出，便于定位；
- 安全问题（路径穿越、密码泄漏、恶意压缩包）不要开公开 Issue，先私下同步团队助理与架构师。
