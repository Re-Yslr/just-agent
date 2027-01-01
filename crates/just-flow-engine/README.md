# just-flow-engine — 确定性工作流执行引擎（JA-15）

`just-flow-engine` 把 WORKFLOW-CONTRACT §4–§5 的会话式多代理调度实现为一个纯 Rust、可恢复、无 IO 状态机。
它只依赖 `just-flow-core`（领域类型、Dispatch/Merge/Judge 纯辅助、端口 trait）与 `just-contracts`
（`ServiceError`、`Clock`）；不依赖 gpui、just-pi、just-plugin-host、just-store、子进程、网络或数据库。

## 设计来源与取舍

实现前对照了 pi 1.12、DSH、OpenCode、Codex，以及 Temporal / LangGraph 的持久执行模式；只吸收适合本仓库的部分：

| 来源 | 借鉴 | 不照搬 / 调整 |
|---|---|---|
| **pi 1.12** | `agent_settled` 才是回合终态（`agent_end` 后还可能重试/压缩/排队）；动态 `registerTool` 承载分发工具；隐藏自定义上下文而非用户气泡 | pi 是外部会话载体，不是持久化引擎；engine 不引用 pi 类型，只通过 `AgentRuntime` 端口对接 |
| **DSH** `goal-round-driver` | 轮次上限按“真正提交的轮次”计，达到上限给明确原因 `round-limit`；恢复后不自动续跑，必须显式继续 | 不引入它的 goal 状态/自动轮询；自动继续策略与本产品“只有用户点继续”冲突 |
| **DSH** `session-checkpoint-policy` / `session-auto-resume` | 在副作用前 fail-closed 落盘；在途工具结果未知时不自动重放；只续“未结束/被中断”的会话，不续已完成会话，不独立续子代理 | 我们的被中断 Agent 必须收到用户消息“继续”，而不是 Codex/DSH 式静默恢复或长提示文本；engine 只携带 `continue_interrupted` 语义 |
| **OpenCode**（V2 session contract） | 输入先耐久入队再调度；逻辑步骤与物理尝试分离；执行前写 claim；启动时对账残留运行中步骤而不是盲目重放；明确不承诺 provider/tool 恰好一次 | 不把整张图做成事件日志重放或 process-local runner；本实现把所有恢复状态嵌入检查点，由 `FlowRepository` 保存 |
| **Temporal / LangGraph** | 完成结果不再执行；副作用用稳定键幂等；节点级持久写入避免已完成分支重算 | 不引入工作流 SDK/运行时；LangGraph 的“从中断节点开头重跑”与“已完成对话不重调、被中断对话只发继续”冲突，故不采用 |
| **Codex** | thread/turn ID、预期 turn ID 防止过期更新、恢复区分 completed/interrupted/failed | 不引入其 rollout/审批模型；引擎只按 ADR 0002 的确定性/继续语义实现 |

一句话取舍：**借鉴回合终态、先落盘后副作用、稳定 attempt 幂等、显式继续与轮次对账；不引入外部运行时、事件溯源复杂度、自动后台续跑或单对话子代理模型。**

## 模块地图

| 文件 | 内容 |
|---|---|
| `src/model.rs` | 公开值类型（`StartRequest`、`EngineAction`、`DispatchCall/Ack`、`RunProjection`、日志/等待视图）与内部持久化 `RunState` |
| `src/engine.rs` | 公开 `Engine` API、加载/提交检查点、投影生成（节点/轮次/日志/等待交互） |
| `src/scheduling.rs` | 调度扫描、Loader/Relay/Merge/Judge/Agent/Plugin 处理、Dispatch 提交、结果交付与继续恢复 |
| `src/driver.rs` | 同步测试/嵌入用 `FlowDriver`：认领动作并调用注入的 runtime trait 对象 |
| `src/loader.rs` | `LoaderFileReader` 端口、`StdLoaderFileReader`、`SystemClock`（实现 `just_contracts::Clock`） |
| `tests/engine_tests.rs` | 32 个集成测试：内存 repository + 脚本化 fake Agent/Judge/Plugin/FileReader/Clock，记录所有调用并断言幂等与次数 |

