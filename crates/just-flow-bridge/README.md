# just-flow-bridge（JA-18）

`just-flow-bridge` 把 [`just-flow-engine`](../just-flow-engine/README.md) 的 `Agent`/`Judge` 动作接到
[`just-session`](../just-session/README.md) 的真实 pi 会话上，并实现 just-flow-core 的
`AgentRuntime` / `JudgeRuntime` 端口。它不修改工作流图、不重写 pi、不依赖 GPUI/网络服务。

- 每个 Agent 回合：真实会话收到用户输入；隐藏 Loader 上下文作为 pi **隐藏 custom message** 注入；
  `flow_dispatch_*` 工具只在有 Dispatch 绑定的本回合暴露；MCP 只按有效 catalog overlay 注册。
- 分发调用：pi 扩展 → 仅回环 + 令牌的 HTTP IPC → 调用线程上的 `engine.submit_dispatch_call`；
  引擎负责未知目标/重复/空提示词校验与一次性提交，桥接不自行投递给角色。
- WaitingForUser：不是 Completed；回答前校验 Run/等待点/桥接活动回合，回答后在同一对话、同一回合继续，不发送“继续”；消费后交付失败保留待交付结果可显式重试。
- 重启等待态：桥接等待表仅在内存；drive/continue/recover 入口把陈旧 WaitingForUser 经合法引擎交付路径标记为可继续的 Interrupted，随后 Continue/恢复只发送“继续”。
- 运行时选项：driver 在终态/停止/中断/暂停后自动清理工作流专属扩展/env/args，另公开 clear_conversation_runtime_options / clear_run_runtime_options。
- IPC：接受循环不再内联等待 /flow/dispatch；每连接工作线程与停止感知等待，关闭时清理线程。
- 被中断后的继续：同一 `conversation_id` 只发送用户文本 `继续`；已完成的角色会话不重调。
- Judge：独立无工具 pi 会话，严格解析 JSON；结构无效返回 `InvalidInput`，由引擎按端口契约最多重试一次（整图最多两次模型调用），绝不默认 No。
- 恢复：历史存在但会话文件丢失/为空时返回 `Unavailable`，绝不静默新建对话；
  只有收到 pi `agent_settled {aborted:false}` 的 Completed 才缓存并复用。

## 快速开始

```rust,no_run
use std::time::Duration;
use just_catalog::Catalog;
use just_flow_bridge::{FlowSessionBridge, FlowSessionDriver};
use just_flow_engine::{Engine, StartRequest, SystemClock};
use just_session::SessionOrchestrator;

fn run(
    orchestrator: SessionOrchestrator,
    catalog: Catalog,
    data_dir: &std::path::Path,
    workspace_id: &str,
    run_id: just_flow_core::RunId,
) -> Result<(), just_contracts::ServiceError> {
    // 生产/发布时请显式传入随包安装的 just-flow-tools 扩展路径。
    let bridge = FlowSessionBridge::new(orchestrator.clone(), catalog, data_dir.join("bridge"))?
        .with_timeouts(Duration::from_secs(120), Duration::from_secs(60));
    let engine = Engine::new(
        Box::new(orchestrator.store().clone()),
        Box::new(SystemClock),
    );
    let mut driver = FlowSessionDriver::new(engine, bridge);
    let projection = driver.start_and_drive(StartRequest::new(run_id, workspace_id, "按计划开始"))?;
    if projection.run.status == just_flow_core::RunStatus::WaitingForUser {
        for wait in &projection.waiting_interactions {
            // 应用 UI 展示 wait.prompt；经用户同意后：
            // driver.deliver_approval_answer(&wait_run_id, &wait.interaction_id, ApprovalAnswer::ApproveOnce)?;
            let _ = wait;
        }
    }
    Ok(())
}
```

默认 `FlowSessionBridge::new` 用源码树的 `extensions/just-flow-tools/index.js`（编译期
`CARGO_MANIFEST_DIR/../../`），便于开发与测试；安装后的二进制必须用
`FlowSessionBridge::with_tools_extension(orchestrator, catalog, data_dir, path)` 显式指定扩展入口，
否则在新路径下会因找不到扩展返回明确错误。

## 模块地图

| 文件 | 职责 |
|---|---|
| `src/context.rs` | AgentInput 格式化（保留 FlowValue/FlowBatch 全部字段与来源）、隐藏上下文文本/摘要、catalog overlay 校验与 Skill/MCP 解析、快照落盘 |
| `src/ipc.rs` | 127.0.0.1 随机端口 HTTP/1.1 服务（仅 POST、令牌/会话校验、大小上限）、`/flow/turn-context`、`/flow/dispatch`、能力令牌 |
| `src/bridge.rs` | `FlowSessionBridge`：活动回合配置、分发 mpsc、等待交互、完成缓存、会话可恢复性检查、运行选项/扩展注入、取消/Stop |
| `src/judge.rs` | `JudgeRuntime`：独立无工具 pi 会话、模型解析/set_model、严格 JSON 解析（无效返回 Err，重试由引擎负责） |
| `src/driver.rs` | `FlowSessionDriver`：claim → 执行 → deliver 循环、分发闭包绑定、暂停/继续/恢复、回答前校验、错误传播、待交付重试、重启陈旧等待标记、运行时选项清理 |
| `src/ipc.rs`（tests） | 回环 IPC + 1 个进程内回归测试：阻塞 dispatch 不阻塞其它连接、Drop 快速中止等待 |
| `tests/` | 真实引擎 + SqliteStore + fake pi 的 20 个集成测试（分发/并发隔离/输入格式/上下文/审批/追问/继续/取消/Judge/恢复 + hardening 4 项） |

