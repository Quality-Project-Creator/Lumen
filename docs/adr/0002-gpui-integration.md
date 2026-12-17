# ADR-0002：GPUI 集成与状态管理

- 日期：2026-12-17
- 状态：已接受

## 背景

规格要求「自绘窗口、三平台像素级一致」、「1 万条目可流畅滚动」，同时团队要求「不重复造轮子」。GPUI 提供 Rust 原生、GPU 渲染、跨平台窗口抽象，但 API 演进较快（0.2 → 0.3 有结构性调整：平台后端拆分为独立 crate）。

## 决策

1. **版本基线**：`gpui = "0.3.0"` + `gpui-platform = "0.3.0"`（crates.io 包名 `gpui_platform`），入口 `gpui_platform::application().run(...)`。
   - 选 0.3 的决定性原因：0.2.2 的传递依赖 `gpui_http_client → zed-async-tar → xattr 0.2.3` 使用 `libc::ENOATTR`，而 `libc >= 0.2.190` 已删除该常量，导致在当前工具链上无法编译；0.3.0 已移除该依赖链。
   - 次要原因：`gpui_platform` 已正式发布，0.3 是后续维护方向。
2. **状态所有权**：窗口实体 `LumenApp` 持有纯 Rust 的 `AppState`；`AppState` 不含任何 `gpui` 类型。
3. **单向数据流**：`render` 只读状态；用户事件经 `cx.listener` 写回状态并 `cx.notify()`。
4. **设计令牌集中**：颜色/尺寸只在 `lumen-ui::theme` 定义，组件不得写字面色值。
5. **后台执行**：解压/创建最终在 `cx.background_executor()` 上执行，UI 线程只接收进度与结果；骨架阶段先同步以保证可观察性。
6. **不复制 Zed 组件**：只用 GPUI 公共 API，避免与上游内部实现耦合。

## 后果

- 正面：视图代码短、状态可测；升级 GPUI 时变更集中在 `lumen-ui`；当前版本可在本地完成 `check/build/test`。
- 负面：0.3 的交互元素必须带 `id`（滚动容器也不例外），布局代码需要显式声明；`open_window` 返回 `Task`，错误处理方式与 0.2 不同。
- 已知风险：GPUI 在 Linux 需要 X11/Wayland/xkbcommon/fontconfig/Vulkan 等系统库；CI 已显式安装，开发者首次构建需按 README 准备。

## 替代方案

| 方案 | 为什么不选 |
| --- | --- |
| `gpui 0.2.2` | 传递依赖 `xattr 0.2.3` 与 `libc >= 0.2.190` 不兼容，编译直接失败；且 API 很快会被 0.3 取代 |
| `egui` / `iced` | 与规格的「GPU 自绘 + 原生窗口控件」体验差距较大，且 Zed 生态组件不可复用 |
| 各平台原生 UI | 违背「一套布局三处适配」原则，维护成本 ×3 |

## 复审触发条件

- 需要 GPUI 的 headless 测试能力（`test-support`）来补 UI 冒烟；
- 平台窗口控件（红黄绿/右上按钮）需要深度定制而公共 API 不支持；
- GPUI 再次出现破坏性升级并影响发布节奏。