## 接入顺序（给持久化 / 网关 / 插件 / 应用）

1. **JA-16 存储**实现 `FlowRepository`：地图/Run 用 `just-flow-core` 结构持久化，`create_run` 在事务中保证每工作区至多一个活跃 Run，`append_checkpoint` 原子且对相同 `(run_id, kind, attempt_id)` 幂等。
2. **装配 Engine**：
   - `Engine::new(Box::new(repo), Box::new(clock))`（内置六类节点）；
   - 有插件节点时用 `Engine::with_node_types(repo, clock, registry)`，`registry` 必须包含 JA-17 注册的插件描述符；`start` 会严格校验并求有效图，随后把 `EffectiveGraph`、节点 `NodePorts` 和快照写入检查点，之后地图编辑不再影响本 Run；
   - 可选 `.with_file_reader(Box<dyn LoaderFileReader>)` 注入 File Loader 读取器（测试用 fake，生产用默认 `StdLoaderFileReader`）；相对路径用 `StartRequest::with_workspace_root` 解析。
3. **启动**：`engine.start(StartRequest::new(run_id, workspace_id, instruction).with_max_rounds(可选).with_workspace_root(可选))`。只创建 Run/快照、准备首领首个回合（含 Loader 贡献与启动说明），并写出检查点；不直接调用任何 runtime。
4. **应用启动恢复**：对上次留下的活跃 Run 调 `engine.recover_after_restart(&run_id)`（或 `recover_active_after_restart(workspace_id)`）。它把 `Running` / 带在途调用的 `Paused` 标为 `Interrupted`，**不会**签发任何动作或自动后台续跑；等待用户点「继续」。
5. **执行循环**（真实网关可异步）：
   - `engine.claim_next_action(&run_id)` 原子认领最早 Queued 动作并先写 claim 检查点；
   - `EngineAction::Agent(req)`：网关实现 `AgentRuntime`，同一 `conversation_id` 跑一次完整回合，**只有可靠终态（如 pi `agent_settled`）才返回 `Completed`**；回合中分发工具调用走第 6 步；`WaitingForUser` 只暂停该节点；最后 `engine.deliver_agent_outcome(run_id, attempt_id, outcome)`；
   - `EngineAction::Judge(req)`：调用 `JudgeRuntime::judge`，结构化无效以 `Err` 返回，`engine.deliver_judge_outcome`；
   - `EngineAction::Plugin(req)`：调用 `PluginRuntime::invoke`，必须按 `(run_id,node_id,attempt_id)` 幂等，结果交 `engine.deliver_plugin_outcome`。
6. **分发工具通道（JA-18）**：`claim_next_action` 返回的 `AgentTurnRequest.dispatch_tools` 列出本次可暴露工具（`flow_dispatch_<dispatch_node_id>`）与固定 targets。模型每次调用工具，网关转成 `DispatchCall` 调 `engine.submit_dispatch_call(call)`：
   - 成功返回 `DispatchCallAck { remaining_targets, complete }`，桥接层据此写工具结果让模型继续补齐；
   - 未知目标/重复填槽/空提示词返回 `Vec<ServiceError>`（`invalid_input` / `conflict`），**不修改草稿、不触发下游**；
   - 草稿每次落盘。回合结束 `deliver_agent_outcome(Completed)` 时引擎才校验并一次性提交新轮次；漏发则进入 `Interrupted` 并保留草稿。
7. **用户交互恢复**：`AgentTurnOutcome::WaitingForUser { interaction_id, prompt }` 写入节点/投影的 `waiting_interactions`。用户回答后由网关在同一会话继续，再把继续得到的回合结果通过 `engine.deliver_user_interaction(run_id, interaction_id, outcome)` 交回；**此路径不带 `continue_interrupted`，不会发送“继续”**。等待节点不阻塞其他独立分支。若 Run 当前为 `Interrupted`，本方法返回 `conflict` 并保留等待点，必须先 `continue_run` 恢复；不会静默接受或丢弃用户回答。
8. **暂停/继续/停止**：UI 调 `pause` / `continue_run` / `stop`；查询 `projection` 或 `projection_for_workspace` 渲染节点/轮次/日志/等待点。
9. **同步测试或简单嵌入**可用 `FlowDriver`：`FlowDriver::new(engine, Box<dyn AgentRuntime>, Box<dyn JudgeRuntime>, Box<dyn PluginRuntime>)`，`driver.start(`…`)` / `continue_run` / `drain` 会认领动作、调用 runtime 并交付结果，直到安静。需要实时分发工具时，像测试那样手动 `claim → submit_dispatch_call → execute/deliver`。