公开导出：`FlowSessionBridge`、`FlowSessionDriver`、`snapshot_digest`、快照记录类型
`HiddenContextRecord` / `HiddenContextSnapshot` / `SnapshotSummary` / `McpRegistration`。

## Agent 回合生命周期

1. `request.validate()`；若 `(run_id,node_id,attempt_id)` 已在已完成缓存中，直接返回同一
   `Completed`，不发送消息、不重启会话。已有活动回合的对话返回 `Conflict`。
2. `ensure_conversation_recoverable`：要求对话存在（`NotFound`，不自动创建）；读取
   `get_conversation` + `snapshot`。有历史（User/Assistant 条目）时，若 `session_path` 为空、
   文件不存在或长度为 0，返回 `Unavailable`，绝不调用 `send` 或创建新会话；有待回答交互返回 `Conflict`。
3. 加载 Run（不存在返回 `NotFound`），取工作区；格式化用户输入：
   - `StartInstruction.text` / `DispatchPrompt.prompt` 原文（空白报错）；
   - `Value` 纯文本且无 json/附件/技能/MCP 时直接用文本，否则输出完整 `FlowValue` JSON（保留全部字段）；
   - `Batch` 按来源顺序输出“来源节点 id/名称/端口 + 值”，结构化值输出完整 JSON；不丢来源；
   - `continue_interrupted=true` 时忽略缺失的 input，用户消息严格为 `继续`。
4. `build_turn_context`：遍历 `request.hidden_context`：
   - Prompt/File：原样记录快照并用 `## 隐藏上下文…` 段落；File 的文本是引擎在该次激活前通过
     自身 `LoaderFileReader` 读到的快照（引擎已按每次激活重读，桥接不读文件、不替换该权威快照）；
   - Skill：在 just-catalog snapshot 中按 capability id 或显示名找启用项；必须出现在有效 overlay 的
     `skills` 且入口文件存在；读取全文加入隐藏文本并收集 `--skill <path>`；缺失/禁用/读取失败明确报错；
   - MCP：找启用项且出现在 overlay `mcp_servers`，从 overlay `mcp.json` 取该服务器的 config
     作为 `mcp_servers` 发给扩展动态注册；**绝不把 MCP schema/描述/config 写进隐藏文本**；
   - 每个贡献记录 `HiddenContextRecord { loader_node_id, kind, path?, capability_id?, capability_name?,
     injected, text?, summary{chars,sha256} }`，落盘 `data_dir/context/<hex(run)>-<hex(node)>-<hex(attempt)>.json`；
   - 继续回合仍校验/启用 Skill/MCP，但隐藏文本为空（不重复注入旧上下文）；Prompt/File 的文本快照
     `injected=false`，Skill/MCP 仍启用对应能力并记录 `injected=true`；空隐藏文本的摘要为 SHA-256("")。
5. 设置该对话的 `ConversationRuntimeOptions`：追加扩展路径（权限门之后）、`JUST_FLOW_BRIDGE_URL`、
   `JUST_FLOW_TOKEN`、`JUST_FLOW_CONVERSATION_ID`、`JUST_FLOW_TIMEOUT_MS=15000`，以及
   `--no-skills` 和每个已启用引用技能的 `--skill <path>`。选项相同幂等；不同则 just-session
   会安全关闭空闲旧 pi 进程，下次发送用同一 session_file 重启。活动/待回答对话不能改选项（`Conflict`）。
6. 在共享状态中放入本回合 `ActiveTurnConfig`（用户/节点/attempt、隐藏文本与摘要、dispatch bindings、
   MCP、mpsc sender 与 receiver），**先配置再发送**：发送会启动 pi，扩展 `session_start` 立即读取 turn-context。
7. `orchestrator.send(conversation_id, &user_text)` 返回 TurnId；发送失败则清理活动状态并返回错误。
8. 在调用线程轮询（15ms `wait_turn` 切片）：
   - 排空 dispatch mpsc：每个请求交给调用方闭包（通常是 `engine.submit_dispatch_call`），回执经 reply
     channel 回到 HTTP 线程；没有闭包时返回结构化 `Unavailable`，不假装提交成功；
   - `WaitingForInteraction`：取报告的 `pending_interactions`，构造 `WaitingForUser { interaction_id,
     prompt }`（含中文标题/目标/原因，明确“等待审批/尚未授权”或“等待回答/尚未完成”），记录等待映射，
     保留活动配置与 dispatch receiver，返回等待结果；
   - `Completed`：输出 `FlowValue::text(assistant_text)`，写入完成缓存，清理活动/等待映射并返回；
   - `Aborted/Interrupted/Failed`：清理活动状态，返回 `Interrupted { reason }`（不缓存、不谎报完成）；
   - 总超时：调用 `orchestrator.stop` 并返回 `Timeout` 错误（不伪装完成）。

## Dispatch 工具 / IPC 提交 / 一次性交付

