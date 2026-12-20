# CI 分层与质量门禁

本文说明 Lumen 的 CI 结构、每层的目的与耗时、门槛怎么调，以及哪些是「已知边界」。
E2E 的用例与判据见 [e2e.md](./e2e.md)。

- 工作流：[`ci.yml`](../.github/workflows/ci.yml)、[`e2e.yml`](../.github/workflows/e2e.yml)（可复用）、
  [`e2e-smoke.yml`](../.github/workflows/e2e-smoke.yml)、[`e2e-full.yml`](../.github/workflows/e2e-full.yml)、
  [`release.yml`](../.github/workflows/release.yml)
- 共享动作：[`.github/actions/linux-gui-deps`](../.github/actions/linux-gui-deps/action.yml)

## 1. 四层与触发矩阵

| 层 | 内容 | 触发 | 目标 |
| --- | --- | --- | --- |
| L1 快速门禁 | `fmt`、`deny`、`audit` | 每个 PR / push main / tag | 1–3 分钟内给出第一条结论 |
| L2 编译门禁 | `clippy -D warnings`、`test`（含属性测试）、`build --release`、`docs`、`msrv` | 每个 PR / push main / tag | 保证「能编译、能测、能出文档」 |
| L3 性能与资源 | `perf`（7Z 峰值内存、tar.xz、1500/10000 条目） | 每个 PR / push main / tag（Linux 单平台） | 阈值型回归，超限即红 |
| L4 GUI E2E | `smoke`（PR）/ `full`（每日、手动、tag 前） | 见下表 | 真实键鼠的端到端验收 |
| 基线 | `coverage`（cargo-llvm-cov） | push main / tag | 记录覆盖率基线，暂不设门槛 |

### 触发矩阵（避免同一份代码跑两遍）

| 事件 | ci.yml | e2e-smoke | e2e-full |
| --- | --- | --- | --- |
| PR / merge_group | ✅ | ✅（9 个用例） | — |
| push main | ✅（含 coverage） | — | — |
| 每日 03:00 UTC | — | — | ✅（27 个用例） |
| 手动 dispatch | — | — | ✅（可选 smoke 复跑） |
| push tag `v*` | ✅（含 coverage） | — | ✅（发布前门禁） |

- `ci.yml` 的 `push` 只监听 `main` 与 tag：功能分支由 `pull_request` 触发，
  不会「push 一次 + PR 一次」重复消耗 runner。
- 每个 workflow 都有并发组 + `cancel-in-progress`：同一分支的新提交会取消旧运行。
- 缓存统一走 `Swatinem/rust-cache`，`shared-key` 按平台/用途分隔，
  并且 **只有 main 与 tag 写回缓存**（`save-if`）：PR 只读，避免几十个 PR 互相覆盖。

## 2. 各 job 的职责与耗时

耗时是 2026-12-20 在本机（Linux x86_64，5 vCPU / 9 GB，release、依赖已下载）实测的**构建/执行**时间，
以及据此对 GitHub 托管 runner 的估算。CI 真实耗时取决于缓存命中率，第一次运行会明显更久。

| job | 平台 | 本机实测 | CI 估算（热缓存） | 说明 |
| --- | --- | --- | --- | --- |
| `fmt` | ubuntu | 3s | 20–40s | 不需要依赖，最快给结论 |
| `deny` | ubuntu | 20s | 40–70s | 固定 `cargo-deny@0.22.3`，避免上游行为漂移 |
| `audit` | ubuntu | 25s | 40–80s | RUSTSEC 公告（第二道独立信号） |
| `clippy` | 三平台 | 1m10s（增量） | 3–6 min | `--all-targets -D warnings` |
| `test` | 三平台 | 1m30s | 4–8 min | 含两个 proptest 套件与 perf 之外的集成测试 |
| `build` | 三平台 | 5m20s（冷） | 4–9 min | release |
| `docs` | ubuntu | 40s | 2–4 min | `RUSTDOCFLAGS=-D warnings` |
| `msrv` | ubuntu | 3m（冷） | 3–6 min | 固定 1.100.0，见第 6 节 |
| `perf` | ubuntu | 5m20s | 6–9 min | 512 MiB 7z 创建本机 311.7s，是这条 job 的主要成本 |
| `coverage` | ubuntu | 2m | 6–10 min | 只在 main/tag 跑，不阻塞 PR |
| `e2e smoke` | 三平台 | 见 e2e.md | 5–8 min/平台 | 9 个核心用例 + 构建 |
| `e2e full` | 三平台 | 371s（本地 27 用例） | 8–13 min/平台 | 27 个用例 |