## 状态机与关键语义

### Run / 节点 / 轮次

- `RunStatus`：`Running`、`WaitingForUser`、`Paused`、`Interrupted`、`Completed`、`Stopped`。
  - `WaitingForUser`：没有可运行/在途动作，但至少一个节点在等用户回答/审批；其他分支仍可推进。若仍有活动分支，Run 保持 `Running`。
  - `Interrupted`：出错、回合中断、Agent`Err`、分发漏发、或重启恢复；保留全部已完成状态，可继续。**在 Interrupted 期间仍接受与 InFlight action 匹配的 Agent/Judge/Plugin 迟到完成结果**（正常更新 attempt、节点、日志与检查点），但不调用 `advance`、不把 Run 改回 `Running`；这些结果在 Continue 后参与求值，已完成节点不会重调。
  - `Completed`：首领已给出无 dispatch 调用的最终答复，且所有已触发分支都解析完（无 Queued/InFlight、无 Running/Waiting 节点）。
  - `Stopped`：用户停止的终态；不提供继续，再次运行由调用方用新 `run_id` 调 `start`。
- 节点投影 `NodeRunState`：快照中每个节点都有状态与中文 `detail`；被旁路节点为 `Bypassed`，被屏蔽无法旁路的节点为 `Skipped`（并写明 `BlockedReason`）；未触发的启用节点通常 `Idle`，收到部分入边时为 `WaitingInput` 并显示已收到/缺少几条；`Failed`/`Interrupted`/`WaitingForUser` 解释原因。
- 轮次 `Round`：每次提交的启用 Dispatch 生成一轮（`round_id = "<run_id>:r<ordinal>:<dispatch_node_id>"`）。轮次状态由目标角色实例实时计算：有目标失败/中断即 `Failed`/`Interrupted`，全部目标完成/跳过即 `Completed`，否则 `Running`。`Run.round` 为最近已提交轮次序号。

### 调度算法（`scheduling.rs`）