- 只有 `request.dispatch_tools` 非空时，扩展才会注册并激活 `flow_dispatch_<dispatch_node_id>`；
  无 Dispatch 节点的会话收到空 bindings：**不新注册** flow 工具，也不把它们加入活动工具集合
  （之前回合已注册的旧 flow 工具仅从活动集合移除、保留为非活动定义，不调用取消注册）。
  Node 自测覆盖工具激活集合，Rust 测试断言 turn-context 的 `dispatch_tools` 为空且角色消息为 0。
- 工具调用经 `/flow/dispatch` 到达桥接：检查令牌/会话头、活动回合存在、`tool_name` 属于当前 bindings，
  构造 `DispatchCall { run_id, node_id, attempt_id, dispatch_node_id, target, prompt }`，发送到活动回合
  mpsc 并等待回执（最长 20 秒）。未知/非法调用返回结构化 `ok:false, errors:[...]`（HTTP 200），
  扩展转为 `isError: true` 工具结果，模型可在同回合纠正。
- 目标校验、重复填槽、空提示词、草稿落盘与“回合 Completed 时一次性提交”全部由引擎完成：
  在引擎交付 `Completed` 之前，目标角色会话不会收到任何 prompt；分发不完整时引擎把 Run 置为
  Interrupted 且不创建 Round/不触发目标。
- 引擎非 Send/Sync：闭包在调用 `execute_turn_with_dispatch` 的线程执行，`FlowSessionDriver` 直接
  借用同一 `Engine` 的 `submit_dispatch_call`，不跨线程共享引擎。

## WaitingForUser、审批/追问回答与 Stop

- `WaitingForUser` 保留活动回合配置（`active_turns`）与等待交互记录（`waiting`）。
- `waiting_interaction_ids()` / `pending_interactions()` 可查询等待点；`context_snapshot` 可追溯该回合。
- 回答方法（都在桥接上完成“回答 + 继续轮询同一 TurnId”，不是发新用户消息）：
  - `respond_approval(interaction_id, ApprovalAnswer)` / `respond_approval_with_dispatch(...)`；
  - `respond_interaction(interaction_id, InteractionResponse)` / `respond_interaction_with_dispatch(...)`。
  成功响应后移除旧等待点并轮询同一对话/回合；可能返回新的 `WaitingForUser`（再次挂起）、
  `Completed` 或 `Interrupted`；重复/过期 interaction 返回 `NotFound`，不产生新消息。
- `FlowSessionDriver::deliver_approval_answer` / `deliver_interaction_answer` /
  `deliver_waiting_answer`（interaction 回答别名）回答后调用
  `engine.deliver_user_interaction(run_id, interaction_id, outcome)` 并继续驱动其它动作。
- **回答错误传播（JA-23）**：driver 在调用桥接 `respond_*` **之前**校验：
  1. `interaction_id` 非空（`InvalidInput`）；
  2. Run 当前为 `Running`/`WaitingForUser`（`Interrupted`/`Paused` 返回 `Conflict` 并提示先恢复；
     `Completed`/`Stopped` 返回 `Conflict`）；
  3. `engine.projection(run_id).waiting_interactions` 包含该 id，且桥接 `waiting` 与引擎节点/attempt 匹配；
  4. `is_waiting_interaction_live` 确认桥接 active 回合与 just-session pending interaction 仍同时存在。
  任一失败在消费回答前返回 `NotFound`/`Conflict`/`InvalidInput`，不调用 `orchestrator.respond_*`，
  不改 Run 状态/事件/消息/pi 回合；随后有效回答仍正常。桥接 `respond_*` 自身返回的 Err（过期、
  找不到、状态冲突、超时等）现在用 `?` 原样传播，**不再**作为 `Err` outcome 交给
  `engine.deliver_user_interaction` 变成静默的 Interrupted `Ok((Interrupted, None))`。
- **消费后交付失败的可恢复策略（JA-23）**：桥接成功消费回答后，driver 先把
  `PendingInteractionDelivery { run_id, interaction_id, outcome }` 存入桥接 runtime 待交付表，
  再依次：把 Run 行从 `WaitingForUser` 预置为 `Running` → `engine.deliver_user_interaction` →
  按引擎投影对账 Run 行 → `drive`。交付阶段任一失败时结果保留在待交付表（不丢答案），
  driver 返回显式 `Unavailable`（消息含 `retry_interaction_delivery` 与原错误）；修复存储等问题后
  调用 `FlowSessionDriver::retry_interaction_delivery(run_id, interaction_id)` 重试，不会再次调用 pi；
  成功后记录清除并继续驱动。查询/手工恢复 API：
  `FlowSessionBridge::pending_interaction_deliveries()`、`pending_interaction_delivery(id)`、
  `take_pending_interaction_delivery(id)`。待交付表只在当前桥接进程内存中；跨进程崩溃后不保留
  已消费回答，重启残留等待点走下述“陈旧等待恢复”。
- **存储状态机兼容说明（JA-23 修正）**：just-store 不允许 Run 从 `WaitingForUser` 直接转 `Completed`
  （只允许先回 `Running`），而引擎 `deliver_user_interaction` 会在一次提交里完成该转换。
  driver 在交回结果前只把 Run 行的状态改为 `Running`（**保持 `updated_at` 不变**）；引擎 load_state
  仍从检查点看到 `WaitingForUser` 并在内部按等待态推进，存储允许随后的
  `Running→Completed/WaitingForUser/Interrupted`。若引擎写检查点后 `save_run` 失败（测试用
  FlakyRepo 注入），重试时引擎从检查点恢复，driver 再以引擎投影对账 Run 行（补齐
  `Running→Completed` 等合法转换），从而待交付重试可完整恢复。直接绕过 driver 调
  `engine.deliver_user_interaction` 的嵌入方仍需兼容此约束；未修改引擎或存储源码。
