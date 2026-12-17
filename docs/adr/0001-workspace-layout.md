# ADR-0001：Workspace 分层与依赖方向

- 日期：2026-12-17
- 状态：已接受

## 背景

Lumen 是单人可维护、但要长期演进的三平台桌面应用。压缩格式支持会持续增加，平台差异会持续暴露。如果所有代码在一个 crate 里，UI 与压缩库会互相牵扯，测试也只能靠启动窗口。

## 决策

按「领域 → 能力 → 平台 → 视图 → 入口」切五个 crate，依赖单向：

```
lumen-app -> lumen-ui -> lumen-archive -> lumen-core
                    \-> lumen-platform -> lumen-core
```

- `lumen-core`：错误模型、条目模型、路径安全、任务队列、设置、单位。无 IO、无 GUI。
- `lumen-archive`：格式识别、读取、解压执行器、ZIP 创建。
- `lumen-platform`：目录、文件管理器、废纸篓、系统集成、快捷键文案。
- `lumen-ui`：GPUI 视图与窗口状态。
- `lumen-app`：进程入口与依赖组装。

约束：

1. 禁止反向依赖（`lumen-core` 不依赖任何内部 crate）；
2. `lumen-archive` 与 `lumen-platform` 互不依赖，需要组合时由 `lumen-ui`/`lumen-app` 编排；
3. 第三方版本只写在 `[workspace.dependencies]`。

## 后果

- 正面：安全规则、状态机可在无显示环境下测试；替换压缩库不影响视图；CI 可以先跑 `-p lumen-core -p lumen-archive -p lumen-platform` 获得快速反馈。
- 负面：早期文件数比单 crate 多，跨 crate 改动需要同时改两处 `Cargo.toml`。
- 已知风险：层数过多会诱发「为了分层而分层」。若某 crate 长期只有一两个文件，优先合并而不是继续拆分。

## 替代方案

| 方案 | 为什么不选 |
| --- | --- |
| 单 crate + 模块 | 依赖边界靠自觉，UI 容易直接调用 `zip`，测试需要编译整个 GUI |
| 每个功能一个 crate（browser/extract/create…） | 领域模型会被复制，错误码难以统一 |
| 直接 fork Zed 的 workspace 结构 | 面向编辑器，包含大量 Lumen 不需要的层级 |

## 复审触发条件

- `lumen-ui` 出现第二套窗口（Mini、任务中心独立窗口）且共享状态显著增加；
- 压缩格式插件化（需要动态加载）时，重新评估 `lumen-archive` 的后端抽象。
