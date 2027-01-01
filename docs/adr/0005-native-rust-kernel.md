# 0005 原生 Rust 内核替代 pi RPC

## 状态
已采纳（JA-33）

## 背景
Just Agent JA-32 及之前把模型循环、工具执行与会话上下文交给每会话独立的 pi（Node）子进程；Rust 侧通过 JSONL RPC 驱动，并通过回环 HTTP bridge 让 pi 扩展回调宿主的子代理/时间线工具与 Hooks。代价：

- 用户必须准备 Node 与 pi 运行时；进程内状态被拆成 RPC/事件投影。
- 10 个 runtime 工具 schema 为空或描述重复，系统提示固定开销大且质量低。
- 工具调用全部经过串行 HTTP bridge，无法按只读/写类精细并行。

## 决策
新增 `just-kernel` crate，在进程内实现 Provider 适配（OpenAI Chat Completions / OpenAI Responses / Anthropic Messages 流式 SSE）、代理 Loop、原生工具、上下文压缩与 transcript 持久化；`SessionOrchestrator` 保留公共 API 与事件投影，通过 `EngineSession` 包装默认走原生内核。桌面应用使用 `SessionOrchestrator::new_native` + `KernelSupervisor`，不再要求 Node/pi。

工具面：复刻 OpenCode 的九个工具（`bash/edit/glob/grep/read/skill/task/todowrite/write`，按用户要求不提供 `webfetch`），并与 Just 既有的子代理管理（4 个）与任务时间线（5 个）合并为一个注册表：`bash` 取代 `powershell`，`task` 取代 `subagent`，`todowrite` 是任务时间线的扁平适配器。

联网使用 `just-platform-win::http_client::post_stream`（WinHTTP 增量读取 + 取消标志），不引入新的网络 crate，保持离线可构建。

## 后果
- 正面：无 Node/pi 进程；工具 schema 单一事实源；Loop/工具/上下文可直接单元与端到端测试（本地 mock SSE）。
- 负面/边界：pi TS 扩展不再执行；仅保留声明式 Hooks。旧 pi 会话文件需要迁移/只读导入，原生 transcript 格式不同。审批往返复用既有 `extension_ui_request` 形状，以兼容编排器的 `PermissionRequestHooks` 与 `ApprovalBroker`。
- 迁移期 `just-pi` 仍在工作区仅用于存量 legacy 测试；应用默认路径不链接运行期 Node。最终以 `new_native` 为唯一应用构造。