- 取消：`cancel_attempt(run_id, node_id, attempt_id)` 或 `cancel_conversation(conversation_id)`
  找到本桥活动回合后调用 `orchestrator.stop`，立即清理桥接 active/waiting 状态并返回 `StopStatus`；
  真正会话终态仍由 just-session 记录（`Aborted`/`Interrupted`），桥接把非成功终态映射为
  `AgentTurnOutcome::Interrupted`，取消绝不返回 Completed。重复取消返回 `NoActiveTurn`。
  Stop 后的运行时选项由 driver 在返回 Interrupted 时清理；直接调用 `cancel_*`/宿主停止的路径
  请参见“运行时选项生命周期”调用显式清理 API。

## 恢复 / 幂等语义

- `Completed` 缓存键 `(run_id, node_id, attempt_id)`（当前桥接实例内）；重复调用直接复用，
  不增加用户/助手消息、不重启 pi、不重复调用模型。
- `Interrupted` 不缓存；引擎 `continue_run` 会创建新的 attempt（`continue_interrupted=true`、
  `input=None`、同一 conversation、保留 hidden_context/dispatch_tools），桥接只向同一对话发送
  `继续`；已完成的角色 attempt 不会被引擎重新调度，其会话消息/进程调用次数不变。
- 重启恢复：使用同一 `SqliteStore`、数据目录与会话文件重建 `SessionOrchestrator` 与 bridge；
  会话历史在 store，会话文件仍在 `<data_dir>/pi/sessions/session-<hex>.jsonl`；新回合按需启动新 pi
  进程重开同一会话文件（fake pi 日志中的 pids 增长、prompts 历史累积）。
- 若历史存在而会话文件被删除/为空：返回 `Unavailable`（消息含“无法恢复”“拒绝静默新建”），
  不创建对话、不追加用户消息、不调用 pi。只有从未有历史的对话首次回合允许尚无会话文件。
- 跨重启的“已完成不重调”由引擎检查点/存储保证；桥接的内存缓存不持久化，也不需要持久化。
- **重启后的陈旧等待态（JA-23）**：等待审批/追问时桥接 `waiting` 只在进程内存，宿主关闭重开后
  新 bridge 的 waiting 表为空，just-session 的 pending 也可能已清空，但引擎投影仍可能停在
  `WaitingForUser` + 旧 `interaction_id`。`FlowSessionDriver::drive` / `continue_and_drive` /
  `recover_and_drive` 入口会扫描 `projection.waiting_interactions`，对
  `is_waiting_interaction_live(id) == false` 的陈旧等待点：
  1. 以 `Ok(AgentTurnOutcome::Interrupted { reason: STALE_WAITING_REASON })` 作为旧等待交互的结果，调用
     合法引擎交付路径 `engine.deliver_user_interaction(run_id, old_id, ...)` 标记该节点中断
     （清掉 waiting，不自动授权旧审批、不伪造 Completed）；
  2. 丢弃桥接侧对应等待状态（若仍有）；
  3. 若 Run 此时是 `Interrupted`/`Paused` 且后面还有陈旧等待点，先 `continue_run` 再处理下一个（上限 64）。
  结果语义：
  - 只调 `drive(run_id)`：返回 `RunStatus::Interrupted`、`waiting_interactions` 为空、节点
    `Interrupted`、`run.reason` 含“等待交互已失效”与 `STALE_WAITING_REASON`；不会新增用户消息、不调用 pi。
  - 调 `continue_and_drive(run_id)` 或 `recover_and_drive(run_id)`（后者先 `recover_after_restart`）：
    清理陈旧等待 → Continue → 引擎为该 Agent 生成新的 `continue_interrupted=true` attempt → 桥接只向
    同一会话发送用户消息“继续” → 正常返回 Completed 或新的等待点；已完成节点不重调。
  - 同一进程内仍存活的 WaitingForUser（bridge waiting + active + just-session pending 均在）不会被误判。
  - 宿主在重启后推荐调用 `recover_and_drive`；若先调用 `drive` 看到显式 Interrupted 投影，再调用
    `continue_and_drive` 即可恢复，不会永久停留在旧 interaction_id。
  - 若在重启后直接对旧 id 调 `deliver_approval_answer`/`deliver_interaction_answer`，会返回
    `NotFound`（提示桥接实例已无该等待点、请 recover/continue），不改变 Run/事件/消息，不把未知回答当成功。

## 运行时选项生命周期与普通聊天恢复（JA-23）

- `execute_turn_with_dispatch` 仍按对话设置工作流专属 `ConversationRuntimeOptions`（flow 扩展、
  `JUST_FLOW_*` env、`--no-skills`、`--skill <path>`），这是工作流回合运行所需。