### 成本控制

- Linux 构建依赖集中到 `.github/actions/linux-gui-deps`，`ci.yml` 与 `e2e.yml` 共用一份 apt 列表，
  不会出现「两处漂移、有一处少装库」。
- 覆盖率只在 main/tag 采集：PR 上再跑一遍全量测试的收益低，成本翻倍。
- perf 的 512 MiB 用例只在 Linux 跑（原因见第 5 节），不占 macOS/Windows 的高价分钟数。
- PR 冒烟集只跑 9 个用例；全量集交给每日定时，失败也不阻塞单个 PR 的合并节奏。

## 3. 门槛与失败示例

| 层 | 门槛 | 人为造一次失败的方式 |
| --- | --- | --- |
| `fmt` | `cargo fmt --all -- --check` 无差异 | 随便改一处缩进 |
| `clippy` | `-D warnings` | 引入一个 `unused_variables` |
| `test` | 全部测试通过（含属性测试） | 见下方属性测试/性能示例 |
| `docs` | 文档零警告 | 给公开函数写一句坏的 intra-doc link |
| `deny` | licenses / advisories / bans / sources 全绿 | 加一个 GPL 依赖 |
| `audit` | 无 RUSTSEC 告警 | 引入有公告的旧版本 |
| `perf` | 见第 5 节阈值 | 把 `MAX_PEAK_RSS_KIB` 临时改小到 64 MiB |
| `e2e smoke` | 9 个用例全 PASS + 录像 ffprobe 通过 | 见第 4 节录像门禁 |

本轮已在本地验证过「失败真的会红」的两次实验（见第 7 节）：属性测试的反例与性能阈值。

## 4. 属性测试与 E2E 的门禁口径

- 属性测试（`proptest`）在 `cargo test --workspace --all-targets` 里，属于 L2 门禁：

  | 文件 | 覆盖 | case 数 |
  | --- | --- | --- |
  | `crates/lumen-core/tests/prop_paths.rs` | 路径穿越、`.`/`..`、盘符、UNC、控制字符、保留名、幂等 | 256/属性 |
  | `crates/lumen-ui/tests/prop_text_model.rs` | UTF-16 区间、代理对、marked range、4096 上限、编辑序列自洽 | 256/属性 |
  | `crates/lumen-archive/tests/prop_archive.rs` | 条目归一化、摘要一致、隐式目录、解压不越界 | 128/属性（I/O 型） |

- GUI E2E 必须满足 artifact 规范才会绿：`report/e2e-report.json` + `.md`、`video/*.mp4`（ffprobe 有视频流
  且时长 > 0）、关键步骤截图、应用日志、样本。录像不可用时 `run_e2e.py` 以非零退出并写
  `report/VIDEO-INVALID.md`。
- 冒烟集有 8 分钟预算：执行超过 480s 打 warning，超过 720s 直接失败。
- 失败一律让 CI 变红；macOS 拿不到 TCC 权限是唯一允许的 `RESTRICTED` 分支（写报告，不伪装成功）。

## 5. 性能与资源阈值怎么调

用例在 `crates/lumen-archive/tests/perf_regression.rs`（新增）与 `perf_smoke.rs`（既有）。

| 指标 | 常量 | 当前值 | 本机实测 | 依据 |
| --- | --- | --- | --- | --- |
| 7Z 创建 512 MiB 峰值 RSS | `MAX_PEAK_RSS_KIB` | 384 MiB | 187 MiB | 阻塞式写入的预算上限（PC-01） |
| tar.xz 打开峰值 RSS | `TAR_XZ_MAX_PEAK_MIB` | 128 MiB | 4.5 MiB | 防「整包读进内存」 |
| tar.xz 打开耗时 | `TAR_XZ_MAX_SECONDS` | 5s | 0.45s | 超过 5s 用户会认为没反应 |
| 1500 条目打开耗时 | `OPEN_1500_MAX_SECONDS` | 3s | 0.008s | 双击后不应空白 |
| 10000 条目打开耗时 | `OPEN_10000_MAX_SECONDS` | 8s | 0.014s | 接近 `MAX_OPEN_ENTRIES` 的预算 |

