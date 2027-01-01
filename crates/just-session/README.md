# just-session

JA-10 的会话纵切：用纯 Rust 把 `just-store`、`just-settings`、`just-pi` 组合成真实可运行的对话服务。
不访问网络、不直接暴露 SQL；pi 子进程使用 `just-pi` 的 Node RPC 边界，权限门是 pi 自带的
Node 扩展加载的一份内嵌 JS（`extensions/just-permission-gate.js`）。

## 公开 API

```rust
use just_session::{SessionOrchestrator, PiSupervisor};
use just_pi::PiConfig;
use just_store::SqliteStore;
use just_settings::SettingsService;
use std::time::Duration;

let store = SqliteStore::open(data_dir.join("just-agent.sqlite"))?;
let settings = SettingsService::new(store.clone());
let pi = PiSupervisor::new(PiConfig::from_runtime_root(".runtime/pi"), data_dir.join("pi"));
let orchestrator = SessionOrchestrator::new(store, settings, pi);
let workspace = // 由 just-store 创建工作区（应用层负责，路径 + 显示名 + trusted）
let conversation = orchestrator.create_conversation(Some(&workspace.id), "新对话")?;
let receiver = orchestrator.subscribe(); // 可多次订阅；先订阅再发送避免漏事件
let report = orchestrator.send_and_wait(&conversation.id, "你好", Duration::from_secs(60))?;
assert!(report.outcome.is_success() || report.outcome == just_session::TurnOutcome::WaitingForInteraction);
```

`SessionOrchestrator` 可 `Clone`（共享同一批活动会话与事件总线）。`with_timeouts(request_timeout, shutdown_timeout)`
可调整等待 pi 命令响应与关闭进程的时间；`with_pwsh7(PwshService)` 挂接可选 PowerShell 7 服务；`close_all()`
关闭全部 pi 进程（Drop 也会清理）。

| 能力 | 方法 |
|---|---|
| 对话元数据 | `create_conversation(workspace_id, title)`、`list_conversations(workspace_id)`、`get_conversation(id)`、`rename_conversation`、`set_conversation_pinned`、`set_conversation_archived`、`delete_conversation` |
| 打开/恢复 | `open_conversation(id)` / `snapshot(id)`（完整条目/状态/回合报告/待回答交互/最新事件序号）、`messages(id)`（只含用户与助手正文）、`status(id)` |
| 发送与等待 | `send(id, text) -> TurnId`、`wait_turn(id, turn_id, timeout)`、`send_and_wait(id, text, timeout)`、`prompt(id, text, timeout)`（`send_and_wait` 别名） |
| 取消 | `stop(id)` / `abort(id)` → `StopStatus::{NoActiveTurn, Requested{turn_id}}` |
| 交互/审批 | `pending_interactions(id)`、`all_pending_interactions()`、`respond_interaction(id, interaction_id, response)`、`respond_approval(id, interaction_id, ApprovalAnswer)` |
| 偏好 | `session_options(id)`、`set_model(id, Option<&str>)`、`set_thinking(id, Option<&str>)`、`set_prompt_preset(id, Option<&str>)`、`set_permission(id, PermissionPreset)` |
| 工作流运行时选项（JA-18/23） | `set_conversation_runtime_options(id, ConversationRuntimeOptions)`、`conversation_runtime_options(id)`（读取待启动配置）、`pi_supervisor()`（只读基础装配器） |
| 事件 | `subscribe() -> Receiver<SessionEvent>`、`events_since(id, after_seq)` |
| 关闭 | `close_conversation(id)`（幂等）、`close_all()` |

`InteractionResponse` 从 `just-session` 重导出（来自 `just-pi`）；审批答案类型来自 `just-settings` / `just-contracts`。

### 调用线程与非阻塞边界

