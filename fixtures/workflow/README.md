# fixtures/workflow — JA-18 fake pi RPC

`fake-pi.mjs` 是仅用于 `just-flow-bridge` 集成测试的本机 pi RPC 替身：

- 用 Node 运行，不安装 npm 依赖、不访问外网/真实模型；唯一网络请求是桥接的 `127.0.0.1` 回环 IPC；
- 实现 JSONL stdin/stdout 的 `prompt` / `abort` / `set_model` / `set_thinking_level` / `get_state` / `get_messages` 等 RPC 与事件（`agent_settled` 是唯一真实终态）；
- 保留每个会话的 JSONL 历史文件，并在旁边写可读的测试日志：
  - `<session>.argv.json`：每个 pi 进程启动时覆写的 argv/cwd/pid，并记录 flow env 快照
    （`JUST_FLOW_BRIDGE_URL`、`JUST_FLOW_CONVERSATION_ID`、`JUST_FLOW_TIMEOUT_MS` 原值或 null，
    `JUST_FLOW_TOKEN_PRESENT` 布尔；不写令牌值），供 JA-23 证明清理后普通发送不再带工作流选项；
  - `<session>.fake.json`：`argv`、`pids`、按回合的 `prompts`（用户文本、收到的 hidden context、dispatch_tools、mcp_servers）、`toolCalls`（工具名/参数/回执）、`setModels`、`crashes`、`approval` 等。**不写令牌值**，只记录 `env.hasToken` 与 bridge URL/会话 id。
- 当环境带 `JUST_FLOW_BRIDGE_URL/TOKEN/CONVERSATION_ID` 时，模拟 just-flow-tools 扩展的真实协议：
  1. 每个用户提示前 POST `/flow/turn-context`（记录 hidden context、dispatch_tools、mcp_servers）；
  2. 有 hidden context 时把隐藏自定义消息写入会话 trace（role `custom`，不成为用户消息）；
  3. 仅在配置给出 `flow_dispatch_*` 工具并按场景脚本时，通过真实 HTTP POST `/flow/dispatch` 提交工具调用并记录宿主回执；
  4. 最终以助手消息 + `agent_settled {aborted}` 收尾（除非场景故意崩溃）。
- 用 `--no-tools` 运行时走判定脚本（独立临时 judge 会话，不读 flow env），按提示中的标记输出纯文本 JSON，覆盖 yes/no、先无效后有效、始终无效与重试计数。

## 场景标记（按用户消息/条件触发）

| 标记 | 行为 |
|---|---|
| 普通文本 | 以 `完成：<文本>` 正常 `agent_settled {aborted:false}` |
| `DISPATCH_CORRECT` | 先发未知目标（应被引擎拒绝），再填第一个目标，再重复该目标（应冲突），再填第二个目标；最后完成交付 |
| `DISPATCH_TWO` / `DISPATCH_TWO_WITH_CRASH` | 依次向全部固定目标提交分发并完成；带 `WITH_CRASH` 时目标结果含 `CRASH_ON_BATCH`，用于触发下一轮首领批处理回合的中断 |
| `DISPATCH_INCOMPLETE` | 只提交第一个目标就结束回合（引擎应判定分发不完整、不向角色投递） |
| `APPROVAL_WAIT` | 发权限门 `confirm`（工作区内 `write` 目标），等待 `extension_ui_response` 后才继续；先等待不自动通过 |
| `ASK_WAIT` | 发普通 `input` 追问，等待回答后继续 |
| `DELAY_WAIT:<ms>:<label>` | 等待指定毫秒后输出 `并发完成：<label>`，供并行对话隔离测试证明两个会话可同时在工作 |
| `SLOW_WAIT` | 流式输出后等待约 3 秒；收到 `abort` 以 `agent_settled {aborted:true}` 结束，供取消/Stop 测试 |
| `CRASH_FIRST` | 立即非零退出，不发送 `agent_settled`（模拟未完成即断） |
| 角色提示含“研究员”/“写作者” | 返回对应的角色结果；含 `CRASH_ON_BATCH` 时把该标记带入结果，用于合并/继续测试 |
| `继续` | 返回 `继续后完成`，不重放原任务 |
| 判定（`--no-tools`） | 条件含 `FAKE_JUDGE_YES` / `FAKE_JUDGE_NO` 输出对应严格 JSON；`FAKE_JUDGE_RETRY` 通过 judgements 目录共享计数文件，第一次调用非 JSON、第二次调用 yes（可跨引擎换新 attempt/judge 会话生效）；`FAKE_JUDGE_ALWAYS_INVALID` 每次调用始终非 JSON（bridge 每次返回 InvalidInput，由引擎最多重试一次，总调用 2 次） |

真实扩展的 JS 行为（注册工具、隐藏消息、MCP、错误转 `isError`、缺 API fail-closed）由 `extensions/just-flow-tools/test.mjs` 的 Node 自测直接覆盖；本 fake pi **不执行**该扩展文件，而是在同一 IPC 协议上脚本化模拟它，以便 Rust 测试能在无真实模型/无外网环境下驱动真实 `just-flow-engine`、`just-session`、`just-flow-bridge` 与 `SqliteStore`。

## 约束

- 不发送任何真实模型/外部网络请求；MCP 配置只被记录，不实际连接服务器。
- 不向日志写 `JUST_FLOW_TOKEN`、不写 API key；judge 会话也不读 provider key。
- 允许修改范围属于 `fixtures/workflow/**`；测试结束的临时目录由 `tempfile` 清理。