- **只在 Linux 跑**：峰值内存取自 `/proc/self/status` 的 `VmHWM`；macOS/Windows runner 的单核性能与
  内存压力差异会让耗时阈值变成噪音。非 Linux 上执行会打印跳过原因，`ci.yml` 的 `perf` job 固定
  `ubuntu-latest`，不会走到那条分支。
- **峰值内存口径**：先写 `/proc/self/clear_refs = 5` 重置 `VmHWM`，再测「打开阶段」的峰值；
  内核不允许重置时退回「前后基线差」。
- **调阈值**：改常量 → 本地跑
  `cargo test --release -p lumen-archive --test perf_regression --locked -- --ignored --nocapture`
  → 在 PR 描述里贴实测值。放宽阈值必须写理由（例如新增了固实块）；
  收紧到接近实测值时，要先在 CI 上观察 3 次以上波动。
- 失败信息会带上实测值，例如：
  `1500 条目 打开耗时 3.412s 超过阈值 3.0s（实测值见上一行，PC-R3）`。

## 6. MSRV

`Cargo.toml` 里声明的是 `rust-version = "1.85"`，但依赖链的实际下限早已抬高：
`zip 9.9` 需要 1.89、`sevenz-rust2 0.28` 需要 1.93、`oo7 0.7.3` 需要 1.95，
`gpui-macros 0.3.0` 还用了 1.100 前后才稳定的 std 能力（1.95 上编译失败）。

因此 `msrv` job **固定 1.100.0**（已验证可编译整个 workspace + 全部测试目标），并在 job summary 里
打印 `Cargo.toml` 的声明值；两者不一致时打 warning。这是有意为之：

- 门禁必须有意义：用一个「声明了但根本编不过」的版本做门禁只会天天红；
- 不改产品元数据：`rust-version` 的修正属于产品承诺，留给下一个版本列车（0.3.0）连同发布说明一起改。

## 7. 本轮「人为造失败」验证记录

| 实验 | 做法 | 结果 |
| --- | --- | --- |
| 属性测试能抓到真问题 | `prop_archive` 初期未过滤「文件/目录同名」样本 | 反例 `["dir/a", "dir"]` 被自动收缩出来，测试红，并留下 `.proptest-regressions` |
| 性能阈值能红 | 把 `OPEN_1500_MAX_SECONDS` 临时改成 `0.0001` | `1500 条目 打开耗时 0.008s 超过阈值 0.0s`，job 失败并打印实测值 |
| 录像门禁能红 | 用 `--artifacts` 指向一个删掉 `video/` 的目录再跑（或用 `--no-video` 后手工删） | 写 `report/VIDEO-INVALID.md` 并以退出码 1 结束 |

## 8. 已知边界（测试口径，不是放水）

这些是「畸形输入下的产品现状」，测试**显式记录**而不是用断言锁死；修复后应当收紧：

| 现象 | 现状 | 复现 | 建议 |
| --- | --- | --- | --- |
| 条目既是文件又是目录（`dir` 与 `dir/a` 同时存在） | 被挡住的那个条目以 `AppInternal`（“无法创建临时文件”）失败 | ZIP 里同时写 `dir/a` 与 `dir` | 返回 `EX-04` 之类的明确错误码 |
| 条目名以 `.` 段结尾（`CON/.`） | 归一化成 `CON`，与隐含目录同名，报 `AppInternal` | ZIP 里写 `CON/.` | 打开阶段就按 `EX-03` 拒绝 |
| 删除操作不清 IME 组字范围 | `delete_backward/forward/word_*` 删掉字符后 `marked` 仍保留旧范围（可能越界） | `prop_text_model` 的 `codes=[9,1]` 序列 | 删除成功后 `marked = None` |
| 盘符检查只看整串前缀 | `./C:` 被接受（归一化成 `C:`），但 `C:` 再校验会被判成绝对路径；Linux 上 `C:` 本来只是普通文件名 | `sanitize("./C:")` 为 `Ok`，`sanitize("C:")` 为 `Err` | 盘符判定改成只看首段，且仅在 Windows 生效 |

`prop_archive` 用 `coherent()` 过滤前两类自相矛盾的样本，`prop_text_model` 暂不校验删除后的
`marked` 边界，`prop_paths` 的幂等属性排除「首段形如盘符」的形状——三处都写了显式注释与缺陷说明，
等产品修复后再收紧。
