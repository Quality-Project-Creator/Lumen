# ADR-0007：跨平台抽象层

- 日期：2026-12-17
- 状态：已接受

## 背景

规格 4.5 要求「同一套信息架构与视觉语言，平台差异只做翻译不做分叉」。现实差异包括：文件管理器名称与「显示」命令、废纸篓、文件关联注册方式、右键菜单机制、键帽写法、窗口控件位置。

若把这些差异散落在 UI 里，会出现：同一功能三套实现、文案不一致、测试无法覆盖。

## 决策

1. 所有平台差异收敛到 `lumen-platform`，对外是**具名函数**而非通用「平台服务」trait：
   - `env::{downloads_dir, default_extract_dir, staging_root, …}`
   - `shell::{reveal_in_file_manager, open_path, move_to_trash, file_manager_name, trash_name}`
   - `shortcuts::{keycap, primary_modifier, SHORTCUTS}`
   - `integration::{association_capability, context_menu_capability, archive_argument, platform_name}`
2. **命令构造与执行分离**：`reveal_command()` 返回 `CommandSpec`（纯数据），可单测；只有 `reveal_in_file_manager()` 真正拉起进程。
3. **能力显式化**：未实现的能力返回 `Capability::NotImplemented`，UI 显示「后续版本支持」，禁止静默失败。
4. **禁止在 UI/核心层写 `cfg(target_os)`**：需要分支时在 `lumen-platform` 内部用 `cfg!`/`#[cfg]` 实现。
5. **文案跟随平台，语义跟随产品**：按钮顺序与结构三端一致，只有名词（访达/资源管理器）与键帽不同。

## 后果

- 正面：新增平台能力只改一处；命令参数可在任意平台断言；UI 代码没有平台分支。
- 负面：某些能力在三端差异巨大（如右键菜单），抽象函数会显得「只有一个空实现」；需接受这种「先留接口」的成本。
- 已知限制：Linux 没有统一的「在文件管理器中选中文件」协议，v0.1 用 `xdg-open` 打开父目录，v0.2 评估 `org.freedesktop.FileManager1.ShowItems`。

## 替代方案

| 方案 | 为什么不选 |
| --- | --- |
| 用 trait + 各平台实现注册 | v0.1 只有 4 个平台相关模块，trait 对象增加复杂度 |
| 直接调 `open`/`trash` crate 在 UI 里 | 文案与命令生成又散回 UI，无法测试 |
| 只支持 macOS 先行 | 违背产品定位（三平台一致） |

## 复审触发条件

- 平台数量增加（例如 BSD）；
- 需要运行时插件式平台能力（如不同 Linux 桌面环境的右键菜单）；
- 系统集成复杂度超过 3 个模块（届时改为 trait 注入）。