- 启动只准备首领（根轮次，显式触发，输入 `StartInstruction`）；之后每个 effective-graph 中收到全部数据入边的节点，按“有效节点顺序 → 轮次顺序”确定性扫描、一次处理第一个就绪节点并从头再扫，直到不动点。
- **有效图**在启动时由 `effective_graph_with_types` 求得并持久化：Bypass relay 的上游直接连下游；被移除的节点（如被屏蔽的 Merge/Judge/Dispatch、无法一一对应的节点）不产生输出，相关边不进入等待；Context 边不参与数据等待，Dispatch 的目标输出边也不被当作普通数据触发（Dispatch 自己按目标名单交付）。
- 普通 Agent 输出沿所有非 Context、非 Dispatch 目标（且源不是 Dispatch）的有效出边广播，同一轮次的值累积在目标节点的 arrivals 中；下游等全部有效数据入边在同轮次到齐才触发。已触发分支与首领最终答复都要解析完后才 `Completed`。首领给出最终答复后，不再因环回的入边重新激活首领。
- 全部入边为 `Skipped`：Agent/Judge/Plugin 不执行，节点 `Skipped` 并把 `Skipped` 送往其输出（Judge 两个出口、Plugin 所有声明输出）；Relay 透传 `Skipped`；Merge 输出 `Skipped`。任何必需入边为 `Failure`：节点不执行并阻塞（Merge 记 `merge_blocked`），Run 进入 `Interrupted`。**阻塞求值每次 Continue 都会重新生成新 attempt 与记录**：移除被阻塞实例但保留持久化 arrivals，重新 aggregate/求值；若同一 Failure 仍在，Run 仍为 `Interrupted`，reason/新检查点/日志解释原因，不会静默成功。
- **Agent**：每次激活（含首次、分发目标、汇合后的首领）新建一个 `(node, round)` 实例。准备时按有效 Context 边顺序物化 Loader 贡献、构建 `DispatchToolBinding` 与草稿、生成稳定 `attempt_id` 与 `AgentTurnRequest`（`hidden_context` 与 `input` 分离），入队并写检查点。正常回合的 `input` 只会是 `StartInstruction`、`DispatchPrompt`、`Value` 或 `Batch`；Loader 永不写入用户输入。
- **Relay**：单入边原样透传（不改值/不丢 JSON）；多入边按边序组成 `FlowBatch`（展开 `Batch`，过滤 `Skipped`）；全跳过输出 `Skipped`。Relay 是确定性步骤，无独立检查点种类，其结果随触发它的已提交步骤检查点落盘。
- **Merge**：等同一 `round_id` 的所有有效数据入边，调用 `just_flow_core::aggregate_merge_inputs`；按入边顺序（`order`，同序按 `edge_id`）输出带来源 `FlowBatch`，`Skipped` 不入批；全跳过输出 `Skipped`；失败入边使 Merge `Failed` 并阻塞、Run `Interrupted`。每次 Merge 执行（含 Continue 重算）都生成新 attempt，阻塞写 `Merge` 检查点 `phase=merge_blocked`。根轮次入边 `round_id=None`。
- **Judge**：仅将原值/批值的副本送往判定对应出口（yes/no），另一口在 arrivals 中注入 `Skipped`。`JudgeRuntime` 返回 `Ok(JudgeVerdict)` 才完成；`Err` 视为无效（结构化解析失败由 JA-18 运行时负责返回 `Err`），引擎最多重试一次（换新 attempt、同一输入），第二次仍失败则节点 `Failed`、Run `Interrupted`，**绝不默认 No**。判定结果 `verdict/reason` 记录在节点 detail 与 `Judge` 检查点 `detail`；选中的信号本身是未改动的原值副本（`FlowSignal` 没有额外元数据字段）。
- **Loader**：四种 `LoaderConfig` 物化为 `ContextContribution`。Prompt 直接取配置文本；File 在**每次 Agent 激活前**经 `LoaderFileReader` 读取当前 UTF-8 文本（相对路径基于启动时的 `workspace_root`；失败使该激活失败、节点 `Failed`、Run `Interrupted`、不调用 Agent）；Skill/MCP 产生能力引用（技能说明/MCP 工具接入由网关与 catalog 负责，不把 MCP schema 灌入消息文本）。每份贡献都写 `LoaderContribution` 检查点，保存完整文本快照（`detail.contribution`、`detail.snapshot_text`）。
- **Plugin**：触发时按输入端口分组传入 `PluginNodeInput.values`，生成 `PluginNodeRequest` 并入队；只接受声明过的输出端口，未返回的端口按 `Skipped` 处理，未知/重复端口视为插件失败。成功写 `PluginResult` 检查点并向各输出口广播。
- **Bypass**：完全复用 `just-flow-core :: effective_graph_with_types`，引擎不自行重算。禁用 relay 经旁路后上游值直达下游；被移除的 Dispatch/Judge/Merge 不暴露工具、不等待、不输出（见测试）。

### Dispatch 与轮次上限

- 草稿按目标固定名单与提交历史保存在当前 Agent 实例中（`drafts`、`called_dispatches`）。**每次** Dispatch 工具调用都写 `Dispatch` 检查点：成功填槽 `phase=draft_update`，未知目标/重复填槽/空提示词等被拒绝的调用也会先记入 `called_dispatches` 并写 `phase=draft_rejected`（键 `<agent_attempt>#draft:<dispatch_node>:<seq>`），草稿槽保持不变。因此“调用过但 0 槽/仅失败调用”的回合结束时仍进入 `dispatch_incomplete`，不会被误判为从未调用分发工具而直接 `Completed`。
- 回合 `Completed` 时，对本回合调用过的所有 Dispatch 节点校验 `validate_complete`：
  - 全部填齐 → 按目标固定顺序，为目标生成 `AgentInput::DispatchPrompt`；创建新 `Round` 并写入目标轮次；写入 `Dispatch`、目标 Loader、`PromptDelivery` 检查点后，动作才对调度可见（即“一次性交付”）；
  - 任一调用的 Dispatch 缺发/非法 → 整个代理激活 `Interrupted`（`phase=dispatch_incomplete`），保留已完成回合输出与草稿，不创建 Round、不向任何目标发送。
