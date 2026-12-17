# Lumen

免费、干净、三平台一致的压缩包工作台：打开就能看，选中就能拿，拖出去就能用。

- 平台：Windows / macOS / Linux
- 技术栈：Rust + GPUI
- 原则：不重复造轮子（压缩/解压复用成熟 crate）、本地优先、安全默认、完全免费

> 当前状态：**v0.1 工程骨架**。MVP 闭环为「打开 → 浏览 → 解压 → 创建 ZIP」，
> 界面按《Lumen 产品原型规格 v0.1》的布局与令牌搭建；RAR、Mini 窗口、7Z 创建、加密创建、分卷按版本排期。

## 快速开始

```bash
# Linux 需要 GPUI 的系统依赖（macOS/Windows 见 CONTRIBUTING.md）
sudo apt-get install -y libasound2-dev libfontconfig1-dev libfreetype6-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libvulkan-dev libssl-dev pkg-config

cargo run -p lumen -- 照片集.zip   # 打开一个压缩包
cargo run -p lumen                # 空窗口
```

## 校验

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo build --workspace --release
```

## 仓库结构

```
crates/lumen-core       错误模型、条目模型、路径安全、任务队列、设置（纯逻辑）
crates/lumen-archive    格式识别、读取、暂存式解压、ZIP 创建
crates/lumen-platform   目录、文件管理器、废纸篓、系统集成、快捷键文案
crates/lumen-ui         GPUI 视图、设计令牌、窗口状态
crates/lumen-app        二进制入口 `lumen`
docs/architecture.md    架构设计（分层、GPUI、跨平台、选型、错误、测试、CI）
docs/adr/               技术决策记录
```

## 文档

- [架构设计](docs/architecture.md)
- [技术决策记录](docs/adr/README.md)
- [开发规范](CONTRIBUTING.md)

## 许可证

本项目以 MIT OR Apache-2.0 双许可发布；第三方依赖许可证清单见 `docs/architecture.md` 第 7 章，
CI 通过 `cargo deny` 持续校验。