- `FlowSessionDriver` 在每轮驱动安静后检查 Run 投影：若状态为 `Completed`/`Stopped`/
  `Interrupted`/`Paused`，自动调用 `FlowSessionBridge::clear_run_runtime_options(run_id)`，
  对 `Run.snapshot` 中所有 `NodeKind::Agent` 对话调用 `set_conversation_runtime_options(default)`：
  安全关闭空闲 pi 进程（保留 session 文件），下一次普通发送按默认配置重启并从同一会话文件续聊，
  不再带 flow 扩展/env/`--no-skills`/`--skill`，正常技能发现恢复。`Completed/Stopped` 清理失败
  会作为错误返回；`Interrupted/Paused` 若仍有其它分支等待交互导致 `Conflict`，driver 保留这些
  活动对话的选项以免掩盖投影，待 Continue/终态后再清理。
- `WaitingForUser` / `Running` 不清理（活动等待需要扩展/MCP，且 just-session 在回合运行或
  待回答时禁止修改选项）。
- 公开显式 API（宿主在直接调用 engine.stop、直接使用 bridge.execute_turn 或不经过 driver 的生命周期时使用）：
  - `FlowSessionBridge::clear_conversation_runtime_options(conversation_id)`：恢复单对话默认选项；
  - `FlowSessionBridge::clear_run_runtime_options(run_id) -> ServiceResult<usize>`：清理 Run 快照内
    所有 Agent 对话，返回处理的对话数；已删除对话跳过；任一对话仍运行/等待交互返回 `Conflict`。
  - 调用前应确保该对话 pi 回合已到终态/无 pending（cancel/stop 之后等会话终态），否则会得到
    just-session 的 `Conflict`，不会静默丢弃活动选项。
- 回归：运行后 `conversation_runtime_options` 为默认；普通发送进程的 `.argv.json` 无
  `--no-skills`/`--skill`/just-flow-tools 扩展、flow env 为空；直连桥接回合后显式清理同样恢复；
  `clear_run_runtime_options` 清理 Run 快照内对话。

## 隐藏上下文快照与审计

`context_snapshot(run_id, node_id, attempt_id) -> ServiceResult<Option<HiddenContextSnapshot>>`
优先读内存，再读 `data_dir/context/` 落盘 JSON。快照包含：

- `run_id/node_id/attempt_id/conversation_id/continue_interrupted/hidden_text_injected/combined_digest`；
- `records`：每个 Loader 贡献的 `kind`（prompt/file/skill/mcp）、`loader_node_id`、Skill/MCP 的
  capability id/name、File path（若有）、`injected`、`summary.chars`、`summary.sha256`、完整文本（MCP 为 None）。

组合摘要为实际注入隐藏文本的 SHA-256（继续回合注入文本为空，摘要为 SHA-256("")）。
这些文件位于桥接数据目录，不含模型密钥；用于诊断/追溯“当时到底注入了什么”，不替代引擎的
`LoaderContribution` 检查点。`context_snapshots` 内存映射不持锁跨 FFI，不包含 MCP 配置秘密。

## Skill / MCP 注入边界

- 技能/MCP 引用必须能在 just-catalog 的当前工作区 snapshot 找到、最终生效（`enabled()`），并出现在
  `materialize_overlay_at(Some(workspace_id), conversation_id, root)` 的 manifest 对应列表中；
  缺失（`NotFound`）、禁用（`PermissionDenied`）、被跳过/无法读取（`Unavailable`）都在配置运行选项/
  发送之前明确失败，不启动 pi、不发送消息。
- overlay 根目录：`<bridge data_dir>/overlays/<overlay_dir_name(conversation_id)>`；只写调用方目录，
  不改技能源文件。overlay 的 `settings.json` 列出所有有效启用技能路径；桥接**仅**把本回合引用的技能
  传给 pi 的 `--skill`；overlay `mcp.json` 也按 catalog 有效集合生成，桥接只把本回合引用的 MCP 配置
  发给扩展注册，不把配置写入隐藏文本或日志。
- 工作流会话固定带 `--no-skills`，因此未通过 Loader 引用并被有效 overlay 启用的技能不会被 pi 自动发现/加载；
  显式 `--skill` 仅出现在当前回合解析成功的引用上。Skill 全文同时作为隐藏自定义消息注入，以便模型
  看到完整说明；`--skill` 路径让 pi 侧技能机制可用。
- MCP 注册只做 name + overlay 中未解析引用的配置（例如 `$ENV_VAR`），扩展交给 pi 内置 MCP 连接器；
  桥接/测试不实际启动 MCP 服务器、不探测其工具。
- **已知边界**：pi 自身仍可能按 `--agent-dir` 加载用户级 `mcp.json`/其它扩展配置；我们无法在不破坏
  `registerMcpServer` 的前提下用 CLI 关闭内置 MCP 加载，因此只能保证“本桥只注册当前回合引用且有效
  overlay 的 MCP，不注入 MCP schema/配置文本”。生产装配应使用受控的 `agent_dir` 或后续工单增加
  agent-dir overlay；本工单未修改 pi 配置目录。

## JudgeRuntime

