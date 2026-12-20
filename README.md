# Lumen

<p align="center">
  <img src="docs/brand/svg/lumen-lockup-horizontal.svg" alt="Lumen" width="260">
</p>

免费、干净、三平台一致的压缩包工作台：打开就能看，选中就能拿，拖出去就能用。

- 平台：Windows / macOS / Linux
- 技术栈：Rust + GPUI
- 原则：不重复造轮子（压缩/解压复用成熟 crate）、本地优先、安全默认、完全免费

> 当前状态：**v0.2.1**（2026-12-20 发布，主题「打包与图标」）。本版把应用图标真正嵌进三平台产物，
> 并新增 Windows NSIS 安装程序、Linux AppImage、macOS dmg；功能与 v0.2.0 一致。
> 变更记录见 [CHANGELOG.md](CHANGELOG.md)，本版发布说明见 [docs/release-notes-v0.2.1.md](docs/release-notes-v0.2.1.md)，
> 打包方式见 [docs/packaging.md](docs/packaging.md)。

## 界面

![Lumen 新建 7Z 面板（v0.2.0 E2E 在 GitHub Actions macOS runner 上的实拍截图，1024×768）](docs/images/ci-e2e-macos.png)

上图是 **v0.2.0 GUI E2E 在 GitHub Actions 的 macOS runner 上截的真实画面（1024×768）**：
用 Quartz 真实键鼠打开「新建压缩包」面板并切到 7Z，能看到格式选择（ZIP / 7Z）、用途预设、
压缩强度、「加密压缩包」与「创建后自检」开关，以及右侧的压缩包概览。

## 快速开始

```bash
# Linux 需要 GPUI 的系统依赖（macOS/Windows 见 CONTRIBUTING.md）
sudo apt-get install -y libasound2-dev libfontconfig1-dev libfreetype6-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libvulkan-dev libssl-dev pkg-config

cargo run -p lumen -- 照片集.zip   # 打开一个压缩包
cargo run -p lumen                # 空窗口
```

## 下载与安装

| 平台 | 安装包（推荐） | 便携版 |
| --- | --- | --- |
| Windows x64 | `lumen-windows-x64-setup-v0.2.1.exe`（NSIS） | `lumen-windows-x64-v0.2.1.zip` |
| macOS（Apple Silicon） | `lumen-macos-v0.2.1.dmg` | `lumen-macos-v0.2.1.tar.gz`（含 `Lumen.app`） |
| Linux x64 | `lumen-linux-x64-v0.2.1.AppImage` | `lumen-linux-x64-v0.2.1.tar.gz` |

- **安装包**会写入系统集成：快捷方式、卸载项；Windows 安装时可选把 Lumen 加入
  `.zip/.7z/.tar` 等文件的「打开方式」（只写 `OpenWithProgids`，不修改默认程序）。
- **便携版**不碰注册表与系统目录：解压即用，Linux `chmod +x` 后直接运行。
- 发布附件里的 `SHA256SUMS.txt` 共 6 行（3 平台 × 安装包/便携版）。macOS 只是 ad-hoc 签名、
  未公证，首次打开需在「隐私与安全性」里放行；Windows 安装包未签名，SmartScreen 可能提示未知发布者。

## 构建

工具链：Rust 1.85+（`rust-toolchain.toml` 固定为 stable + rustfmt/clippy）。

| 平台 | 前置条件 | 构建命令 |
| --- | --- | --- |
| Linux | 上面的 apt 依赖（GPUI 需要 X11/Wayland + Vulkan + fontconfig），`pkg-config`、C 工具链 | `cargo build --release -p lumen --locked` → `target/release/lumen` |
| macOS | Xcode Command Line Tools（`xcode-select --install`） | 同上 → `target/release/lumen` |
| Windows | MSVC Build Tools（含 “Desktop development with C++”） | `cargo build --release -p lumen --locked` → `target\release\lumen.exe` |

三平台 CI 会自动安装依赖并跑 fmt / clippy / test / build；发布产物由 `.github/workflows/release.yml`
在 `v*` tag 上构建：Windows（NSIS 安装程序 + 便携 zip）、Linux（AppImage + 便携 tar.gz）、
macOS（dmg + `.app` 的 tar.gz），每个平台都带可失败的图标/打包断言，最后合并成 6 行 `SHA256SUMS.txt`。
UPX 只压 Windows / Linux 主程序（固定 5.3.1），macOS 不用 UPX；细节与本地复现见
[docs/packaging.md](docs/packaging.md)。

## 已知限制