- `subscribe()`、channel 的 `try_recv()` 与非阻塞入队不会等待 pi/数据库；其余公开方法（`send`、`send_and_wait`、`wait_turn`、`stop`、`respond_*`、`set_*`、`snapshot`/`session_options` 等读取）都可能同步阻塞。
- 尤其 `send` **不是立即返回**：它在调用线程上启动/复用 pi、应用模型与思考设置、处理 prompt，并等待 pi 的 prompt response（最长 `request_timeout`，默认 10 秒）。因此 **GPUI 主线程/任何 UI 回调必须通过后台 worker 调用**（聊天视图用 `just-chat-ui::ChatWorker`，应用壳用 `AppBackend`）；只有 worker 内等待 prompt-ack，UI 线程只入队并消费通知/事件。
- 对话内发送串行：活动回合期间再次 `send` 返回 `Conflict`；超时/失败的 prompt 会回滚用户气泡并保留可读错误。

## 状态机（回合终态语义）

- 只有 pi 的 **`agent_settled { aborted: false }`** 产生 `TurnOutcome::Completed`（唯一成功终态）。
- `agent_end`（包括 `willRetry=false`）**不是**终态；自动重试、摘要重试、压缩、follow-up 之后仍可能继续。
- `agent_settled { aborted: true }` → `Aborted`（取消；不是成功）。
- `process_exit` 在 `agent_settled` 之前到达、或显式 `close_conversation`、或重开时发现上次回合未结束 → `Interrupted`，同时把该回合仍在流式的文本/思考与运行中工具卡标为中断。
- 发送/命令/交互应答失败 → `Failed`；发送前的用户气泡与回合内条目会回滚，`last_turn.error` 保留可读原因，便于 UI 重试。
- 回合正常路径：`Running → WaitingForInteraction ↔ Running → Completed/Aborted`；崩溃/关闭直接进入 `Interrupted`。
- `wait_turn` 对 `WaitingForInteraction` 立即返回报告（含 `pending_interactions`），对 `Completed/Aborted/Interrupted/Failed` 返回终态报告，对 `Running` 等待条件变量直到状态变化或超时。
- 重开会话时若持久化的最后回合是 `Running/WaitingForInteraction`，加载阶段归一为 `Interrupted` 并把对话状态置为 `Error`；之后可直接继续发送。

## 事件投影

`SessionEvent { conversation_id, seq, at_ms, kind }`，`seq` 在对话内单调递增；每个事件同时保存到 JSON 状态日志（最多最近 512 条）。

| `SessionEventKind` | 含义 |
|---|---|
| `ConversationUpdated { conversation }` | 标题/置顶/归档/模型/思考/提示词/权限等元数据变更 |
| `EntryUpserted { entry }` / `EntryRemoved { entry_id }` | 条目流式原地 upsert（用户、助手正文、思考、工具卡、通知）/删除空占位 |
| `TurnChanged { turn }` | 回合报告变化（`Running/WaitingForInteraction/Completed/Aborted/Interrupted/Failed`） |
| `InteractionPending { interaction }` | 新的待回答交互（审批或 select/confirm/input/editor 追问） |
| `InteractionResolved { interaction_id, resolution }` | 已解决/拒绝/取消/超时（`approved_once`、`approved_session`、`approved_always`、`denied`、`answered`、`cancelled`、`failed`、`expired`） |
| `StatusChanged { status }` | 对话运行状态（与 `ConversationMeta.status` 同步） |
| `ProcessExited { code, success, interrupted_turn }` | pi 子进程退出；若打断回合附带其 id |
| `Error { message }` | 服务级错误事件（自动应答失败等） |
| `SessionClosed` | 对话被显式关闭（历史仍可重开） |
| `ConversationDeleted` | 对话被删除 |

条目类型（`TranscriptEntry`，serde tag = `kind`）：`User`、`Assistant`、`Thinking`、`ToolCall`（名称/参数/有界摘要/结果/错误/耗时/状态）、`Notice`（info/warning/error）。
`ToolStatus`：`Running/Succeeded/Failed/Cancelled/Interrupted`；`EntryStatus`：`Streaming/Complete/Cancelled/Interrupted/Error`。

`events_since(id, after_seq)` 返回日志中 `seq > after_seq` 的事件；日志超出上限时更早的事件只存在于 `snapshot(id)` 的条目与 `last_turn` 中。

## 模型 / 思考 / 提示词 / 权限接线