- `judge(&mut self, request: &JudgeRequest)` / `judge_request(&self, ...)`：
  1. 校验 condition 非空（`InvalidInput`）；
  2. 由 `request.run_id` 读取 Run 的工作区，调用 `SettingsService::resolve_model(workspace, request.model_ref)`；
     无可用模型直接返回其 `NotFound`/其它错误，不启动 pi、不默认 No；
  3. 从 `orchestrator.pi_supervisor().base_config()` 克隆独立 `PiConfig`：
     `session_file = <bridge data_dir>/judgements/judge-<sha16(run:node:attempt)>-<seq>.jsonl`；
     `cwd = <bridge data_dir>/judgements`（隔离项目目录）；移除所有 `JUST_FLOW_*` 环境；
     追加 `--no-tools --no-extensions --no-mcp --no-skills --no-prompt-templates --no-context-files --no-approve`；
     不注入权限门或 just-flow-tools 扩展；
  4. 启动独立 `PiSession`，RPC `set_model(provider.name, model.model_id)` 成功后才发判定提示；
  5. 提示包含条件、待判 `FlowSignal` 完整 pretty JSON（保留来源）与严格输出要求
     `{"verdict":"yes"|"no","reason":"非空中文理由"}`；
  6. 只接收 `agent_settled {aborted:false}` 前最后一条非空助手正文并交给
     `just_flow_core::parse_judge_result`；aborted/进程提前退出/超时/传输错误返回错误；
  7. 结构无效返回 `InvalidInput`（消息含“判定结果无效”）。按照 just-flow-core 的 JudgeRuntime 契约，
     **重试一次的策略由引擎决定**：引擎收到 Err 后用新 attempt（同一输入）再调用一次 `judge`，
     第二次仍无效则节点 Failed、Run Interrupted，绝不默认 No。因此整图对同一判定最多两次模型调用；
     bridge 内部不再重试，避免与引擎重试叠加成四次调用；
  8. 每次调用结束 `shutdown` 临时 pi 进程；判定会话文件保留在 `judgements/` 供诊断/测试（与聊天会话隔离）。
- 引擎收到 `JudgeVerdict` 才选择出口并向另一出口发 `Skipped`；桥接不默认 yes/no。

## FlowSessionDriver

- `new(engine, bridge)`、`engine()/engine_mut()/bridge()/bridge_mut()/into_parts()`
- `start_and_drive(StartRequest)`：启动并驱动到无动作/等待点；
- `drive(run_id)` / `drive_with_plugin(run_id, Option<&mut dyn PluginRuntime>)`：
  入口先清理陈旧等待（见“重启后的陈旧等待态”，只对桥接/会话已无活等待点的项）；随后循环
  `claim_next_action` → Agent（桥接执行并绑定分发闭包）/ Judge（`JudgeRuntime`）/ Plugin（调用注入的
  `PluginRuntime`；未提供时以明确 `Unavailable` 结果交付引擎，不静默跳过）→ `deliver_*`；
  遇到存活的 WaitingForUser 只是该节点挂起，其它独立分支继续执行；返回最终 `RunProjection`，
  并在终态/中断/暂停后清理运行时选项。
- `continue_and_drive(run_id)`：清理陈旧等待（必要时先在 Interrupted/Paused 状态 continue）→
  `engine.continue_run` → drive（中断后继续；陈旧等待会先标 Interrupted 再恢复，只发“继续”）；
- `recover_and_drive(run_id)`：`recover_after_restart` + continue_and_drive；
- `deliver_approval_answer(run_id, interaction_id, ApprovalAnswer)`、
  `deliver_interaction_answer(run_id, interaction_id, InteractionResponse)`、
  `deliver_waiting_answer(run_id, interaction_id, InteractionResponse)`（interaction 别名）：
  消费前校验 → 桥接回答并继续会话（Err 用 ? 传播）→ 暂存待交付结果 → 预置 Run 行 → `deliver_user_interaction`
  → 对账 Run 行 → 继续驱动；消费后交付失败返回可重试显式错误，答案保留；
- `retry_interaction_delivery(run_id, interaction_id)`：重试交回已由桥接消费的待交付结果（不会再次调用 pi）；
- `answer_approval(interaction_id, ApprovalAnswer)`：只返回桥接继续得到的 `AgentTurnOutcome`
  （诊断/测试，不校验/不更新引擎，也不创建待交付记录；宿主应使用上述 deliver 方法）。
- 驱动器是同步阻塞的；UI 应在后台 worker 调用，不占用 UI 主线程。`Engine` 不是 Send/Sync，驱动器
  与其同线程使用。

## 安全与资源边界