- 目标角色按地图中唯一的显示名找到启用 Agent；若目标节点被屏蔽则跳过该目标（屏蔽节点不执行），其他目标照常。Dispatch 节点永不临时创建 Agent，也绝不广播。
- **轮次上限**：`Run.max_rounds` 默认 32（`StartRequest::with_max_rounds` 覆盖，0 拒绝）。计数单位是**已提交的 Dispatch 轮次**（一个轮次对应一次 Dispatch 节点提交；同一回合调用两个 Dispatch 节点就是两轮）。内部工具步、子代理、Judge 重试、插件/代理的物理重试都不计入轮次。提交前检查 `已有轮次 + 本次待提交轮次 > max_rounds`：若超出则**不创建新轮次/不发送提示词**，保留填齐的草稿，在安全点把 Run 置为 `Paused`，`reason` 明确写明“已达到最大轮次上限（N 轮）”。首领在最后一轮后不再分发而是给最终答复时仍可正常 `Completed`；Continue 在未调整上限前仍停在安全点，不会偷偷多跑一轮。

### Pause / Stop / Continue（ADR 0002）

- **Pause**：立即停止认领新动作。
  - 若没有在途（InFlight）调用：直接 `Paused`，保留 Queued 动作。
  - 若仍有在途调用：Run 保持 `Running`，`reason="暂停请求：等待当前已发起的调用到达安全点"`，`claim_next_action` 返回 None；在途 Agent/Judge/Plugin 的结果仍被接收、完成节点并写检查点，但**不推进新调度、不提交新分发**。最后一个在途结果落盘后切为 `Paused`（`reason="用户暂停"`）。`RunProjection.queued_actions / in_flight_actions` 让 UI 判断是否已到安全点。
- **Stop**：立即 `Stopped`、`reason="用户停止"`、写 `finished_at`；清除暂停请求，忽略后续尝试结果与草稿，`claim_next_action` 永远 None，`continue_run` 返回 `invalid_input`。后续若要再跑，停止后用相同地图、新 `run_id` 调 `start`。**终态投影过滤**：`queued_actions`/`in_flight_actions` 归零、`waiting_interactions` 清空；仍为 `Running`/`WaitingForUser` 的节点投影为 `Interrupted` 并写明“用户停止”，未完成轮次投影为 `Interrupted`；状态快照仍保留供审计，但不会对外声称仍有在途/等待工作。
- **Continue**：
  - `Running` / `WaitingForUser`：幂等返回当前投影（不新增动作/不重调）。
  - `Completed` / `Stopped`：返回错误（终态不可继续）。
  - `Paused`：清除暂停、恢复调度；不重调已完成内容，不发送“继续”。若暂停前代理回合已完成、分发草稿齐全，则在此时一次性提交新轮次。
  - `Interrupted`：按下表分类恢复；重复调用幂等。