- `create_conversation` 从 `just-settings` 读取全局默认权限（默认 `FullAccess`）与可用默认模型，写入 `ConversationMeta` 与独立 `session_path`（`<data_dir>/pi/sessions/session-<hex(id)>.jsonl`）。无可用模型时仍会创建对话（`model_ref=None`），不崩溃。
- `set_model(Some(id))`：先 `SettingsService::resolve_model(workspace, Some(id))` 校验；若 pi 正在运行，调用 `set_model` 并要求 pi `success:true` **成功后才保存**元数据；失败返回中文错误且元数据不变。`set_thinking` 同理，并先校验档位与所选模型 `reasoning_levels` 兼容。
- `set_model(None)` / `set_thinking(None)` 清除显式选择，并在 pi 运行时于安全点关闭当前 pi 进程（下次发送按默认重启，保留会话文件）。
- `set_prompt_preset(Some(id) / None)`：运行中返回 `Conflict`；空闲时保存元数据并安全关闭当前 pi 进程；下次发送时按 `resolve_prompt_preset_for_conversation` 渲染预设（`Append` → `--append-system-prompt <data_dir>/pi/prompts/session-<hex>.md`，`Replace` → `--system-prompt <file>`），`Just 默认`/无覆写不追加参数（内部稳定 ID 仍为 `pi-default`，产品显示名为 `Just 默认`）。
- `set_permission(preset)`：保存会话级权限；`ApprovalBroker::set_preset` 使旧 Pending 审批失效，服务自动向 pi 回答拒绝，旧交互不能再回答。
- 会话加载时会在 `pi` 子进程配置中注入内嵌权限门扩展 `-e <data_dir>/pi/extensions/just-permission-gate.js`，并把 cwd 设为工作区目录（存在时）。

## 权限与审批

`extensions/just-permission-gate.js` 只负责流程，不持有策略：仅精确的内置只读工具（`read` / `grep` / `find` / `ls`）直接放行；其他工具调用 `ctx.ui.confirm("Just Agent 权限确认", JSON.stringify({justAgentPermission:1, toolName, toolCallId, path?, command?}))`。

工具名分类同样是精确白名单：`read|grep|find|ls` → `ToolKind::Read`，`write` → `Write`，`edit` → `Edit`，`bash|powershell` → `Execute`，其余（含 `read_file`、`list`、`delete`、`web_fetch` 等自定义/未知名称）→ `ToolKind::Other`。在 `WorkspaceWrite` / `ReadOnly` 等受限模式下 `Other` 需要审批，不会因为名称含 read/list 就自动放行。

`SessionOrchestrator` 收到该结构化 confirm 后：

1. 按工具名归一为 `ToolKind`，按路径/命令构造 `ToolTarget`，交给 `just-settings::ApprovalBroker::submit_with_id(interaction_id, ...)`。
2. `Allowed`（如 `FullAccess`）/ `Granted`（已有本会话/始终授权）→ 立即 `Confirmed(true)` 给 pi，不暴露 Pending。
3. `Denied`（如 `ReadOnly` 写文件、`WorkspaceWrite` 写工作区外、受限模式下 `ToolKind::Other`）→ 立即 `Confirmed(false)` 并向对话追加 Warning 通知。
4. `Pending` → 挂起为 `PendingInteraction { approval: Some(PendingApproval{request_id, tool, tool_name, reason_zh, target_summary, status: Pending}) }`，回合报告变为 `WaitingForInteraction`、对话状态 `WaitingApproval`，pi 继续等待；此时新 `send` 返回 `Conflict`。

用户通过 `respond_approval(id, interaction_id, ApprovalAnswer)` 回答：

- `ApproveOnce / ApproveForSession / ApproveAlways` → `Confirmed(true)`；`Deny` → `Confirmed(false)`；只有 broker 的 `Pending` 可回答一次，重复/失效回答返回错误。
- 不能对审批使用 `respond_interaction(Value(_))`；`Confirmed(true/false)`、`Cancelled` 会映射为 `ApproveOnce` / `Deny`（便于通用确认 UI）。
- 回答后 pi 继续/拒绝工具，后续正文、工具卡与 `agent_settled` 正常投影；交互事件发布 `InteractionResolved` 与后续 `TurnChanged`。
- `set_permission` 使旧 Pending 失效并自动拒绝；关闭/回合结束/进程退出会清理 Pending 并发布 `cancelled`。
- `pending_interactions` / `all_pending_interactions` 按交互**创建顺序**返回（每个对话记录插入顺序；多对话按 `created_at`、对话 id、对话内创建序号稳定排序），不按字典序或 id 排序。