- IPC 只绑定 `127.0.0.1:0` 随机端口；只接受 POST /flow/*；请求头上限 64 KiB、正文上限 4 MiB；
  逐请求校验 64 位十六进制能力令牌（由每次桥接进程生成，不落盘；使用标准库随机键哈希+时间/进程/序号，
  作为回环能力令牌而非密码学认证）及 session header/body 一致；不支持 CORS/外部绑定。
- 请求/响应 JSON 中不含模型 API key；扩展也不读取它。桥接错误消息不拼接密钥、不日志请求体。
- 每个对话 pi 会话/进程独立（just-session），每次尝试用 `attempt_id` 隔离；分发调用只对当前活动
  `conversation_id` 的 bindings 有效，回执超时 20 秒；回合/判定总超时默认 60 秒，
  可用 `with_timeouts` 调整（测试 25/15 秒）。
- **IPC 并发与关闭清理（JA-23）**：accept 循环只负责接收并派生每连接工作线程（已完成线程在循环中
  reap/join）；某个 `/flow/dispatch` 工作线程等待引擎回执最多 20 秒时，不再阻塞其它对话的
  turn-context/dispatch 连接。等待回执按 50ms 切片检查停止标志；Drop 最后一个桥接 clone 时停止标志
  置位并依次 join accept 线程与全部连接线程，阻塞中的 dispatch 会以 `Unavailable`（“工作流桥正在关闭…”）
  迅速返回而不是等满 20 秒。慢 HTTP 客户端仍受 5 秒读写超时约束（最坏关闭等待上限为该 IO 超时）；
  进程内回归测试用真实回环 socket 证明阻塞 dispatch 期间其它连接仍即时成功且 Drop 快速退出。
- `FlowSessionBridge` 可 Clone，共享 IPC/状态/编排器/目录；`cancel_*` 可从其它线程/克隆调用；
  执行回合的线程仍须持有其 `&mut FlowSessionBridge` 且不能跨线程移动 `Engine`。
- 错误不吞：上下文/技能/MCP 校验失败、IPC 认证失败、缺 pi API、无模型、无法恢复会话、无效 Judge
  输出均返回带中文说明的 `ServiceError`；不把失败回合记成 Completed。

## 测试

```bash
cargo test --offline -p just-flow-bridge
cargo test --offline -p just-session
node extensions/just-flow-tools/test.mjs
```

`crates/just-flow-bridge/tests/`（20 个集成测试；另有 `src/ipc.rs` 1 个进程内 IPC 单元测试）：

| 文件 | 覆盖 |
|---|---|
| `dispatch_and_context.rs` | 首领+两角色+Merge 的真实引擎分发：未知目标/重复可纠正、工具回执、一次性交付（deliver 前角色 0 提示）、角色无工具暴露、batch 来源保留、完成缓存不追加消息；分发不完整→Interrupted 且角色 0 提示；两独立对话并行回合无串扰（独立 pi 进程/消息/提示）；Prompt/File/Skill/MCP 隐藏上下文与快照摘要、overlay 文件、MCP 不入文本、文件每次激活重读、禁用/缺失 Skill/MCP 在发送前报错；无 Dispatch 节点空 bindings；结构化 FlowValue 与 FlowBatch 输入保留全部字段（JSON/附件/技能/MCP 引用）与来源节点/端口 |
| `approval_continue_cancel.rs` | 受限权限审批：WaitingForUser≠Completed、无最终助手/不自动授权、approve once 在同一 TurnId 继续、重复/invalid 回答报错、Deny 分支；普通追问 input 等待→回答在同一 TurnId 完成；批处理回合崩溃→Interrupted→Continue 只发“继续”、角色已完成会话不重调/不追加、进程重开；慢回合取消→Interrupted、aborted 证据、状态清理/重复取消 NoActiveTurn |
| `judge_and_recovery.rs` | 直接 Judge：strict JSON yes/no、每次调用一次模型、无效返回 InvalidInput、无模型不启动会话、独立 judge config（无工具/扩展/MCP/Skill/模板/上下文、cwd 隔离、env 无令牌）、set_model 使用解析模型；引擎 Judge：yes 分支路由、无效一次后由引擎重试一次成功（恰好 2 次模型调用/2 个独立 judge 会话）、始终无效由引擎最多重试一次后 Failed/Interrupted（恰好 2 次模型调用、不默认 No、分支不执行）；重启后同一会话文件/历史/对话复用、缺失会话文件 fail-closed 不新建/不追加/不调用 pi |
| `hardening.rs`（JA-23） | 无效/过期/空/错 Run id 的 approval 与 waiting 回答返回 Err 且 Run 行、投影、事件日志、消息、prompt、approval sidecar 完全不变，随后有效回答正常；审批等待→关闭重开：同进程 drive 不误清、新进程 drive 把旧等待经引擎标记为 Interrupted（reason 含 STALE_WAITING_REASON，无新消息/pi 调用/自动授权），continue_and_drive 只发“继续”恢复同会话，recover_and_drive 自动执行该链路；工作流运行 argv/env 含专属选项，Completed 后自动清理，普通发送 argv 无 --no-skills/--skill/flow 扩展且 flow env 为 null，显式 clear_conversation_runtime_options/clear_run_runtime_options 同样恢复；FlakyRepo 在桥接消费回答后注入 save_run 失败：driver 返回显式 Err、答案保留在 pending_interaction_deliveries（含 Completed outcome）、pi 不重调，retry_interaction_delivery 成功完成并同步 Run 行，错误 Run id/无待交付记录显式拒绝 |
| `src/ipc.rs` 单元测试 | 真实回环 HTTP：一个 `/flow/dispatch` 等待回执 20s 时，另一对话的 turn-context 与同对话 turn-context 均快速成功；Drop server 在 <3s 内中止阻塞 dispatch 并返回 `Unavailable`（不再等满回执超时） |

`crates/just-session/tests/runtime_options.rs` 另有 1 个测试覆盖 per-conversation options：
默认/设置后的 `conversation_runtime_options` 读取、额外 `-e`/env/args 顺序、活动回合与
待回答交互时 `Conflict`、空闲改选项重启进程且保留会话文件、相同选项幂等复用进程、
未知对话读写均 `NotFound`。

`fixtures/workflow/fake-pi.mjs` 在每个进程启动时把实际 argv 与 flow env 快照
（`JUST_FLOW_BRIDGE_URL`/`CONVERSATION_ID`/`TIMEOUT_MS` 与 `TOKEN_PRESENT` 布尔，不写令牌值）
写入 `<session>.argv.json`，供运行时选项清理回归直接断言普通发送不再带工作流专属参数。

## 借鉴来源与取舍

| 来源 | 借鉴 | 本实现的取舍 / 不照搬 |
|---|---|---|
| **pi 1.12**（扩展/RPC/CLI 文档：<https://docs.earendil.com/pi/latest/rpc>） | `agent_settled` 才是可靠终态；原生动态 `registerTool`/`setActiveTools`；隐藏 custom message 不冒充用户气泡；按回合动态 MCP 注册；会话文件可持久重开 | 只以 pi 作为会话/模型载体；工作流编排、持久化、分发一次性提交、审批状态机均在引擎/just-session；不引入 pi session tree/fork/压缩；不依赖真实模型测试 |
| **OpenCode**（<https://github.com/sst/opencode>） | SQLite 持久化事件/投影、按 seq 记录与可恢复读取 | 不新增桥接事件库或复制 transcript/part 模型：持久化继续复用 JA-16 `SqliteStore` 的 FlowRepository 与 just-session 状态；桥接只做内存回合状态+诊断快照文件 |
| **Codex**（<https://github.com/openai/codex>） | 追加事件日志作为事实源、SQLite 可重建投影；重启只修复未完成尾部，已完成结果不覆盖 | 不引入 JSONL rollout 与 SQLite 双事实源：引擎检查点是工作流真相，pi session JSONL 是 pi 自身会话历史；完成后 attempt 由引擎检查点+完成缓存复用 |
| **DSH**（会话检查点/恢复实践文档） | 重启只把未完成尾部标中断、已完成结果完整保留；在副作用前落盘稳定 attempt；不自动续跑已完成会话 | 不用隐式后台续跑/压缩协议：Continue 必须显式调用，且对中断的 Agent 仅在同一对话追加“继续”；审批回答是同一 TurnId 继续而非发新消息 |
| **Temporal / LangGraph**（基线调研） | 稳定尝试键/幂等、完成步骤不重算 | 不引入工作流 SDK/运行时/图重放；不采用整图重复执行 |

## 已知边界与偏离

1. **引擎/存储等待态衔接**：driver 回答前仅把 Run 行状态置为 `Running`（保持 `updated_at` 不变），
   引擎仍从检查点看到 `WaitingForUser` 并在内部按等待态延迟提交；若引擎写检查点后 `save_run` 失败，
   待交付重试通过 `reconcile_run_projection` 以引擎投影补齐 Run 行（Running→Completed 等合法转换）。
   未修改 just-flow-engine/just-store 源码；直接绕过 driver 调 `engine.deliver_user_interaction` 的
   嵌入方仍需兼容该约束，未来 store/engine 原生支持后可移除兼容层。
2. **扩展路径**：`FlowSessionBridge::new` 的默认路径依赖编译期源码树；发布装配必须用
   `with_tools_extension` 指定打包路径。
3. **pi 全局 MCP 配置**：无法在允许使用 `registerMcpServer` 的同时关闭 pi 自带的用户级 mcp.json；
   见“Skill/MCP 注入边界”。测试只验证 referenced MCP 的 overlay 校验与注册配置，不启动真实 MCP。
4. **真实 pi 网络/模型**：所有测试用 fake pi（不联网、不调用模型）；真实 pi 1.12 的扩展加载、RPC、
   工具注册机制通过已安装 docs/代码核对，并由 `extensions/just-flow-tools/test.mjs` 直接测真实扩展 JS，
   但未在测试中启动真实 pi + 真实模型。
5. **Fake pi 与真实扩展的验证边界**：Rust 集成测试里的 fake pi 按同一 IPC 协议模拟扩展请求/回执，
   不执行 JS 扩展；扩展 JS 由 Node 自测用假 pi API 验证。两者共享协议和场景名称，但没有一个测试
   同时启动真实 pi + 真实扩展 + 真实模型（受工单“不调用真实模型/不改已安装 pi”约束）。
6. **单桥接进程能力令牌**：令牌在 pi 子进程环境里可见（扩展使用所需），不写日志/盘；本地同用户
   进程理论上可窥探环境；不是防御同用户恶意进程的边界。
7. **待交付结果仅内存**：`PendingInteractionDelivery` 存在桥接 runtime 内存中；应用进程崩溃/重启
   不会保留“已由 pi 消费但尚未交回引擎”的结果，重启后由陈旧等待→Interrupted→Continue 恢复；
   同一进程内的存储/引擎交付失败可用 `retry_interaction_delivery` 完整恢复（回归覆盖）。
8. **运行时选项自动清理范围**：仅 `FlowSessionDriver` 路径在 drive 安静返回的状态为
   Completed/Stopped/Interrupted/Paused 时自动清理；直接使用 `FlowSessionBridge::execute_turn*`
   或 `engine.stop` 绕过 driver 的宿主需在回合终态/停止后显式调用
   `clear_conversation_runtime_options` / `clear_run_runtime_options`（活动回合/待回答交互时返回
   Conflict，不会强改正在运行进程的选项）。WaitingForUser 期间保留选项是必要的，此时普通发送
   本就因 pending/运行态被 just-session 拒绝，不视为污染。
9. **IPC 关闭时延**：阻塞中的 dispatch 在 Drop 时 50ms 内感知停止并返回；若存在慢 HTTP 客户端
   卡在读写，worker join 最长受 5 秒 IO 超时约束（正常扩展/回环请求远低于该值），不会遗留进程内线程。
