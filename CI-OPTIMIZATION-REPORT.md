# Lumen CI 全链路分层优化报告

- 仓库：Quality-Project-Creator/Lumen，基线 `main` = v0.2.0（`1ef156e`）
- 日期：2026-12-20
- 范围：只改仓库文件（workflow / 测试 / 少量 dev-dependency / 文档），未推送、未合并、未打 tag
- 验证环境：Linux x86_64，5 vCPU / 9 GB，Debian 13，rustc 1.100.1，Xvfb 1920×1080 + openbox + lavapipe

## 1. 结论

| 验收项 | 结果 |
| --- | --- |
| PR 冒烟集 8 分钟内出结论 | ✅ 本地 9 个用例执行 **88.46s**；预算 480s（>720s 直接失败），热缓存 job 预计 5–8 分钟 |
| 全量集保留全部既有用例与录像 | ✅ `full` 仍是 27 个用例，脚本/判据/artifact 规范零删减，新增 ffprobe 硬门禁 |
| 属性测试进 CI 且能真实失败 | ✅ 3 个 proptest 套件进 `cargo test`（10 + 9 + 3 个属性），已现场造红并恢复 |
| 性能回归进 CI 且能真实失败 | ✅ `perf` job 4 个阈值用例；已现场把阈值调小造红，错误信息带实测值 |
| 覆盖率与 audit 有输出 | ✅ `coverage` 写 job summary + lcov artifact；`audit` 独立 job；`deny` 仍绿 |
| 不改产品行为、不降低断言 | ✅ 未改 `crates/*/src` 一行；既有断言全部保留；新发现的 4 个边界以「已知边界 + 缺陷」记录，未放宽任何安全断言 |

## 2. 改动清单

| 文件 | 类型 | 说明 |
| --- | --- | --- |
| `.github/workflows/ci.yml` | 重写 | 分层：fmt/deny/audit（快） + clippy/test/build/docs/msrv（编译） + perf + coverage；push 只监听 main/tag，去重；缓存 `save-if` 只在 main/tag 写回 |
| `.github/workflows/e2e.yml` | 重写为 `workflow_call` | **唯一实现**：三平台矩阵、构建、运行时依赖、`--suite` 透传、artifact、job summary、冒烟时间预算 |
| `.github/workflows/e2e-smoke.yml` | 新增 | PR / merge_group → `suite=smoke` |
| `.github/workflows/e2e-full.yml` | 新增 | 每日 03:00 UTC / `workflow_dispatch` / tag `v*` → `suite=full` |
| `.github/actions/linux-gui-deps/action.yml` | 新增 | Linux 构建依赖 + 可选 E2E 运行时依赖的复合动作，ci 与 e2e 共用 |
| `tests/e2e/run_e2e.py` | 修改 | 新增 `--suite smoke|full`（按 `smoke` 标签选择）、`probe_video()` + 录像硬门禁（`VIDEO-INVALID.md` + 退出码 1）、报告增加 `suite` / `video_check` 字段 |
| `crates/lumen-core/tests/prop_paths.rs` | 新增 | 路径穿越/`.`/`..`/盘符/UNC/控制字符/保留名/幂等，256 case/属性 |
| `crates/lumen-ui/tests/prop_text_model.rs` | 新增 | UTF-16 区间、代理对、marked range、4096 上限、随机编辑序列，256 case/属性 |
| `crates/lumen-archive/tests/prop_archive.rs` | 新增 | 条目归一化/摘要一致/隐式目录/解压不越界，128 case/属性（I/O 型） |
| `crates/lumen-archive/tests/perf_regression.rs` | 新增 | tar.xz 打开峰值 RSS + 耗时、1500/10000 条目打开耗时（阈值 + 实测值打印） |
| `Cargo.toml`、三个 crate 的 `Cargo.toml`、`Cargo.lock` | 修改 | 只加一个 dev-dependency：`proptest = "1"`（MIT OR Apache-2.0，deny 已验） |
| `crates/lumen-archive/src/lib.rs`、`cleanup.rs` | 仅注释 | 两处 intra-doc link 指向私有项，`cargo doc -D warnings` 必然红；改成纯文本引用（零行为变化） |
| `docs/ci.md` | 新增 | 分层说明、触发矩阵、各 job 耗时、阈值怎么调、MSRV、失败示例、已知边界 |
| `docs/e2e.md` | 修改 | 新增「用例集拆分 / 如何手动触发全量 / 录像门禁 / 冒烟集实测」；补充 `E2E_SCREEN` 陷阱 |
| `docs/adr/0006-ci-matrix.md` | 修改 | 末尾追加 2026-12-20 的演进说明（ADR 正文保留历史） |