其他 pi 扩展 dialog（`select` / `confirm` / `input` / `editor`）同样挂起为 Pending，由 `respond_interaction(Value / Confirmed / Cancelled)` 回答。`notify` 等无需应答的请求转成 `Notice`。

### 带 timeout 的扩展 dialog

pi 的 `select` / `confirm` / `input` 请求可带 `timeout`（毫秒）。pi 在超时后自动按默认值解决且**不会通知客户端**，因此宿主必须按请求的 `created_at + timeout_ms` 自行到期清理：

- 到期时移除 Pending、发布 `InteractionResolved { resolution: "expired" }`，并把等待状态 reconcile 回 `Running` 或 `Idle`；**不会向 pi 发送 response**（pi 已按默认值继续）。
- 清理在 worker 的 50ms 事件循环空转、处理 pi 事件以及读取快照/待回答列表/状态/发送/回答等入口触发；过期交互不能再被回答，也不会阻塞后续新 dialog 或下一次 `send`。
- 结构化权限 confirm 若带 `timeout`，宿主不会挂起等待：直接按拒绝处理（`Confirmed(false)` 并追加 Warning），避免超时默认值绕过受限权限策略；审批 Pending 自身不设 timeout（只通过用户回答/策略变更/回合结束清理）。

限制：`ApprovalBroker` 的“本会话/始终允许”授权记录保存在当前 `SessionOrchestrator` 进程内，不跨重启持久化；会话级权限预设会持久化。

## 持久化与恢复

- 对话元数据存于 `just-store` 的 `conversations` 表（`session_path`、`prompt_preset_id`、`model_ref`、`thinking`、`permission`、`status` 等）。
- 会话条目、回合报告、事件日志与序号存于 `app_settings`：key = `session.state.<conversation_id>`，`value_schema_version = 1`，JSON 值包含 `entries / next_entry_seq / next_turn_seq / next_event_seq / journal / reports / updated_at`。
- 每个对话文件位于 `<data_dir>/pi/sessions/session-<hex(id)>.jsonl`（由 pi 写入/追加）；提示词文件在 `prompts/`，扩展在 `extensions/`。删除对话会关闭进程、删除状态键并尽力移除会话文件。
- 加载损坏/不兼容版本的会话状态会返回可读的 `InvalidInput` 错误，而不是静默丢历史。
- 普通读取会话（`open_conversation`/`snapshot`/`messages`）不会启动 pi 进程；首次 `send` 才启动。关闭后重开恢复全部条目并续聊（保存的报告可用于查询旧的回合 id，历史消息由条目提供）。
- 进程重启/generation 隔离：`ensure_process` 只复用仍在运行且 worker 存活的 pi 会话；worker 收到 `ProcessExited` 后退出，下次发送清理旧槽位并创建全新 `PiSession` + 新事件队列，旧 generation 的退出事件不会误杀新回合。
- 持久化失败不静默：所有状态落盘错误会写入日志（stderr），回合推进中的关键保存失败还会发布 `SessionEventKind::Error { message: "保存会话状态失败：..." }` 供 UI 展示，而不是 `let _ = ...` 吞掉。

## 给 JA-18 工作流网关的使用方式

只依赖 `just-session` 的公开 API，不访问 SQLite：

```rust,no_run
use std::time::Duration;
use just_session::{SessionOrchestrator, TurnOutcome};

fn drive_turn(orch: &SessionOrchestrator, conversation_id: &str, prompt: &str, timeout_ms: u64) -> Result<String, String> {
    let events = orch.subscribe(); // 若需要在等待期间做进度投影
    let report = orch
        .send_and_wait(conversation_id, prompt, Duration::from_millis(timeout_ms))
        .map_err(|err| err.to_string())?;
    match report.outcome {
        TurnOutcome::Completed => Ok(report.assistant_text),
        TurnOutcome::WaitingForInteraction => Err("等待用户审批或回答".to_owned()),
        other => Err(format!("回合未成功：{}", other.label_zh())),
    }
}
```