| 限制 | 影响 | 计划 |
| --- | --- | --- |
| 图标视图未虚拟滚动 | 单目录上万项时滚动不如列表流畅，建议切列表视图 | 后续版本 |
| 「大小」与「解压后」分两行显示（QA-019） | 不承诺与系统文件管理器换算逐字节一致 | 观察反馈 |
| 新建包权限随 umask（QA-021） | umask 比 0022 更严时其他用户不可读 | 可在系统设置调整 |
| 图片预览 | HEIC / AVIF 不支持，提示「解压后打开」；极少数 PNG 会触发一条 GPUI 内部解码告警（日志目标已关闭） | 后续版本 |
| 解压面板切换策略有 1px 级重排（QA-023） | 纯观感 | 后续版本 |
| `.tar.xz` 打开需一次有界物化 | 大包需要等量系统临时磁盘空间 | 流式免落盘（后续版本） |
| RAR / ISO 未支持 | 格式覆盖少两类 | RAR 见 ADR-0003，ISO 排在后续版本 |
| 7Z 固实块上限 64 MiB | 压缩率可能略低于 7-Zip 的无限固实块 | 观察反馈 |
| 7Z 创建是单线程 LZMA2 | 512 MiB 不可压缩数据约需 4 分钟 | 多线程压缩排后续版本 |
| 加密包密码不可找回 | 忘记密码只能放弃内容，界面与文档均有提示 | 无（安全约束） |
| ZIP AES 兼容性 | Windows 资源管理器与部分旧工具不能直接打开 AES ZIP | 改用 7Z 或 7-Zip / WinRAR |
| 7Z 加密 KDF 为 2^19 | 第三方工具解密单包会多几十毫秒，与 7-Zip 默认一致 | 无（对齐 7-Zip 默认） |
| 输入框单字段上限 4096 字符（LS-B3-03） | 粘贴更长内容会被截断到 4096，不提示 | 观察反馈 |
| 设置页、系统右键、文件关联、深色模式、多语言 | 规格中标注 v0.2+；v0.2.1 只做了 Windows 安装器里的可选「打开方式」 | 按版本列车后续安排 |
| Windows 安装包未签名 | SmartScreen 可能提示「未知发布者」 | 后续版本 |
| macOS 未公证（仅 ad-hoc 签名） | 首次打开需在「隐私与安全性」里放行 | 后续版本 |
| UPX 压缩主程序 | 个别杀软可能对 UPX 误报；macOS 不用 UPX | 介意时用源码构建 |

完整清单见 [docs/architecture.md](docs/architecture.md) 第 13 章。

## 校验

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo build --workspace --release --locked
cargo deny --all-features --locked check          # 需要 cargo-deny 0.22.3
cargo check --workspace --target x86_64-pc-windows-msvc --locked   # Windows 交叉编译检查
```

GUI E2E 见 [docs/e2e.md](docs/e2e.md)：三平台真机键鼠（Windows `SendInput` / macOS `Quartz` /
Linux Xvfb + `XTest`），当前 27 个用例，三平台均 27/27。

## 仓库结构

```
crates/lumen-core       错误模型、条目模型、路径安全、任务队列、设置（纯逻辑）
crates/lumen-archive    格式识别、读取、暂存式解压、ZIP / 7Z 创建与校验
crates/lumen-platform   目录、文件管理器、废纸篓、系统集成、快捷键文案
crates/lumen-ui         GPUI 视图、设计令牌、窗口状态
crates/lumen-app        二进制入口 `lumen`（含 Windows 图标资源 `icon.rc` / `build.rs`）
packaging/              安装包资产（Linux `.desktop`、Windows NSIS 脚本）
docs/architecture.md    架构设计（分层、GPUI、跨平台、选型、错误、测试、CI）
docs/packaging.md       三平台打包、UPX 取舍与本地复现
docs/adr/               技术决策记录
docs/brand/             品牌资产（SVG / PNG / ICO / ICNS、brand.md、preview.html）
docs/images/            文档配图（CI 实拍截图）
```

## 文档

- [架构设计](docs/architecture.md)
- [技术决策记录](docs/adr/README.md)
- [更新日志](CHANGELOG.md)
- [v0.2.1 发布说明（打包与图标）](docs/release-notes-v0.2.1.md)
- [v0.2.0 发布说明](docs/release-notes-0.2.0.md)
- [打包与安装包](docs/packaging.md)
- [v0.1.0-beta.3 发布说明](docs/release-notes-v0.1.0-beta.3.md)
- [v0.1.0-beta.2 发布说明](docs/release-notes-v0.1.0-beta.2.md)
- [v0.1.0-beta 发布说明](docs/release-notes-v0.1.0-beta.md)
- [品牌资产说明](docs/brand/brand.md)
- [GUI E2E（三平台）](docs/e2e.md)
- [Win11 真机报告修复对照](docs/win11-report-fixes.md)
- [开发规范](CONTRIBUTING.md)

## 许可证

本项目以 **MIT OR Apache-2.0** 双许可发布，可任选其一：

- [LICENSE-MIT](LICENSE-MIT)
- [LICENSE-APACHE](LICENSE-APACHE)

第三方依赖许可证清单见 `docs/architecture.md` 第 7 章，CI 通过 `cargo deny` 持续校验。