未新增任何产品运行时依赖；`deny.toml` 未改动（proptest 及其传递依赖全在白名单内）。

## 3. 四层落地

### 3.1 E2E 拆分（冒烟 / 全量，共用一套脚本）

- 用例选择的唯一真相：`run_e2e.py` 的 `@case(..., tags=["smoke"])`。冒烟集 9 个：
  `input_component`、`extract_zip`、`extract_7z`、`zipslip`、`corrupt_and_unsupported`、
  `create_zip`、`create_7z`、`verify_archive_ok`、`exit_to_home`。
- 两个入口 `e2e-smoke.yml` / `e2e-full.yml` 都 `uses: ./.github/workflows/e2e.yml`，
  矩阵、构建、依赖、artifact 命名、报告输出只有一份。
- 保留三平台矩阵与真实键鼠（SendInput / XTest / CGEvent），未用 CLI 代替 GUI。
- 新增**录像硬门禁**：`ffprobe` 必须有视频流且时长 > 0，否则写 `report/VIDEO-INVALID.md`
  并以非零退出（此前 `video_error` 只进报告、不影响退出码）。
- 冒烟时间预算：>480s warning，>720s 失败；job 超时按套件区分（20 / 75 分钟）。

### 3.2 属性测试

| 套件 | 关键性质 | 规模 | 本机耗时 |
| --- | --- | --- | --- |
| `prop_paths` | 接受即安全（只在根内、只含普通段）、`..` 整段拒绝、绝对/盘符/UNC 拒绝、控制字符拒绝、幂等、保留名/超长/尾随点空格 | 256/属性 × 10 | 0.25s |
| `prop_text_model` | 字符↔UTF-16 边界互逆、代理对中间偏移吸附、`replace_utf16` 对照参考实现、4096 字符上限、随机编辑后状态自洽、选区两种视图一致 | 256/属性 × 9 | 0.57–1.12s |
| `prop_archive` | 打开不 panic、条目名已归一化、摘要与条目一致、隐式目录补齐、解压不越界（真实路径 `canonicalize` 复核）、全安全输入零失败 | 128/属性 × 3 | 1.17s |

全部通过 `cargo test --workspace --all-targets --locked`，进入 PR 门禁，无额外 CI 步骤。

### 3.3 性能与资源回归

| 用例 | 指标 | 阈值 | 本机实测（release） |
| --- | --- | --- | --- |
| 7Z 创建 512 MiB | 峰值 RSS | ≤ 384 MiB | **187 MiB**，耗时 311.7s |
| tar.xz 打开（400 文件 / 6 MiB，409 条目） | 峰值 RSS | ≤ 128 MiB | **4.5 MiB** |
| tar.xz 打开 | 耗时 | ≤ 5s | **0.45s** |
| 1500 条目 ZIP 打开 | 耗时 | ≤ 3s | **0.008s** |
| 10000 条目 ZIP 打开 | 耗时 | ≤ 8s | **0.014s** |

- 只在 Linux 跑（RSS 取 `/proc/self/status` 的 `VmHWM`，且阈值按 ubuntu-latest 校准）；
  非 Linux 执行时打印跳过原因，CI 的 `perf` job 固定 `ubuntu-latest`。
- 峰值口径：先写 `/proc/self/clear_refs=5` 重置 `VmHWM` 再测，内核不支持时退回基线差。
- 阈值按「用户可感知上限」定，不按实测倍数；失败信息带实测值。

### 3.4 质量门禁与提速

- **覆盖率基线**：`cargo llvm-cov --workspace --lcov`，`summary-only` 进 job summary，
  `lcov.info` + 摘要作为 artifact（30 天）。只在 push main/tag 跑，不设硬门槛。