| 中断时的状态 | Continue 动作 |
|---|---|
| 已完成 Agent/Judge/Plugin/Merge 或已有结果；以及 Interrupted 期间已接受的迟到 `Completed` | 不变，绝不重调；不发送“继续”，不重判 |
| 被认领后未返回的 Agent（含中断、Agent`Err`、分发漏发） | 新 attempt，`continue_interrupted=true`、`input=None`、同 `conversation_id`、保留 `hidden_context`/`dispatch_tools`/`drafts`；**同一对话由网关追加用户消息“继续”** |
| 已返回中断的 Agent 或运行时 `Err` | 同上（不再把原任务作为新用户消息重发） |
| Agent 在 Loader 准备阶段失败，从未发起对话 | 新 attempt、`continue_interrupted=false`、按持久化原始 `input` 重算完整激活（重新读 Loader） |
| 尚未被认领的 Queued 动作 | 保持原动作，不变成继续回合；继续后正常认领 |
| 被认领后无结果的 Judge / 两次无效后失败的 Judge | 从持久化输入重新排队判定（新 attempt、重试预算重置） |
| 被认领后无结果的 Plugin / 失败 Plugin | 同一 `PluginNodeRequest`、**同一 `attempt_id`** 再入队，插件宿主按幂等键返回同一逻辑结果或避免重复副作用 |
| WaitingForUser 的节点 | 保持不变，等待用户回答；不等同 Interrupted，不发“继续”；若此时 Run 为 Interrupted，`deliver_user_interaction` 返回 `conflict`，恢复后等待点仍可回答 |
| 持久 `Failure` 阻塞的 Merge | 移除阻塞实例，从持久化 arrivals 重新 aggregate；新 attempt + 新 `Merge` 检查点 `phase=merge_blocked` + 新日志；同一 Failure 仍在则 Run 仍 `Interrupted` 且 reason 解释阻塞 |
| 持久 `Failure` 阻塞的下游 Agent | 移除阻塞实例，从持久化 arrivals 重新求值；仍被阻塞则生成新 attempt + `AgentTurn` 检查点 `phase=blocked_by_input` + 日志，Run 仍 `Interrupted`（Judge/Plugin 同理写各自 kind；Relay 无独立 kind，但 Run 原因/日志仍记录）；若 Failure 已被新入边覆盖则正常激活 |

`Engine` 不保存跨调用内存状态：每个方法从 repository 的 `Run` 与最新检查点恢复。因而不存在“旧 Engine 对象缓存未更新”的问题，重启/重建只需复用同一 repository。

### 检查点协议（关键）

- 每个检查点的 `payload` 形如：

```json
{
  "engine": "just-flow-engine/state",
  "version": 1,
  "phase": "completed | prompt_delivery | dispatch_committed | claimed | waiting_user | invalid_try | failed | ...",
  "detail": { "...事件与可回看的快照/结果..." : true },
  "state": { "engine_version": 1, "run": { "...": "..." }, "nodes": { "...": "..." }, "...": "..." }
}
```

- **每条检查点都内嵌写入该事务最终态 `RunState`**；最后一条带标记的检查点就是完整可恢复状态（含有效图、节点端口、每轮 arrivals/实例、草稿、动作、attempts、rounds、日志、`next_checkpoint_seq` 等）。因此任意一条检查点都足以恢复，repository 不需要额外引擎表；未来存储可用大文本引用优化体积，但当前语义不依赖外部可变数据。
- 同一事务的多个语义检查点（如 AgentTurn + Dispatch + PromptDelivery）都在返回/暴露动作前顺序写入；即使中途崩溃，先写入的那条已包含最终态，重复调用由状态幂等与稳定检查点键兜底。检查点序号在 Run 内单调递增（中途异常可能留空洞）。
- **幂等键**：repository 按 `(run_id, kind, attempt_id)` 去重。最终语义结果用逻辑 attempt ID（例如 `AgentTurn` 完成、`Judge` 的完成/最终失败、`PluginResult` 完成、`Merge` 结果、`Dispatch` 提交）；生命周期/辅助快照带后缀键，例如 `<attempt>#claim:<seq>`、`<attempt>#waiting:<seq>`、`<agent_attempt>#draft:<dispatch_id>:<seq>`、`<agent_attempt>#loader:<loader_id>:<idx>`、`<attempt>#failure:<claim_seq>`、`<attempt>#retry:<continue_seq>`。因此**不要假设每条 `CheckpointKind::AgentTurn`/`Judge` 都是成功终态**，请看 `phase`。插件重试复用逻辑 attempt 作为请求的 `attempt_id`，符合核心端口幂等约定。
- 检查点种类覆盖契约要求：`AgentTurn`、`Dispatch`、`PromptDelivery`、`Merge`、`Judge`、`LoaderContribution`、`PluginResult`。Relay 和无 Loader 的 Agent 准备没有对应语义种类，其状态随相邻语义检查点保存；引擎不伪造额外种类。阻塞重算使用新 attempt：Merge 写 `merge_blocked`，Agent/Judge/Plugin 写 `phase=blocked_by_input`，并追加 attempts 与日志。
- **时间戳**：`Engine::clock` 注入 `just_contracts::Clock`；每次变更通过 `updated_at = max(now, previous+1)` 保证单调，控制操作（pause/stop/continue/recover）先更新 `Run` 的时间戳，加载时据此覆盖检查点中的旧控制状态（`state.pause_pending` 以恢复出的暂停请求 reason 推断）。
- **控制日志说明**：`just-flow-core::CheckpointKind` 没有控制/Run 种类，因此 `pause`、`stop`、`recover_after_restart` 不创建独立检查点，而是通过 `Run.status`、`reason`、`finished_at`、`updated_at` 持久化控制状态（下次 `load_state` 以时间戳覆盖）。`RunState.logs` 只在检查点事务中随 `state` 持久化：控制调用即时返回的投影会包含本次控制说明日志，但若该调用没有写任何检查点，跨重启后这些控制日志不保证保留；此时以 `Run` 的状态/原因/时间为准（见风险与未解决项）。