- 读取已有会话：`open_conversation(id)` 得 `SessionSnapshot`（`entries`、`status`、`last_turn`、`pending_interactions`、`latest_event_seq`）；`messages(id)` 得完整用户/助手消息；`snapshot(id)` 可随时刷新。
- 发送“继续”就是普通用户消息：`send_and_wait(id, "继续", timeout)` / `prompt(id, "继续", timeout)`；发送是每对话串行的（活动回合期间再次 `send` 返回 `Conflict`）。
- 事件消费：先 `subscribe()` 再发送；或用 `events_since(id, after_seq)` 重放当前日志。多订阅者各自收到相同事件，一个慢订阅者不会阻塞其他订阅者（mpsc 无界缓冲，消费方应持续 drain）。
- 互动：`wait_turn` 返回 `WaitingForInteraction` 时报告里带 `pending_interactions`；审批用 `respond_approval`，普通追问用 `respond_interaction`；随后再次 `wait_turn(id, turn_id, timeout)` 得到最终结果。
- 中断/失败必须按 `TurnOutcome` 区分：只有 `Completed` 是成功；`Aborted`、`Interrupted`、`Failed` 都应按未成功处理。

### JA-18：按对话注入运行时选项

`ConversationRuntimeOptions { extensions: Vec<PathBuf>, env: Vec<(String, String)>, extra_args: Vec<String> }`
（从 `just_session` 重导出，`Default` 全空）用于只给工作流绑定的对话追加 pi 运行时配置：

```rust,no_run
use just_session::{ConversationRuntimeOptions, SessionOrchestrator};

fn configure_workflow_session(orch: &SessionOrchestrator, conv_id: &str, ext: std::path::PathBuf)
    -> Result<(), just_contracts::ServiceError> {
    let options = ConversationRuntimeOptions::default()
        .with_extension(ext)
        .with_env("JUST_FLOW_BRIDGE_URL", "http://127.0.0.1:12345")
        .with_env("JUST_FLOW_TOKEN", "local-capability-token")
        .with_env("JUST_FLOW_CONVERSATION_ID", conv_id)
        .with_env("JUST_FLOW_TIMEOUT_MS", "15000")
        .with_extra_args(["--no-skills", "--skill", "/path/to/enabled/SKILL.md"]);
    orch.set_conversation_runtime_options(conv_id, options)
}
```

- `PiSupervisor::build_config_with_extras` 在权限门 `-e` 之后按序追加 `extensions`（空/不存在返回 `InvalidInput`，
  不静默跳过）；追加 `prompt_args` 后再追加 `extra_args`；`env` 追加到 `PiConfig.env` 列表末尾
  （不是去重合并）：启动 pi 子进程时同名变量以较后出现的追加值为准，即**覆盖基础配置/继承环境中的同名键**。
  既有 `build_config` 行为不变（等价于全空 extras）。
- `set_conversation_runtime_options`：对话不存在返回 `NotFound`；对话有运行中的回合或待回答审批/追问时
  返回 `Conflict` 且不修改选项；相同选项幂等；选项变化时若已有空闲 pi 进程会安全关闭它（保留 session_file），
  下次发送按新选项重启并从同一会话文件续聊。`delete_conversation` 会清掉该对话的选项。
- `conversation_runtime_options(id) -> ServiceResult<ConversationRuntimeOptions>`（JA-23）：读取该对话
  下一次启动 pi 将使用的选项；未设置/已清除返回默认空选项；对话不存在返回 `NotFound`。宿主/桥接可用
  `set_conversation_runtime_options(id, ConversationRuntimeOptions::default())` 恢复普通会话默认配置
  （桥接封装为 `FlowSessionBridge::clear_conversation_runtime_options` / `clear_run_runtime_options`）。
- 未调用此方法的对话保持默认空选项，普通聊天行为与既有完全一致；工作流扩展/环境只由
  `just-flow-bridge` 对绑定对话注入。
- `orchestrator.pi_supervisor()` 返回底层只读 `PiSupervisor`（供 JA-18 Judge 复制基础 `PiConfig` 创建独立
  无工具会话，不会启动或干扰普通聊天进程）。