- **cargo audit**：`cargo-audit@0.21.2` 读 RUSTSEC，与 `deny` 的 advisories 互补。
- **文档构建**：`RUSTDOCFLAGS=-D warnings cargo doc --workspace --no-deps`，rustdoc 作为 artifact。
- **MSRV**：固定 1.100.0 做 `cargo check --workspace --all-targets`；job summary 打印
  `Cargo.toml` 的声明值，不一致时 warning（详见 §6 与 `docs/ci.md`）。
- **缓存与并行**：`Swatinem/rust-cache` 按平台/用途分 `shared-key`，只有 main/tag 写回（`save-if`）；
  Linux 依赖抽成复合动作；`push` 只监听 main/tag，PR 不再双跑；并发组取消旧运行。

## 4. 本地全量验证（逐条）

```text
cargo fmt --all -- --check                                        → FMT_OK
cargo clippy --workspace --all-targets --locked -- -D warnings    → CLIPPY_OK
cargo test --workspace --all-targets --locked                     → 全绿（含 prop_paths 10/10、
                                                                     prop_text_model 9/9、prop_archive 3/3）
cargo build --workspace --release --locked                        → BUILD_OK（冷 5m20s，增量 13.7s）
cargo deny --all-features --locked check                          → advisories/bans/licenses/sources 全 ok
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked → 通过（修掉 2 处私有项 intra-doc link 后）
cargo test --release -p lumen-archive --test perf_smoke \
  --test perf_regression --locked -- --ignored --nocapture        → 4/4 通过，实测值见 §3.3
```

GUI E2E（本地 Linux Xvfb 1920×1080 + openbox + lavapipe，真实 XTest 键鼠）：

```text
python3 tests/e2e/run_e2e.py --exe target/release/lumen --suite smoke --artifacts artifacts/e2e-smoke
用例集：smoke，共 9 个用例
input_component PASS 18.31s   extract_zip PASS 7.13s   extract_7z PASS 6.21s
zipslip PASS ~8.9s            corrupt_and_unsupported PASS 13.97s
create_zip PASS 7.78s         create_7z PASS 8.34s     verify_archive_ok PASS 3.89s
exit_to_home PASS 8.78s
录像校验通过：video/e2e-linux.mp4（h264，87.6s）
汇总：PASS 9 / FAIL 0 / SKIP 0 / RESTRICTED 0（88.46s，退出码 0）
```

产物：`report/e2e-report.{json,md}`、`video/e2e-linux.mp4`（ffprobe 通过）、21 张截图、`logs/lumen.log`、`data/`。

Windows / macOS 的真机结果需要在 CI 上跑（本地无法预演）；脚本与 workflow 未改动这两条路径的判据。

## 5. 三平台预计耗时与成本

以下为「热缓存」估算（依据：本机构建/执行实测 + 既有 v0.2.0 CI 记录）。
GitHub 计费倍率按 Linux 1×、Windows 2×、macOS 10× 估算。

| 运行 | Linux | Windows | macOS | 计费分钟（倍率折算） |
| --- | --- | --- | --- | --- |
| `ci.yml`（PR） | ~12 min（clippy/test/build/perf/docs/msrv/deny/audit） | ~9 min | ~14 min | 12 + 18 + 140 ≈ **170** |
| `ci.yml` + coverage（push main/tag） | +8 min | — | — | **+8** |
| `e2e-smoke`（PR） | ~6 min | ~7 min | ~9 min | 6 + 14 + 90 ≈ **110** |
| `e2e-full`（每日 / tag） | ~11 min | ~12 min | ~17 min | 11 + 24 + 170 ≈ **205** |

- 优化前：同一份 PR 代码在 `push branches: **` 与 `pull_request` 各跑一遍（≈2× ci），
  E2E 也在 PR/push 各跑一次 27 个用例（≈2× 全量，约 400 计费分钟）。
- 优化后：PR 只跑一次 ci + 一次冒烟集，全量挪到每日/手动/tag。
  **PR 路径的计费分钟约降到原来的 40%，且反馈时间从 20+ 分钟降到 8 分钟内。**
- macOS 倍率最高：如果团队觉得 PR 上 macOS 冒烟太贵，可把 `e2e.yml` 的矩阵在
  `suite == 'smoke'` 时限制为 `[windows-latest, ubuntu-latest]`，macOS 交给每日全量
  （`docs/ci.md` 未默认开启，避免降低现有覆盖）。

## 6. 门槛与「真的会红」的证明