## 给 UI / 集成的说明

- `RunProjection` 直接提供：`run`（状态、原因、快照、轮次、最大轮次、时间）、`nodes`（快照顺序的 `NodeRunState`，含中文 `detail`）、`rounds`、`attempts`、`logs`（每条附节点/轮次/attempt/中文说明）、`waiting_interactions`、`final_answer`、`queued_actions`、`in_flight_actions`。
- 历史 Run 可按 `run_id` 查 `projection`；`FlowRepository::load_run`/`load_checkpoints` 足以恢复终态与日志。工作区当前活跃 Run 用 `projection_for_workspace`（无活跃返回 None）。
- `EngineAction` 是唯一出站工作载体；动作只有在对应准备检查点全部写入后才可被 `claim_next_action` 认领。
- `AgentTurnRequest` 字段含义完全沿用 `just-flow-core`：`continue_interrupted=true` 时 `input=None`，网关**只能**向该 `conversation_id` 追加一条文本恰为“继续”的用户消息再收完回合；`continue_interrupted=false` 时按 `input` 正常投递。`WaitingForUser` 不是 Completed，不能把审批等待当授权通过。

## 已知边界与未解决风险（交付时如实报告）

- **Stop 的取消是引擎语义，不是 runtime 取消 API**：`just-flow-core` 的 `AgentRuntime/JudgeRuntime/PluginRuntime` 没有 cancel 方法。`stop` 立即置 `Stopped` 并忽略后续结果；投影会过滤在途/等待（计数归零、等待清空、未完成节点显示中断），但状态快照仍保留审计用实例/动作。调用方/网关必须用自己的取消机制中止已认领的 pi/插件调用，否则后台工作可能继续消耗但不影响引擎终态。
- **控制日志的持久性边界**：pause/stop/recover 的即时日志不保证跨重启保留（原因/状态是持久的）；如 UI 需要永久审计每次控制动作，应由调用方在写入 Run 的同一外层事务/事件日志中记录，或后续扩展核心检查点协议。
- **持久 Failure 阻塞的重算不是自动修复**：Continue 会按 Lead 口径生成新 attempt、从持久化 arrivals 重算并追加检查点/日志，但 Failure 来自已完成上游的输出时，单靠重算通常仍会阻塞（Run 保持 `Interrupted` 并给原因）；每次 Continue 都会新增尝试/记录（不会静默成功）。需要改变上游输出或新建 Run；若需要“不可恢复错误直接返回 Err”的 API 另开需求。
- **真实副作用的恰好一次需要适配层配合**：engine 只保证自身动作/交付次数和检查点幂等。真实 pi 会话追加消息与检查点不在同一事务；`claim_next_action` 先写 claim 再调用 runtime，恰好覆盖“已认领未执行”的崩溃窗口会把该回合当被中断并让对话收到“继续”。若进程在 claim 后、真正投递前崩溃，会话里可能并没有原任务；这是已文档化的保守恢复边界。网关应按尝试/回合键去重并将无法恢复的会话结构化报告。
- **WaitingForUser 的审批 waiter 由网关负责恢复**：引擎只保存 `interaction_id/prompt/attempt` 和节点等待状态；若应用重启丢失了 pi 的审批等待，JA-18 需要重新挂起同一交互或明确报告，不能静默当作完成/继续。
- **插件幂等键依赖插件宿主**：引擎在 Continue 后给插件同一 `(run_id,node_id,attempt_id)`，但如果进程在插件产生副作用后、结果落盘前崩溃，只能由插件宿主/协议按该键保证不重复副作用；引擎不假称端到端恰好一次。
- **Judge 元数据位置**：原值副本完整送入对应 yes/no 口；`verdict/reason` 在 `Judge` 检查点与节点 detail 中，不在 `FlowSignal` 内（核心 `FlowSignal` 没有元数据字段）。若 UI 需要在信号上显示判定元数据，应读检查点/投影或后续在核心协议扩展。
- **轮次上限口径**：按已提交 Dispatch 轮次计（不是首领模型调用次数/工具步）；上限检查在提交新 Dispatch 前。若产品希望“达到 32 个首领回合即暂停”或需要在 Paused 时提升上限的公开 API，应另开需求/在接入层调整；当前没有修改 `max_rounds` 的接口，Continue 在上限未变时仍停在安全点并说明原因。
- **Loader 文件 IO 由引擎通过注入端口触发**：引擎 crate 本身不直接读文件系统（默认 `StdLoaderFileReader` 仅作为可选注入实现），相对路径必须传 `workspace_root`；Skill/MCP 只产生引用，技能说明与 MCP 工具接入留给 JA-18/catalog。File 读取失败后 Continue 会重新读取，不会复用失败快照。
- **FlowDriver 不处理实时分发工具回调**：它是同步便利层，`execute_turn` 内没有回调引擎的入口。实时分发需使用事件式 API（先 claim，工具调用走 `submit_dispatch_call`，再 deliver）；异步 pi 网关同样应走事件式 API，不要在一个被锁住的 Engine 调用里阻塞等待回合。
- **初版无历史 Run 列表/分页/按工作区枚举**：核心 `FlowRepository` 只提供 `load_run/active_run`；按 ID 查询历史已支持，列表留给 JA-16 扩展。
- **未实现 UI/SQLite/真实网络/插件进程**：这些分别属于 JA-14/16/17/18；本 crate 不引入它们也不提交 `Cargo.lock`。