- 专项测试：`tests/runtime_options.rs`（默认/设置后 getter、额外 `-e`/env/args 顺序、活动回合/待回答交互冲突、
  空闲重启换 pid/同 session_file、相同选项幂等、未知对话读写 `NotFound`）；`tests/fixtures/fake-pi.mjs` 的
  `<session>.argv.json` 额外记录 `env.JUST_SESSION_TEST_ENV` 供断言。

## 测试

```powershell
cargo test --offline -p just-session
```

`tests/fixtures/fake-pi.mjs` 是一个不联网、不调用模型的 fake pi RPC 会话（由 `node` 运行）。支持：持久会话文件与 argv 记录、流式文本/思考、工具执行/更新/结束、`agent_end(willRetry=true)` 后的重试/压缩再 `agent_settled`、延迟/可取消的慢回合、结构化权限 confirm（工作区内/外写入、bash、拒绝分支、自定义 `read_file` 审批）、通用 input/select/editor 追问（含指定 id、带 timeout 超时 dialog 及超时后的后续 dialog）、`slow-ack` 延迟 prompt 响应、模型/思考 API 拒绝、prompt 失败与崩溃退出。

集成测试覆盖：

- 新建 → 发送 → 流式正文/思考/工具事件 → `agent_settled` → 关闭重开与新 orchestrator 重启后历史一致并续聊；
- 多会话并行隔离（不同 pi 进程/会话文件/事件/消息）；
- stop/abort 与崩溃/关闭分别落入 `Aborted` 与 `Interrupted`；
- 受限权限 Pending → 仅此次/本会话/拒绝/策略拒绝/切换权限失效；普通追问 input/select/取消；自定义 read 类工具归 `Other` 且受限模式必须审批；
- 带 timeout 扩展 dialog 到期清理（`expired` 事件、待回答清空、状态恢复、后续 dialog 与再次发送均不被阻塞）；`pending_interactions` 创建顺序稳定；
- 运行中模型/思考切换失败不污染元数据，成功才保存；提示词参数注入、运行中切换冲突、安全点清除与重启保留；
- 无 provider / 无 API key 时新建、无模型继续发送、prompt 失败回滚并可继续；
- 多订阅者与 `events_since` 重放。

## 借鉴来源与取舍

- **pi RPC / Extension UI 协议**（<https://docs.earendil.com/pi/latest/rpc>、仓库本地 pi docs）：采用“`prompt` 响应只代表已发出、只有 `agent_settled` 是终态”、`extension_ui_request/response` 交互与 `tool_call` hook 权限门；不另造假终态，也不把工具状态绑到 `agent_end`。
- **Codex App SDK – Conversation pane integration**（<https://codex-app-sdk.github.io/codex-app-sdk/guide/conversation-pane.html>）与 **Codemux Agent Chat**（<https://docs.codemux.org/agent-chat>）：采用审批/问答占据 Composer 上方槽位、一次一个、草稿保留、审批四档回答；工具卡用状态/摘要/错误/详情层次。
- **codex-webui**（<https://github.com/Bornholio/codex-webui>）：采用发送后本地立即插入用户消息、历史重放、连续工具/思考折叠与按会话持久模型/权限；不用其 Web 前端。
- **OpenCode**（<https://github.com/sst/opencode>）：采用持久事件日志 + 投影、每会话串行与多订阅；在本仓库落地为进程内 `mpsc` + SQLite `app_settings` + 快照，不引入守护进程/SSE/HTTP 网关。
- **DSH / deepseek-harness**：参考 `ui-conversation` / `ui-tool` / `ui-user-questions` 的卡片与折叠思路，但保持纯推导的关系边界：本 crate 不依赖 GPUI，事件与条目是可序列化领域投影。
- 取舍：不引 Markdown/高亮/异步 daemon 依赖；工具结果与错误摘要做有界截断；审批授权台账不落盘（会话权限预设落盘）；事件日志有界（512 条）并以快照兜底；本 crate 自身不注入工作流工具，只提供按对话的通用运行时选项，由 JA-18 桥接选择扩展与参数。

## 非目标

- 不做工作流/地图/节点/子代理编排；不做模型真实网络调用验证。
- 不引入 Electron/Tauri/WebView，不替换 `just-pi` 的协议边界，不修改既有 crate。
- 不支持持久化“始终允许”审批授权（后续设置中心/权限持久化工作可接）。