| 实验 | 做法 | 输出 | 后续 |
| --- | --- | --- | --- |
| 属性测试红 | 把 `prop_paths::safe_paths_round_trip` 的相等断言临时改成不等 | `Test failed ... minimal failing input: first="a", second="a"` → `test result: FAILED` | 已还原，复跑 10/10 通过 |
| 性能阈值红 | 把 `OPEN_1500_MAX_SECONDS` 临时改成 `0.0001` | `1500 条目 打开：... 耗时 0.002s，阈值 0.0s` + `超过阈值 0.0s（PC-R3）` → FAILED | 已还原为 3.0s |
| 录像门禁红 | 用不匹配的 `E2E_SCREEN`（大于真实屏幕）跑冒烟集 | 9 个用例 PASS，但 `ffmpeg x11grab` 失败 → `report/VIDEO-INVALID.md` + 退出码 1 | 已用正确 `E2E_SCREEN` 复跑，9/9 + ffprobe 通过 |

属性测试在开发过程中还真实抓到两个问题（不是人为造错）：

1. `prop_archive` 收缩出反例 `["dir/a", "dir"]`：文件/目录同名条目 → 产品以 `AppInternal` 失败；
2. `prop_paths` 收缩出反例 `"./C:"`：归一化后变成 `C:`，二次校验被判绝对路径（幂等被破坏）。

两条都按「不改产品行为」的要求记录为已知边界（§8），测试用显式注释 + 生成器过滤处理。

## 7. 仍存在的风险

- **Windows / macOS 真机未在本轮验证**：本地只能跑 Linux Xvfb。新增的 `--suite`、
  `probe_video()` 与 job summary 是纯 Python/YAML 改动，但首次 CI 运行仍需确认：
  Windows 上 `--suite` 透传、`ffprobe` 在 choco 安装的 ffmpeg 中的路径、macOS 的
  `screencapture` 帧合成仍能被 ffprobe 接受。
- **MSRV 声明不一致**：`Cargo.toml` 写 `rust-version = "1.85"`，但依赖链（zip 1.89、
  sevenz-rust2 1.93、oo7 1.95、gpui-macros 需 ~1.100）实际下限是 1.100。CI 已按 1.100 固定并
  在 summary 里 warning；建议随 0.3.0 修正声明值（属产品承诺，本轮未改）。
- **`perf` 的 512 MiB 用例耗时 ~5 分钟**：是 `perf` job 的主要成本。若要进一步省，
  可以把它挪到每日全量，PR 只留 tar.xz/条目数这类亚秒级用例（本轮保持每次 PR 都跑）。
- **属性测试的 case 数**：128–256/属性，本机合计 ~2s。若后续加入更重的生成器，
  需要继续控制在「cargo test 增加 <10s」以内。

## 8. 发现的缺陷（已记录，未在本轮修复）

| # | 现象 | 复现 | 影响 | 建议 |
| --- | --- | --- | --- | --- |
| 1 | 文件/目录同名条目（`dir` 与 `dir/a`）→ `AppInternal`「无法创建临时文件」 | ZIP 同时写 `dir/a` 与 `dir` | 用户看到内部错误码，不是「条目冲突/损坏」 | 返回 `EX-04` 或 `EX-05` |
| 2 | 条目名以 `.` 段结尾（`CON/.`）→ 归一化成 `CON`，与隐含目录同名 → `AppInternal` | ZIP 写 `CON/.` | 同上 | 打开阶段按 `EX-03` 拒绝 |
| 3 | 删除类操作不清 IME `marked` 范围（可能越界） | `prop_text_model` 反例 `codes=[9,1]`（先 set_marked，再 delete_backward） | IME 组字下划线可能引用越界范围 | 删除成功后 `marked = None` |
| 4 | 盘符检查只看整串前缀：`./C:` 被接受、`C:` 被拒绝 | `sanitize("./C:")=Ok("C:")`，`sanitize("C:")=Err(Absolute)` | 幂等被破坏（Linux 上过度保守） | 盘符判定只看首段，且仅 Windows 生效 |

四条都在 `docs/ci.md` 的「已知边界」里有表格记录（含建议），
`prop_archive` / `prop_text_model` / `prop_paths` 三处也写了对应注释；修复后可直接收紧属性。