## 验证

在 worktree 根目录运行：

```text
cargo fmt --all -- --check
cargo test --offline -p just-flow-engine
cargo clippy --offline -p just-flow-engine --all-targets -- -D warnings
git diff --name-only main...HEAD
```

`cargo test --offline -p just-flow-engine` 当前为 32 个集成测试全部通过，覆盖：首领+两角色两轮、无 Dispatch 广播、Dispatch 未知/重复/漏发/草稿继续、**失败 Dispatch 工具调用被记住（仅未知/空 prompt 也进入 dispatch_incomplete）**、Merge 乱序/跳过/全跳过/失败、**持久 Failure 阻塞的 Merge 与下游 Agent 在 Continue 时生成新 attempt/检查点/日志重算**、Judge yes/no/无效重试/两次失败不默认 no、Loader 顺序/隐藏上下文/文件变化/失败恢复、Bypass/屏蔽节点、启用 Relay 透传、等待用户时独立分支继续、**Interrupted 期间接受兄弟迟到 Completed 且 Continue 只继续真正中断的节点**、**Interrupted 时用户交互交付返回 conflict、等待节点跨 Continue 保留**、Pause 安全点/Stop（含终态投影过滤）、中断继续仅发一次“继续”且已完成调用次数不增、Agent 错误、插件失败重试同幂等键、轮次上限默认 32 与配置暂停、重复回调/Continue/Start 幂等、应用重启恢复、快照不受地图编辑影响、FlowDriver 注入三个 runtime 端口。
