# ADR-0006：CI 三平台矩阵与门禁

- 日期：2026-12-17
- 状态：已接受

## 背景

团队要求「CI 必须持续全绿」，且成员都可以直接提交与合并。桌面应用的坑集中在平台差异：GPUI 的系统依赖、路径分隔符、Windows 非法文件名、macOS 的 `.app` 打包。

## 决策

### 工作流拆分

| Job | 平台 | 目的 |
| --- | --- | --- |
| `fmt` | ubuntu | 唯一格式来源，避免三平台互相覆盖 |
| `clippy` | 三平台 | 平台相关 `cfg` 分支也要过 lint |
| `test` | 三平台 | 路径/编码/文件系统行为一致 |
| `build` | 三平台 | 保证可发布，避免「测试过了但链接失败」 |
| `deny` | ubuntu | 许可证与安全公告门禁 |

### 关键细节

- **工具链**：`rust-toolchain.toml` 声明 `stable` + `rustfmt`/`clippy`；CI 用 `dtolnay/rust-toolchain@stable`，与本机一致。
- **缓存**：`Swatinem/rust-cache@v2`，`shared-key: lumen`；key 含 `runner.os` 与 `Cargo.lock` 哈希。
- **Linux 依赖**：GPUI 需要 X11/Wayland/xkbcommon/fontconfig/vulkan 开发库；在 `clippy`/`test`/`build` 前 `apt-get install`，详见 `ci.yml` 的 `Install Linux deps`。
- **clippy 门禁**：`--workspace --all-targets -- -D warnings`，测试代码也不放过。
- **并发**：`concurrency.group = ci-${{ github.ref }}`，`cancel-in-progress: true`。
- **超时**：每个 job `timeout-minutes: 30`，防止 GPUI 编译卡死占资源。

### 发布

`release.yml` 由 `v*` 标签触发，产出三平台压缩包并附 SHA256；安装器、签名、公证在 v0.1.1 补齐。

## 后果

- 正面：平台相关回归在 PR 阶段暴露；缓存命中时全矩阵约数分钟。
- 负面：首次构建 GPUI 较慢；Linux 依赖列表需要随 GPUI 升级维护。
- 风险：GitHub Actions 的 macOS/Windows runner 版本更新可能改变链接器行为，出现「本地绿、CI 红」时以 CI 为准并记录到 issue。

## 替代方案

| 方案 | 为什么不选 |
| --- | --- |
| 只在 ubuntu 跑 | Windows 路径与非法字符、macOS 链接问题会漏到用户 |
| 自建 runner | 团队规模小，维护成本高 |
| 不跑 clippy 只跑 test | 大量可维护性问题会堆积 |

## 复审触发条件

- 构建时间超过 20 分钟；
- 需要 nightly 特性（如 GPUI 新 API）；
- 引入需要额外系统依赖的 crate（音频、GPU 计算）。

## 更新（2026-12-20，v0.2.0 之后的 CI 分层）

ADR 原文保留作为当时的决策记录；实际实现已按「分层 + 去重 + 阈值」演进，
完整说明见 [docs/ci.md](../ci.md)：

- 新增 `docs`（`cargo doc -D warnings`）、`msrv`（固定 1.100.0）、`audit`（RUSTSEC）、
  `coverage`（cargo-llvm-cov 基线，仅 main/tag）、`perf`（7Z 峰值内存 / tar.xz / 1500+10000 条目阈值）；
- E2E 拆成 `e2e-smoke`（PR，9 个用例）与 `e2e-full`（每日 / 手动 / tag），
  共用 `.github/workflows/e2e.yml` 这一份可复用实现；
- `push` 只监听 `main` 与 tag，避免与 `pull_request` 重复跑；缓存改为按平台/用途分隔的
  `shared-key`，且只有 main/tag 写回；
- Linux 依赖抽成 `.github/actions/linux-gui-deps` 复合动作，`ci.yml` 与 `e2e.yml` 共用；
- 超时按 job 实际成本重设（快速门禁 10–15 分钟、重活 45 分钟、E2E 冒烟 20 / 全量 75 分钟）。
