# JA-30 验收文档 — Goal 目标引擎与 DSH 式对话回退（含文件检查点）后端

- 工单：`.scratch/just-agent-uplift/issues/30-goal-rewind.md`
- 分支：`ticket/30-goal-rewind`；工作树：`D:/Project/just tree/30-goal-rewind`
- 工作树创建基线：main `063e9c2`（含 JA-26、JA-27）；开工前轮询到 JA-25 合入 main（merge commit `c8795a4`，含 JA-25/28/29），已在 worktree 执行 `git merge main --no-edit`（fast-forward），实际实现基线 `c8795a4`。
- 允许路径：`crates/just-contracts/**`、`crates/just-store/**`、`crates/just-session/**`、`crates/just-pi/**`、`crates/just-workbench/**`、`crates/just-settings/**`、`docs/acceptance/30-goal-rewind.md`。
- 本次返修（在初始提交 `49b79a1` 之上）实际改动：`just-session`、`just-store`、本验收文档；未改动 `just-contracts`/`just-pi`/`just-workbench`/`just-settings`、UI 全部 crate、`just-app/**`、`just-desktop`、根 `Cargo.toml`、`Cargo.lock`、`README`、`just-flow-*` 等（`Cargo.lock` 保持未修改/未提交）。

## 1. 设计依据（本机参考实现，只读）

- DSH `@deepseek-ai/dsh-goal`（`src/types.ts` / `domain.ts` / `fold.ts` / `index.ts`）：单会话持久目标、`active|paused|blocked|complete` 四相、`roundsStarted/maxGoalRounds`、compare-and-set revision、create 可替换 complete 目标、resume 需未耗尽上限、clear 墓碑、activation（armed/disarmed）为进程本地不持久化；create/edit/pause/resume/complete/block/clear 状态机。
- DSH `dsh-goal-round-driver`（`src/index.ts` / `src/prompt.ts`）：agent idle 且 goal active+armed 时排入 `<goal_round>` 保留提示词（`Objective: JSON(目标)`、`Round: n/max`），仅已准入回合消耗计数；上限耗尽以稳定代码 `round-limit` 阻塞；取消目标回合 ⇒ 暂停，取消无关回合 ⇒ 仅 disarm；重启/恢复后 active 目标保持 disarmed，必须显式 resume。
- DSH `dsh-tool-goal`（`src/index.ts`）：模型通过 `get_goal` / `create_goal` / `update_goal` 工具改状态；`blocked` 需要连续 `blockedAfterConsecutiveRounds=3` 个 goal rounds 且非空 `blocked_reason`，持久化代码 `model-reported`；`complete` 可在 goal round 立即生效。
- DSH `dsh-command-goal`：`/goal <objective|clear|edit|pause|resume>` 的人类入口与 create 可替换 complete 的语义。
- `dsh-rewind-plugin`（`README.zh.md`、`docs/DETAIL.zh.md`、`lib/index.js`）：就地回退到更早用户消息、同窗口内完成、不新建分支；会话日志 append-only 遮蔽（权限/模型上下文与渲染对话同时撤回）；目标原文回填输入框；文件检查点追踪 `write`/`edit`/`apply_patch`、首次触碰基线、消息边界检查点、每会话最近 100 个、SHA-256/内容去重、单文件 8 MiB、符号链接跳过、原子写、逐文件失败不中止整轮。
- 本机 pi 1.12.0（`%APPDATA%/npm/node_modules/@earendil-works/pi-coding-agent`）：`docs/rpc-commands.md`、`docs/session-format.md`、`dist/modes/rpc/rpc-mode.js`、`dist/bundle/chunks/chunk-I52WLI6IL.js`（运行宿主 `fork` 实现）。确认：
  - `get_entries` 返回 append 顺序全部条目 + `leafId`；活动上下文 = 从 `leafId` 沿 `parentId` 回溯到根的路径；
  - RPC `fork(entryId)` 默认 `position="before"`：要求条目是活动分支上的 `message/user`，`targetLeafId = entry.parentId`，`createBranchedSession(targetLeafId)` 生成**只含目标之前路径**的新 pi 会话文件（`parentSession` 头指向原文件），运行宿主随后切换到新会话；返回 `{ text, cancelled }`；
  - `get_state` 返回当前 `sessionFile`；`get_fork_messages` 列出可 fork 用户消息。

## 2. 数据库迁移（schema v6 ← v5）

`just-store` 的 `SCHEMA_VERSION` 从 5 升到 6，新增纯 SQL 迁移 `goal_rewind_backend`（全部为新建表/索引，旧库无损升级）：

```sql
CREATE TABLE goals (                    -- 每会话至多一行（conversation_id 主键，ON DELETE CASCADE）
  conversation_id, id UNIQUE, objective, phase CHECK(active|paused|blocked|complete),
  revision >= 1, rounds_started >= 0, max_rounds BETWEEN 1 AND 256,
  blocked_reason_json, last_error, stop_reason, created_at, updated_at,
  CHECK (rounds_started <= max_rounds), CHECK ((phase='blocked') = (blocked_reason_json IS NOT NULL))
);
CREATE TABLE goal_history (             -- append-only 审计（create/edit/pause/resume/complete/block/clear/round_started/round_rolled_back/disarm）
  id AUTOINCREMENT, conversation_id, goal_id, revision, operation, snapshot_json, created_at
);
CREATE TABLE rewind_markers (           -- append-only 回退遮蔽标记；同一会话同一 target 唯一
  id AUTOINCREMENT, conversation_id, target_user_entry_id, target_pi_entry_id, target_round_index,
  target_text, mode CHECK(conversation|conversation_and_files), hidden_entry_ids_json,
  hidden_turn_ids_json, files_json, session_path_before, session_path_after, created_at,
  UNIQUE(conversation_id, target_user_entry_id)
);
CREATE TABLE file_tracking (            -- 首次触碰基线（每会话每相对路径一行）
  conversation_id, path, baseline_exists, baseline_blob, baseline_size, first_touch_at, PRIMARY KEY(conversation_id, path)
);
CREATE TABLE file_blobs (               -- 检查点内容去重（SHA-256 十六进制，不引入新外部依赖）
  conversation_id, hash CHECK(length=64), content BLOB, size, created_at, PRIMARY KEY(conversation_id, hash)
);
CREATE TABLE file_checkpoints (         -- 消息边界检查点（sequence 每会话 1 起；每会话保留最近 100 个）
  id AUTOINCREMENT, conversation_id, sequence, user_entry_id, turn_id, created_at,
  UNIQUE(conversation_id, sequence), UNIQUE(conversation_id, user_entry_id)
);
CREATE TABLE file_checkpoint_entries (  -- 某检查点时每个已追踪文件的状态（存在/不存在 + blob/size）
  checkpoint_id REFERENCES file_checkpoints(id) ON DELETE CASCADE, path, exists_flag, blob_hash, size,
  PRIMARY KEY(checkpoint_id, path)
);
```

- v1→v6、v2→v6、v3→v6、v4→v6、v5→v6 升级均保留既有断言并更新为 v6（迁移列表追加 `goal_rewind_backend`）；旧会话没有目标/标记/检查点（`get_goal=None`、列表为空）。
- 所有会话级数据随 `conversations` 删除级联清理（goal/历史/标记/追踪/blob/检查点）；删除工作区仍只删 DB 注册。

## 3. Goal 目标模式（公共类型、状态机、API）

### 3.1 `just-contracts` 类型（`src/goal.rs`，`lib.rs` 重导出）

```rust
pub const DEFAULT_GOAL_MAX_ROUNDS: u32 = 32;
pub const MIN_GOAL_MAX_ROUNDS: u32 = 1;
pub const MAX_GOAL_MAX_ROUNDS: u32 = 256;
pub const GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS: u32 = 3;

pub enum GoalPhase { Active, Paused, Blocked, Complete }        // label_zh(): 进行中/已暂停/已阻塞/已完成
pub enum GoalActivation { Armed, Disarmed }                     // Default=Disarmed；label_zh(): 自动续跑中/已停止续跑
pub struct GoalBlockReason { pub code: String, pub message: String }
pub enum GoalOperation { Create, Edit, Pause, Resume, Complete, Block, Clear, RoundStarted, RoundRolledBack, Disarm }
pub struct Goal {
    pub id: Id, pub conversation_id: Id, pub objective: String, pub phase: GoalPhase, pub revision: u64,
    pub rounds_started: u32, pub max_rounds: u32,
    pub blocked_reason: Option<GoalBlockReason>, pub last_error: Option<String>, pub stop_reason: Option<String>,
    pub created_at: Timestamp, pub updated_at: Timestamp,
}
pub struct GoalView { pub goal: Goal, pub activation: GoalActivation, pub remaining_rounds: u32, pub can_resume: bool }
impl GoalView { objective(), phase(), rounds_label(), is_drivable() }
pub struct GoalHistoryEntry { id, conversation_id, goal_id, revision, operation, goal: Option<Goal>, created_at }
pub fn normalize_goal_objective(&str) -> ServiceResult<String>      // trim、非空、≤4000 字符
pub fn normalize_goal_max_rounds(u32) -> ServiceResult<u32>         // 1..=256
pub fn goal_view(Goal, GoalActivation) -> GoalView
```

新增可选字段全部 `#[serde(default)]`；`GoalView`/`Goal`/`GoalHistoryEntry` round-trip JSON 有单测（含缺省字段旧 JSON 解析）。

### 3.2 语义与状态机（对齐 DSH `fold.ts`/`index.ts`）

| 操作 | 前置 | 结果 |
|---|---|---|
| `create_goal(conv, objective, max_rounds?)` | 无当前目标，或当前目标 `Complete` | 新 Goal ID、revision=1、phase=Active、rounds_started=0、max_rounds 默认 32；activation=Armed；旧 Complete 行被替换（历史保留） |
| `edit_goal(conv, rev, objective?, max_rounds?)` | 修订匹配；至少一个字段 | 改目标文本/上限（新上限 ≥ rounds_started）；phase/blocked_reason/activation 不变；revision+1；保持时间单调 |
| `pause_goal(conv, rev)` | 修订匹配；phase=Active | Active→Paused；revision+1；activation=Disarmed；stop_reason=`user-stopped` |
| `resume_goal(conv, rev)` | 修订匹配；phase∈{Active(Disarmed), Paused, Blocked}；rounds_started < max_rounds | →Active；revision+1；activation=Armed；清除 blocked_reason/stop_reason/last_error |
| `complete_goal(conv, rev)` | 修订匹配；phase∈{Active, Paused, Blocked} | →Complete；revision+1；Disarmed；stop_reason=`user-completed` |
| `block_goal(conv, rev, code, message)` | 修订匹配；phase=Active；code lower-kebab-case、message 非空 | →Blocked（带原因）；revision+1；Disarmed；stop_reason=`blocked` |
| `clear_goal(conv, rev)` | 当前目标存在且修订匹配 | 删除当前行；`goal_history` 写入 `Clear` 墓碑（revision+1，snapshot=null）；运行态 `goal=None` |
| 自动回合计数 `RoundStarted` | goal Active + Armed；round = rounds_started+1 ≤ max_rounds | rounds_started=round；revision 不变；写 history |
| 回合启动失败回滚 `RoundRolledBack` | 刚预占的 round == rounds_started | rounds_started 回退 1；revision 不变；随后 `Block(queue-failed)` |

- 错误为结构化 `ServiceError`，message 以稳定代码开头：`GOAL_ALREADY_EXISTS`(Conflict)、`GOAL_NOT_FOUND`(NotFound)、`GOAL_STALE_REVISION`(Conflict)、`GOAL_INVALID_OBJECTIVE`/`GOAL_INVALID_MAX_ROUNDS`/`GOAL_INVALID_EDIT`/`GOAL_INVALID_BLOCK_REASON`(InvalidInput)、`GOAL_INVALID_TRANSITION`/`GOAL_STALE_ROUND`/`GOAL_ROUND_LIMIT`(Conflict)。
- `Complete` 后 `resume`/`pause`/`block` 均 Conflict；`Complete` 后 `edit` 保持 Complete；`create` 可替换 Complete；`clear` 后 `get_goal=None`，可重新 create。
- **不会静默回滚**：所有变更先做状态机/CAS 校验，再在一个 SQLite 事务里更新 `goals` 并追加 `goal_history`；`edit` 只改定义不动计数/激活；`complete`/`clear` 后没有隐式复活。
- activation（armed/disarmed）**只存在于进程内 `RuntimeState.goal`**：`ensure_session` 每次加载/重启/重开一律 `Disarmed`，`Goal` 持久字段不含 activation。
- `just-store` 原始 API（`crates/just-store/src/goal_rewind.rs`）：`get_goal`、`insert_goal`（Complete 可替换）、`replace_goal`（revision CAS）、`set_goal_rounds`（不改 revision，≤上限校验）、`set_goal_stop_info`（不改 revision）、`clear_goal`（CAS + 墓碑）、`list_goal_history`。

### 3.3 `SessionOrchestrator` 公共 API（`just-session`）

```rust
pub fn goal(&self, conversation_id: &str) -> ServiceResult<Option<GoalView>>;
pub fn goal_history(&self, conversation_id: &str) -> ServiceResult<Vec<GoalHistoryEntry>>;
pub fn create_goal(&self, conversation_id: &str, objective: &str, max_rounds: Option<u32>) -> ServiceResult<GoalView>;
pub fn edit_goal(&self, conversation_id: &str, expected_revision: u64, objective: Option<&str>, max_rounds: Option<u32>) -> ServiceResult<GoalView>;
pub fn pause_goal(&self, conversation_id: &str, expected_revision: u64) -> ServiceResult<GoalView>;
pub fn resume_goal(&self, conversation_id: &str, expected_revision: u64) -> ServiceResult<GoalView>;
pub fn complete_goal(&self, conversation_id: &str, expected_revision: u64) -> ServiceResult<GoalView>;
pub fn block_goal(&self, conversation_id: &str, expected_revision: u64, code: &str, message: &str) -> ServiceResult<GoalView>;
pub fn clear_goal(&self, conversation_id: &str, expected_revision: u64) -> ServiceResult<()>;
```

- 每次动作真实落库并写 `goal_history`，在会话事件流发布 `SessionEventKind::GoalChanged { operation, goal: Option<GoalView> }`（clear 时 `goal=None`），并持久化会话 journal。
- `SessionSnapshot` 新增 `#[serde(default)] goal: Option<GoalView>`（无目标 None）；`snapshot.goal` 与 `goal(conv)` 一致。
- `create_goal` / `resume_goal` / `edit_goal`（当目标仍 Armed+Active）会调用后台线程 `maybe_auto_continue` 尝试立即续跑；其它操作不会。

### 3.4 自动续跑触发、终止检测与所有边界

**触发条件（后台 `maybe_auto_continue`，不阻塞 pi 事件线程）**：
1. 会话在 store 中存在、`origin == Main`、未归档、未删除，且不是工作流会话（见下「工作流会话隔离」）；
2. 该会话 `live.action` 锁内检查：无活动回合、无 pending 交互（空闲）；
3. 目标存在且 `phase == Active && activation == Armed`；
4. `rounds_started < max_rounds`：否则以稳定代码 `round-limit` 将目标 `Active→Blocked`（stop_reason=`round-limit`，中文消息「目标已达到配置的 N 轮自动续跑上限…」），**停止自动继续**，不再发送；
5. 否则 round = rounds_started+1，渲染 `<goal_round>` 提示词，走与 `send` 相同的 `send_locked` 路径（同一会话、同一 pi 进程、正常用户条目/回合/流式事件/历史/等待接口，不新建会话、不新建侧栏条目）。

**调度时机**：
- 回合以 `agent_settled { aborted:false }` 成功结束（`Completed`）后，`handle_agent_settled` 返回触发标记，pi 事件线程结束后向 `just-goal-<conversation_id>` 后台线程派发 `maybe_auto_continue`；
- `create_goal` / `resume_goal` / `edit_goal`（目标可驱动时）主动派发一次；
- 其它时间不主动推进（Waiting/Failed/Aborted/Interrupted 均不触发）。

**计数口径**：计数在 `send_locked` 创建回合时（pi prompt 之前）以 `RoundStarted` 写入并持久化；若 pi 拒绝/超时/handled 启动失败，`fail_turn_start` 回滚计数（`RoundRolledBack`）并把目标以 `queue-failed` 阻塞；`max_rounds` 绝不因重启/回退重置。

**终止检测（无假工具名）**：pi RPC 桥没有宿主侧工具注册通道，Just 也不存在 `get_goal`/`create_goal`/`update_goal` 工具；因此采用工单允许的**提示词 + 解析约定**（不是虚构工具调用）：
- `<goal_round>` 提示词包含目标 JSON、`Round: n/max`、DSH 的「以当前工作区/工具结果/持久状态为准、先验证再声称完成」指令，并明确状态协议：
  - 最终回复最后一个非空行必须恰为 `<goal_status>complete</goal_status>` 表示目标已达成；
  - 阻塞时最后一个非空行恰为 `<goal_status>blocked</goal_status>`，紧邻其上一行 `<goal_reason>具体阻塞原因</goal_reason>`；
  - 其余继续工作写 `<goal_status>continue</goal_status>`。
- `goal::parse_goal_status_signal` 只读取**最终助手回复的最后一个非空行**（正文中提及标记不会误判）；`complete` 仅在当前回合是目标回合且 revision 匹配（或普通用户回合无 tag）时生效 → `Complete`（stop_reason=`model-completed`）；`blocked` 仅当目标回合 revision 匹配、`rounds_started >= 3`（`GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS`）、原因非空时生效 → `Blocked(code="model-reported", message=原因, stop_reason="model-blocked")`，未达 3 轮/缺原因视为 continue。
- 这是 DSH 工具协议的可验证替代语义：`complete/blocked` 解析有单元测试与 fake pi 端到端测试；不声称存在 `get_goal/update_goal` 工具。

**工作流会话隔离（返修）**：`just-flow-bridge` 代码未改，由两个既有/新增信号识别工作流会话：
- 运行期信号：flow bridge 在每个节点回合前调用既有 `set_conversation_runtime_options` 注入环境变量 `JUST_FLOW_CONVERSATION_ID=<会话 id>`（run 结束才清理）；orchestrator 直接读取该运行时选项；
- 持久化信号：`just-store` 新增 `conversation_bound_to_workflow(conversation_id) -> ServiceResult<bool>`，扫描所有工作区地图 `flow_maps.document_json` 与活跃 Run（`status IN (running, waiting_for_user, paused, interrupted)`）的快照 `flow_runs.snapshot_json`，反序列化 `WorkflowDocument` 并检查任一 agent 节点的 `conversation_id()` 是否等于该会话；终态 Run（Completed/Stopped）不计入；损坏 JSON 行跳过。
- `maybe_auto_continue` 遇工作流会话直接返回，不排自动轮次；`send_locked` 拒绝携带 Goal 标记的工作流回合（`Conflict`）；`handle_agent_settled` 对工作流会话只做普通回合落账，不解析 Goal 标记、不修改目标、不自动续跑。可在工作流会话创建/查看/暂停/清除目标，但 rounds 保持 0；工作流会话里的普通 `send`/`send_with_mode` 行为不变。工作流隔离判断在 store 查询出错时记录日志并按非工作流继续（不让数据库瞬时错误阻断普通回合落账）。

**模型/供应商错误回合判定（返修）**：`message_end` 读取 `stopReason`/`errorMessage`：`errorMessage` 非空，或 `stopReason == "error"`（即使没有 `errorMessage`，合成错误「模型返回错误终态（stopReason=error）」）均判为错误回合；`stopReason == "aborted"` 记为中止标记。错误回合的流式助手/思考条目状态置 `Error`（正常为 `Complete`）；`handle_agent_settled` 产出 `last_turn.outcome=Failed`、`last_turn.error=错误`、会话状态 `Error`，并停用目标续跑（`disarm_goal_locked`：phase 保持 `Active`，`stop_reason="turn-failed"`，`last_error=错误`，`rounds_started` 不变），`handle_agent_settled` 返回不触发自动续跑。普通回合失败同样停用目标续跑且 `rounds_started=0`。新回合创建（`send_locked`/`send_with_mode`）与助手 `MessageStart` 会重置错误标记，后续成功重试清除旧错误；`handle_process_exited`/`interrupt_active_turn_locked`/`fail_turn_start` 清空中止/错误标记。

**不自动继续 / 停用 / 暂停规则**：
| 情形 | 处理 | stop_reason / 结果 |
|---|---|---|
| 回合 `Completed` 且可驱动 | 派发下一轮 | 达上限→Blocked(`round-limit`) |
| 回合 `Failed`（模型错误终态，含普通回合与目标回合） | 停用续跑（phase 仍 Active，不调度下一轮；普通回合 rounds 不变/目标回合已计数） | `turn-failed` + last_error=错误 |
| 目标回合启动失败（pi 拒绝/超时/handled） | 回滚计数 + Blocked | `queue-failed`（code 同） |
| 回合 `Aborted` 且是目标回合（用户 Stop/取消） | `Active→Paused`，停用 | `user-stopped` |
| 回合 `Aborted` 且是普通回合 | 仅停用（phase 仍 Active） | `turn-aborted` |
| 用户 `stop()`/`abort()` | 同步处理：目标回合→Paused；普通回合→Disarmed | `user-stopped` |
| 回合 `Interrupted`（进程退出/关闭会话/崩溃恢复） | 停用（phase 仍 Active） | `turn-interrupted` + last_error |
| `WaitingForInteraction`（审批/追问） | 不触发；目标保持 Armed；解除后回合 `Completed` 才继续 | — |
| 目标 `Paused`/`Blocked`/`Complete`/已清空 | 不驱动 | — |
| `origin != Main`（Side/Subagent） | 不驱动（可创建/查看目标但 rounds 保持 0） | — |
| 工作流会话（运行时 `JUST_FLOW_CONVERSATION_ID` 或 store 地图/活跃 Run 绑定） | 不驱动、不解析 Goal 标记（可创建/查看目标但 rounds 保持 0） | — |
| 会话归档（`set_conversation_archived(true)`） | 停用续跑 | `archived` |
| 会话删除 | 级联删除目标/审计/回退/检查点 | — |
| 重启/重开/崩溃恢复 | 加载目标为 `Disarmed`，不自动触发；需显式 `resume_goal`（耗尽上限时 resume 返回 Conflict） | — |
| `rewind_conversation` | 停用续跑（目标回合被中断时先 Paused，否则 Disarmed）；计数不重置 | `rewind` |

**并发与“用户优先”规则**：
- 每个会话的 `send` / `send_with_mode` / `stop` / Goal 变更 / 自动续跑共用 `live.action` 互斥锁：单会话串行，不会重复或乱序。
- 回合 `Completed` 后调度线程与用户发送竞争：若用户发送先拿到 action 锁并创建新回合，自动续跑随后看到 `current_turn_id.is_some()` 直接放弃（用户优先；该用户回合完成后再续跑）；若自动回合已先开始，此时用户 `send` 返回结构化 `Conflict`（不会插入自动回合中间/不会重复），用户可停止/暂停目标或等待本轮完成；`send_with_mode(Steer/FollowUp)` 仍可在自动回合运行中按 JA-25 语义引导/排队。
- 编辑目标（revision+1）使进行中目标回合的完成/阻塞标记因修订不匹配而失效；自动链在新修订上继续。pause/complete/block/clear 立即令 `is_drivable()==false`，已排队线程不会再启动新回合。

## 4. Rewind 对话回退与文件检查点

### 4.1 `just-contracts` 类型（`src/rewind.rs`）

```rust
pub const MAX_REWIND_FILE_CHECKPOINTS: usize = 100;
pub const MAX_CHECKPOINT_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub enum RewindMode { Conversation, ConversationAndFiles }      // label_zh(): 仅回退对话/回退对话和文件
pub enum RewindFileAction { Restore, Delete }                    // label_zh(): 恢复内容/删除新建文件
pub struct RewindFileChange { path, absolute_path, action, checkpoint_exists, current_exists, checkpoint_bytes, current_bytes, description_zh }
pub struct RewindFileSkip { path, code, reason_zh }              // code: outside_workspace/symlink/too_large/no_workspace/invalid_path/not_a_file/no_backup
pub struct RewindFilePreview { available, checkpoint_id, reason_zh, changes, skipped }
pub struct RewindFileFailure { path, message_zh }
pub struct RewindFileReport { applied, available, reason_zh, restored, deleted, unchanged, skipped, failed } // not_requested()
pub struct RewindGhostRound { round_index: u32, entry_id: String, step_count: u32 }
pub struct RewindState { reverted_entry_ids, ghost_rounds, marker_count, full_history_available } // Default: full_history_available=true
pub struct RewindPreview { conversation_id, target_user_entry_id, target_round_index, target_text, mode,
    hidden_entry_ids, hidden_turn_ids, hidden_count, last_visible_entry_id, is_running, active_turn_id,
    pending_interaction_count, requires_interrupt, requires_confirmation, files, note_zh }
pub struct RewindMarker { id, conversation_id, target_user_entry_id, target_pi_entry_id, target_round_index,
    target_text, mode, hidden_entry_ids, hidden_turn_ids, files, session_path_before, session_path_after, created_at }
pub struct RewindResult { conversation_id, marker_id, target_user_entry_id, target_pi_entry_id,
    target_round_index, target_text, mode, hidden_entry_ids, hidden_turn_ids, hidden_count,
    interrupted_turn_id, session_path_before, session_path_after, files, rewind: RewindState, note_zh }
```

`just-session::types` 另增 `RewindHistory { conversation_id, entries: Vec<TranscriptEntry>（全部，含被撤回）, hidden_entry_ids, markers }`。

### 4.2 `SessionOrchestrator` Rewind API

```rust
pub fn rewind_preview(&self, conversation_id: &str, target_user_entry_id: &str, mode: RewindMode) -> ServiceResult<RewindPreview>;
pub fn rewind_conversation(&self, conversation_id: &str, target_user_entry_id: &str, mode: RewindMode) -> ServiceResult<RewindResult>;
pub fn rewind_state(&self, conversation_id: &str) -> ServiceResult<RewindState>;
pub fn rewind_history(&self, conversation_id: &str) -> ServiceResult<RewindHistory>;
```
- `target_user_entry_id` 是 Just `TranscriptEntry::User` 的条目 id（如 `user-3`），必须是当前**可见**用户条目；不存在→NotFound，非用户消息→InvalidInput，已回退/已隐藏→Conflict(`REWIND_ALREADY_APPLIED`)。
- `rewind_preview` 完全只读（不启动 pi、不写库/盘、不改会话）；`RewindMode::Conversation` 时 `files.available=false` 且 `reason_zh="仅回退对话模式，不涉及文件"`；文件模式 `requires_confirmation=true`；任何运行/等待状态 `is_running=true, requires_interrupt=true, active_turn_id/pending_interaction_count`。
- 取消/未确认 = 不调用 `rewind_conversation`，无任何副作用（预览不改盘/不改会话已测）。
- 会话事件：隐藏每个条目发布 `SessionEventKind::EntryRemoved { entry_id }`（UI 本地模型既有分支会移除该展示条目）；`session_path` 变化发布 `ConversationUpdated { conversation }`；结果发布 `SessionEventKind::RewindApplied { result }`；持久 journal 保存这些事件。
- `SessionSnapshot` 新增 `#[serde(default)] rewind: RewindState`，且 `entries` 为**过滤后的可见条目**（隐藏条目只保留在 store/`rewind_history`，不再出现在快照/`messages()` 中）；`conversation.id` 不变。

### 4.3 真实模型上下文撤回（不是只隐藏 UI）

执行 `rewind_conversation`（持有该会话 `action` 锁）：
1. 重新校验目标在当前可见条目中，计算隐藏计划：目标及之后**所有当前可见条目**（追加顺序）；`target_round_index` 为该用户消息在全部用户消息中的 1 起序号（含历史隐藏项，回退后不重排），`visible_target_index` 为该用户消息在当前**可见**用户条目中的 1 起序号（`HiddenPlan` 新增字段）。回退后继续发送新消息时，已隐藏条目不在可见条目也不在 pi 活动分支中，两者不再相等；`target_round_index` 仅用于稳定展示/审计/幽灵轮次序号，pi 对齐、数量校验与 fork 目标一律使用可见序号；`hidden_turn_ids` 升序去重。
2. 若会话运行中或存在 pending 交互：向 pi 发送真实 `abort` 并等待响应，再在 `live.cv` 上等待回合进入终态（上限 `REWIND_QUIESCE_TIMEOUT=5s`；超时返回 `Timeout` 且不回退）；pi 进程未运行/abort 发送失败时走本地 `interrupt_active_turn_locked` 标记 `Interrupted`；随后清理残留 pending（审批按拒绝、`InteractionResolved{cancelled}`、reconcile 状态）。被中断回合 id 写入 `RewindResult.interrupted_turn_id` 与 `note_zh`；目标回合被中止时 Goal 按 §3.4 暂停。
3. 启动/复用该会话的 pi 进程；调用 `get_entries(None)`，按 `leafId` 沿 `parentId` 重建活动分支并提取 `message/user` 序列（`rewind::pi_user_entries`，检测缺失 id/环）。
4. 将 pi 活动分支用户消息与本地可见用户条目按顺序对齐：数量必须等于当前可见用户消息数，否则返回 `Unavailable`（「pi 会话与本地记录不一致…已取消回退」），不猜测、不回退。目标 pi entry = 第 `visible_target_index` 个。
5. 调用 pi RPC `fork(entryId=目标用户消息)`（pi 1.12.0 默认 `position="before"`）。pi 以目标父条目为叶创建**新 pi 会话文件**（`parentSession` 指向旧文件，内容只含目标之前路径）并把当前运行宿主切到新会话；返回 `{text, cancelled}`。若扩展取消（`cancelled:true`）→ Conflict，无任何状态变更。
6. `get_state` 读取新 `sessionFile`；再次 `get_entries(None)` 构造新活动分支并**断言用户消息数 == visible_target_index - 1**（即目标及其后内容确实不在 pi 活动上下文）；数量不符或读取失败 → 不提交本地状态，尝试 `switch_session(旧路径)` 回滚，返回结构化 `Unavailable`。
7. 提交：`ConversationMeta.session_path` 切到新 pi 会话文件（同一 `ConversationMeta.id`，store 落库 + `ConversationUpdated`）；向 `rewind_markers` 插入 append-only 标记（含隐藏 id、目标原文、目标 pi 条目、新旧路径、文件报告）；运行时追加 marker、更新隐藏集合、发 `EntryRemoved`/`RewindApplied`；持久化会话 journal。
8. 重启/重开：`ensure_session` 从 `rewind_markers` 重建隐藏集合；`build_pi_config` 通过 `PiSupervisor::build_config_with_session` **使用 `conversation.session_path` 作为 `--session`**（新增 API；默认仍为原 `session_file_for` 路径），所以重启后的 pi 打开的是 fork 出的新文件，模型实际看不到被撤回内容。旧 pi 文件保留在磁盘作为完整历史归档（append-only，不删改）；仅 `delete_conversation` 会删除当前 `session_path` 文件，历史 fork 文件不自动删除（见限制）。
9. 目标原文：`RewindResult.target_text`（以及 preview/marker）返回该用户消息原文，供 UI 回填输入框；不自动重发。

**append-only 与幂等**：Just transcript 条目从不删除/修改；回退只向 `rewind_markers` 追加一行并记录被隐藏 id 列表。第二次回退到更早可见消息时，隐藏集合 = 当时所有可见且位于目标之后（含上次回退后新增）的条目；新发送的条目不在旧 marker 的隐藏列表里，因此可见。同一目标再次回退被 `plan_hidden`（已隐藏→Conflict）与数据库唯一索引 `ux_rewind_markers_target` 双重拒绝。

**回退后新增消息可再次回退（返修）**：本地稳定轮次序号与 pi 活动分支可见序号分离后，`rewind_then_new_message_can_be_rewound_again` 端到端验证：u1,u2,u3 → 回退到 u2（隐藏 u2,a2,u3,a3，snapshot 剩 u1,a1）→ 发送 u4（pi 文件只含 u1,u4，不含 u2/u3）→ 再回退到 u4：`target_round_index=4`（稳定展示序号）、`visible_target_index=2`（pi 对齐，fork `e3` 之前，新 pi 路径不含 u4），隐藏清单仅 u4/a4，`marker_count=2`，幽灵轮次序号 [2,3,4]；随后发送 u5，pi 文件含 u1/u5、不含 u2/u3/u4。

### 4.4 文件检查点

**追踪范围**：仅主对话（`origin == Main`）的编辑类工具 `write`、`edit`、`apply_patch`（精确名，对齐 DSH `TRACKED_TOOLS`）；`write`/`edit` 从参数 `file_path`/`path`/`file`/`target` 取路径；`apply_patch` 解析 `*** Add File:`/`*** Update File:`/`*** Delete File:`/`*** Move to:` 行。不备份整个工作区；不追踪子代理/侧边会话（各自会话独立存储，也不为它们创建检查点）；未由这些工具触碰的文件不追踪。

**首次触碰**：pi `tool_execution_start` 事件到达时（`handle_tool_start` 之前）对尚未追踪路径读取当前磁盘状态并写 `file_tracking` 基线（存在→内容 blob SHA-256 + 字节数；不存在→`baseline_exists=0`）；已追踪路径不覆盖首次基线。若路径越界/是符号链接/不可读 → 跳过并在会话里推一条 Warning Notice（不静默）；超 8 MiB → 基线存在但不备份内容。

**消息边界检查点**：每次通过 `send` 或 `send_with_mode` 空闲路径创建新用户回合（含自动 Goal Round）时，在 pi prompt 之前对该会话所有已追踪文件重新读取磁盘状态并写 `file_checkpoints` + `file_checkpoint_entries`（存在→当前 blob/大小；不存在→existence=0），并以该用户条目 id 为键。内容按 SHA-256 去重（自实现 SHA-256，无新外部依赖）。捕获失败不阻塞发送，但以 Warning Notice 暴露。

**上限与清理**：每会话保留最近 100 个检查点（`FILE_CHECKPOINT_RETENTION`）：插入第 101 个起事务内删除 `sequence <= 新序号-100`（级联删条目），随后删除不再被任何保留检查点条目或 `file_tracking` 基线引用的 blob（基线仍引用的 blob 保留）。检查点/基线/blob 随会话删除级联清理。

**恢复口径（对齐 DSH「以备份为唯一标准、只动真正不一致的文件」）** — `ConversationAndFiles` 恢复到目标用户消息**发送之前**的检查点：
- 对每个路径：若目标检查点有条目 → 目标状态取检查点条目；否则若该路径首次触碰时间 ≥ 该检查点时间（即目标回合或之后才首次被编辑工具触碰）→ 目标状态取首次触碰前基线（基线不存在⇒目标为不存在）；否则忽略。
- 对照当前磁盘（大小 + SHA-256）：目标存在且有备份且当前不存在/内容不同 → `Restore`（原子写回备份字节）；目标不存在且当前存在 → `Delete`（删除该工具创建的文件）；一致 → 不改动（报告 `unchanged`）；备份缺失（>8 MiB 或读取失败）→ 跳过（`no_backup`）；当前/目标路径越界、变符号链接、变目录 → 跳过（规划阶段既有的路径级跳过仍只记入 `skipped`/`unchanged`，不算事务失败）。
- **事务化恢复与失败补偿（返修）**：应用阶段先为每个计划改动文件在同目录用 `fs::copy` 备份当前内容（当前不存在则无备份，`.just-rewind-bak-*.tmp`）；随后逐个应用 `Restore`/`Delete`（`Delete` 遇 `NotFound` 视为 `unchanged`）。任一文件恢复失败（例如目标 blob 在 `file_blobs` 中缺失、写入/删除失败）→ 立即用备份把本批次**已经改动**的文件逐一回滚为恢复前内容（删除本文件备份/新建文件），报告 `applied=false` 并把失败记入 `failed`，整次回退取消：pi fork 切回旧会话，对话条目、隐藏集合、`session_path`、回退标记均不提交，返回 `Unavailable`（「文件恢复失败，已回滚本次文件改动并取消回退：…」）；回滚自身异常时保留备份并在错误中给出。`restore_files` 失败返回 `Box<FileRestoreFailure>`（避免大错误类型）。
- **提交与回滚边界**：全部文件应用成功后返回 `FileRestoreStart::Applied(FileRestoreTransaction)`，备份保留到数据库提交：`update_conversation`（新 `session_path`）、`insert_rewind_marker` 与内存态更新在同一提交步骤中，任一步失败 → `rollback` 把全部已改文件恢复为恢复前内容、还原会话元数据、`rollback_pi_fork` 切回旧 pi 会话并返回错误；仅当数据库与运行时状态都成功后 `commit` 才删除备份（`FileRestoreTransaction` 的 Drop 在未提交时自动回滚，防止早期返回泄漏改动）。
- 未追踪文件绝不会被删除或改动；不追踪/不恢复子代理改动；不触碰符号链接目标。
- `rewind_preview` 用同一规划函数（只读）列出 `changes`（路径+动作+检查点/当前是否存在与字节数+中文说明）和 `skipped`；`rewind_conversation` 执行时重新规划并恢复，报告 `restored`/`deleted`/`unchanged`/`skipped`/`failed`。
- 目标回合没有检查点（早于功能、会话无工作区、捕获失败、已超过 100 被清理）→ 规划阶段即返回 `NotApplied`（`available=false` + 明确 `reason_zh`，未触碰磁盘）；`ConversationAndFiles` 仍完成对话回退并在 `RewindResult.files.applied=false`、`note_zh` 与 marker 中记录，不会假装恢复了文件。该「无可应用检查点」分支与上面「应用失败/提交失败」的事务回滚分支语义不同。

**路径安全**：只允许工作区内路径。相对路径相对工作区根；绝对路径规范化后必须在工作区内；`..` 弹出超出根/绝对越界 → `outside_workspace`；词法规范化后逐段检查符号链接（最终文件或中间目录）→ `symlink`；对最深已存在祖先 `canonicalize` 并再次校验仍在规范工作区根内（拦截 junction/重解析点逃逸，Windows 大小写不敏感比较）；目录/根路径 → `not_a_file`；空路径/含 NUL → `invalid_path`；无工作区/工作区不可用 → `no_workspace`。

**原子写与限制（返修）**：恢复写备份时在目标同目录创建 `.just-rewind-<pid>-<seq>-<nanos>.tmp` → 写入并 `sync_all` → 直接 `rename` 覆盖目标（同目录保证同卷，无跨设备 rename）。若直接替换失败且目标是普通文件 → 先把原文件 `rename` 为同目录 `.just-rewind-bak-*.tmp` 备份，再 `rename` 临时文件到目标；成功后删除备份。若第二次 `rename` 失败 → 立即把备份 `rename` 回原路径恢复原文件，恢复也失败则保留备份并在错误中返回备份路径；目标是目录等非普通文件时不移动它而直接返回首错。**已彻底移除旧实现「Windows 覆盖失败时先 remove 再 rename」的破坏性回退**，任何失败路径都不会先删原文件而丢数据。临时/备份文件失败会清理（`replace_file_with` 与事务 Drop）。单文件上限 8 MiB（超过不备份不恢复、预览跳过）；每会话 100 检查点；近期检查点与基线共享去重 blob，无独立全局容量上限；不备份目录/符号链接/硬链接特殊处理（符号链接跳过，硬链接按普通文件读内容）。

**已知语义边界**：
- 首次触碰基线在 Just 收到 `tool_execution_start` 事件时读取，而 pi 已开始执行工具；相比 DSH 的 `tools/execute` 前置钩子存在极短竞态窗口（极端情况下可能读到工具已写入的内容）。测试用 fake pi 在事件后延迟写文件以确定性验证；未在真实 pi 上验证该竞态概率。
- 恢复执行时重新对照当前磁盘（无 preview→confirm 的 head/hash CAS）；若预览与确认之间文件被外部修改，以确认时的当前状态重新规划并恢复为检查点内容。
- 事务失败回滚覆盖磁盘文件、会话元数据/回退标记与 pi 会话切换；若回退前为清理运行中回合触发了真实 interrupt/abort，该回合不会因后续文件恢复失败而复活（已中止的回合不可撤销）。
- 回退隐藏不会改变 `last_turn`（最近回合报告仍保留）与 `export_conversation_markdown`（仍导出持久化的全部条目，含被隐藏内容；`context_usage` 对未运行会话的本地统计也基于全部条目）；UI 渲染应以 `snapshot.entries` 为准，审计用 `rewind_history`。

## 5. 测试与验证（实际命令）

全部 `--offline`，无真实外网模型调用；使用 fake pi、临时 SQLite 库、临时工作区。

```text
cargo fmt --all -- --check                          -> exit 0（已先 cargo fmt --all）
cargo clippy --offline --all-targets -p just-contracts -p just-store -p just-pi -p just-session -p just-workbench -p just-settings -- -D warnings -> exit 0
cargo test --offline -p just-contracts -p just-store -p just-pi -p just-session -p just-workbench -p just-settings -> exit 0

按 crate（lib + 集成测试，全部 0 failed / 0 ignored）：
  just-contracts : 17 passed  (lib 17)
  just-store     : 59 passed  (lib 7 + flow_store 10 + goal_rewind_store 4 + scope_precedence 15 + session_platform_store 6 + store_crud 16 + workflow_conversation_binding 1)
  just-pi        : 46 passed  (lib 15 + event_normalization 7 + hot_policy 1 + interactions 5 + session_lifecycle 6 + session_rpc 12)
  just-session   : 75 passed  (lib 32 + goal_rewind 22 + permissions_and_settings 6 + runtime_options 1 + session_flow 5 + session_platform 9)
  just-workbench : 27 passed  (lib 0 + sidechat 3 + task_service 5 + timeline 14 + timeline_activities 5)
  just-settings  : 26 passed  (lib 1 + delete_atomicity 5 + permissions_approval 8 + prompts 7 + provider_models 5)
  合计           : 250 passed, 0 failed, 0 ignored（另 doctest 4 passed：just-pi 1 / just-store 1 / just-workbench 1 / just-settings 1）

说明：just-session 的 session_platform（JA-25 既有）约 121 秒；其余新增测试约 4 秒（本次返修新增 13 个：just-session lib +6（rewind 1、checkpoint 4、orchestrator 1）、goal_rewind +6、just-store workflow_conversation_binding +1；不计 cfg(unix) 的既有符号链接单测）。

```

### 5.1 新增/修改测试清单

- `crates/just-contracts/src/goal.rs` 单测（3）：默认值/中文标签/视图派生；校验；JSON round-trip 与旧 JSON 缺省字段。
- `crates/just-contracts/src/rewind.rs` 单测（2）：常量/标签/JSON round-trip/旧 JSON。
- `crates/just-session/src/goal.rs` 单测（7）：create/edit/pause/resume/complete/block 状态机与 CAS/时间单调；create 替换 complete；round 计数递增/回滚；`<goal_round>` 提示词（DSH 形状、目标 JSON 转义、不含虚构工具名）；状态标记解析（仅最后一行、blocked 原因、continue）。
- `crates/just-session/src/rewind.rs` 单测（4，含返修新增 1）：可见过滤、遮蔽计划（目标及之后、二次回退含回退后新增）、**可见目标序号映射**（`plan_hidden_maps_visible_target_after_rewind_and_new_message`：u1..u4 隐藏 u2/a2/u3/a3 后目标 u4 → `target_round_index=4`、`visible_target_index=2`、hidden=[u4,a4]）、回退状态/幽灵轮次重建、pi 活动分支解析（含废弃分支忽略、缺失 id、环检测）。
- `crates/just-session/src/checkpoint.rs` 单测（9，其中符号链接 1 个仅 Unix 运行；返修新增 4）：SHA-256 标准向量；追踪工具与 apply_patch 路径解析；工作区路径解析（相对/绝对/`..` 越界/根目录/目录/空）；超 8 MiB 不备份与原子写覆盖/临时文件清理；`restore_files_marks_unavailable_without_touching_disk`（无检查点不改盘）；`atomic_replace_failure_never_loses_the_original_file`（注入 rename 失败：原文件保留、回退替换成功、目录目标不移动、无临时残留）；`restore_files_failure_rolls_back_files_already_applied`（a 已写回、b blob 缺失 → a 回滚为原内容、b 不变、无残留）；`restore_files_transaction_rollback_and_commit_restore_exact_disk_state`（Restore+Delete 事务 rollback 恢复原状、commit 保留并清理备份）；Unix 符号链接跳过（仅 Unix 编译运行）。
- `crates/just-session/src/orchestrator.rs` 单测（2，返修新增 1）：权限工具名映射（既有）；`rewind_commit_failure_rolls_back_files_and_keeps_them_on_success`（用真实 SQLite + 临时工作区：DB 提交失败 → 文件回滚为 current-a/current-b 且无 `.just-rewind-` 残留；成功提交保留 old-a/old-b）。
- `crates/just-store/tests/workflow_conversation_binding.rs`（1，返修新增）：工作区地图绑定生效/解绑；活跃 Run 快照绑定（地图改写后仍绑定）；Run 终态后不再绑定；未绑定普通会话为 false；空 id 返回 `invalid_input`。
- `crates/just-store/tests/goal_rewind_store.rs`（4）：goal 单行/CAS/阻塞原因 CHECK/clear 墓碑/审计/recreate；rewind marker append-only 与目标唯一；文件检查点 105 个保留最近 100、旧检查点与无引用 blob 清理、基线 blob 保留、重复捕获 Conflict、哈希长度校验、级联删除；跨会话隔离。
- `crates/just-session/tests/goal_rewind.rs`（22，含返修新增 6）：
  - Goal：`goal_crud_state_machine_cas_and_events`、`goal_auto_continues_until_round_limit_then_blocks`、`goal_model_complete_marker_stops_auto_chain`、`goal_model_blocked_marker_requires_three_consecutive_rounds`、`goal_start_failure_rolls_back_round_and_blocks_queue_failed`、`goal_waiting_for_interaction_does_not_auto_continue_until_completed`、`goal_user_stop_pauses_goal_round_and_disarms_normal_turn`、`goal_persists_across_restart_and_is_disarmed_until_resume`、`goal_restart_preserves_counts_and_never_exceeds_limit`、`goal_is_not_driven_for_side_subagent_archived_or_paused_conversations`。
  - Rewind：`rewind_conversation_switches_pi_context_append_only_and_survives_restart`（含真实 fake pi fork 后新旧会话文件内容断言、二次回退、重启、重复冲突、事件/审计）、`rewind_while_running_interrupts_turn_and_cleans_pending`（运行中与等待交互）、`rewind_files_preview_restore_modified_and_created_and_cancel_is_side_effect_free`（预览无副作用/恢复修改+删除新建文件/未追踪不动/仅对话模式不动文件/临时文件清理/重复冲突）、`rewind_files_rejects_outside_paths_and_handles_missing_workspace`、`rewind_file_checkpoints_retain_last_100_through_orchestrator`、`rewind_goal_round_pauses_goal_without_resetting_round_counter`。
  - 返修新增（6）：`rewind_then_new_message_can_be_rewound_again`（u1,u2,u3 → 回退 u2 → 发 u4 → 再回退 u4：`target_round_index=4`、`target_pi_entry_id=e3`、hidden 仅 u4/a4、marker_count=2、幽灵轮次 [2,3,4]；再发 u5 后 pi 文件含 u1/u5、不含 u2/u3/u4）；`goal_model_error_round_is_failed_and_does_not_auto_continue`（`stopReason=error`+errorMessage：Failed、Error 条目、`turn-failed`、等待后仍 1 轮、显式 resume 后第 2 轮再失败）；`goal_model_error_without_error_message_still_fails_on_stop_reason`（仅 `stopReason=error` 仍 Failed 且 `last_error` 含 `stopReason=error`）；`normal_turn_model_error_disarms_goal_without_auto_continue`（普通回合慢错误：失败时停用、rounds_started=0、不续跑）；`goal_is_not_driven_for_workflow_conversations`（注入 `JUST_FLOW_CONVERSATION_ID` 后创建目标 rounds 保持 0、工作流回合不解析 Goal 标记、暂停/恢复仍不驱动；清除标记后恢复自动续跑至 `round-limit`；普通主会话对照正常自动续跑至上限）；`rewind_files_failure_rolls_back_disk_and_cancels_rewind`（真实 store+磁盘：b 的 blob 缺失导致恢复失败 → a 回滚为 current-a、b 不动、条目/session_path/rewind_state 未变、marker 0、无临时残留、错误含「文件恢复失败」「blob 不存在」）。
- `crates/just-session/tests/fixtures/fake-pi.mjs` 扩展：`<goal_round>` 按目标关键字模拟 continue/complete/blocked（第 3 轮）/slow/ask，返修新增 `GOAL_MODEL_ERROR`（`runModelError`：`stopReason:"error"` + errorMessage "529 overloaded"；含 `BARE` 时仅 stopReason 无 errorMessage）与 `model-error`/`model-error-bare`/`model-error-slow`（300ms 后报 "provider timeout"）；`fs-write:`/`fs-edit:`/`fs-skip:` 工具事件与真实工作区文件写入（延迟写入便于宿主捕获首次触碰）；`fork` 生成新 pi 会话文件并切换（只保留目标之前前缀）；`get_fork_messages`、`switch_session`、`get_state.sessionFile` 返回当前会话；`abort` 取消待回答 UI 请求让等待回合收敛为 aborted。
- 既有测试：`just-contracts` 17、`just-store` 既有（store_crud/flow_store/session_platform_store/scope_precedence）仅按 schema v6 更新版本/迁移列表期望，未删断言；`just-session` 既有 permissions_and_settings/session_flow/session_platform/runtime_options 全部保留通过；`just-pi`/`just-workbench`/`just-settings` 未改并通过。

## 6. 未测项与已知限制

- **真实 pi（非 fake）端到端未运行**：`fork`/`get_entries`/`switch_session`/`get_state.sessionFile`/`abort` 行为来自本机 pi 1.12.0 安装包源码/文档阅读与 fake pi 仿真；未启动真实 pi + 真实模型做联网回退验证。真实 pi `fork` 在 `sessionDir`/自定义目录下生成新文件的具体路径由 `get_state.sessionFile` 读回（不假设目录）；若真实 pi 在 fork 后返回的 `sessionFile`/活动分支形状与文档不符，验证会失败并回滚切回旧会话而不是静默继续。
- **真实模型 Goal 提示词遵循度未测**：模型是否按协议在最后一行输出标记、是否在 3 轮后才报告阻塞，取决于真实模型能力；解析约定可验证（单测/fake pi），未做真实模型成功率统计。
- **Windows 符号链接/junction 拒绝逻辑**：路径解析对符号链接与规范祖先有实现与跨平台单测，但符号链接用例仅在 `#[cfg(unix)]` 运行（本机 Windows 未创建符号链接）；junction/重解析点逃逸通过 canonical 祖先校验设计，未在真实 junction 上执行测试。`..`/绝对越界/目录/根路径已在 Windows 上测试。
- **首次触碰与工具执行的竞态**（§4.4）：事件到达可能晚于 pi 实际写文件；未在真实 pi 高并发写入下测基线准确性。
- **TOCTOU**：文件恢复在确认时重新规划、无 head/hash CAS；预览后外部改动以恢复时磁盘为准。
- **大文件/跨设备**：>8 MiB 文件不备份不恢复（预览 `no_backup` 跳过）；恢复临时文件与目标同目录故无跨卷 move；整工作区恢复/目录删除不支持（只恢复被追踪工具改过的文件）。
- **历史 fork 文件残留**：每次回退产生一个新 pi 会话文件，旧文件作为完整历史归档保留；`delete_conversation` 只删除当前 `session_path` 与原默认会话文件，不递归清理历史 fork 文件（需上层/后续清理策略）。
- **`fork_conversation`（JA-25）**：复制当前 `session_path` 是源会话当前 pi 文件（回退后为 fork 文件，已只含可见前缀）；新会话不复制 Goal/回退标记/文件检查点（新会话从无目标、无回退、无检查点开始）。
- **导出/上下文统计**：`export_conversation_markdown` 与 `context_usage` 持久化回退路径仍读取全部存储条目（含隐藏）；实时运行中的 `context_usage` 通过 pi `get_entries` 活动分支是撤回后的。UI 渲染/回退刻度以 `snapshot.entries` + `rewind_state(conv)` 为准。
- **Goal 上限无时间/token 预算**：只有自动回合数上限（1..=256，默认 32），不计量 token/费用/墙钟；需要时间预算由上层停机。
- **Goal 只对 `origin == Main` 自动驱动，工作流会话强制隔离（返修）**：Side/Subagent 可存目标但不自动续跑；工作流会话通过运行期 `JUST_FLOW_CONVERSATION_ID` 运行时选项与 store 地图/活跃 Run 绑定双信号隔离（不驱动、不解析 Goal 标记、不修改/停用用户已有目标）；若某个工作流自定义会话既不在地图/活跃 Run 中，也未由 bridge 注入运行时选项，则无法识别而按普通主会话规则处理；地图/快照 JSON 损坏行被跳过（保守按未绑定处理）。flow bridge 未改。
- **依赖改动**：未改任何 `Cargo.toml`/`Cargo.lock`，SHA-256 为 just-session 内自实现。
- **其它 crate 编译影响（JA-31 必须接线，见 §7）**：`SessionSnapshot` 新字段与 `SessionEventKind` 新变体使 `just-chat-ui`/`just-app` 等禁止路径的既有穷尽 match / 测试字面量编译失败；本工单未运行真实 GUI，也未修改这些 crate。

## 6.1 公共 API 与 JA-31 接线清单

### 6.1.1 UI 现有类型映射（JA-28 `just-chat-ui`）

| JA-28 UI 类型 | JA-30 后端数据 |
|---|---|
| `GoalPhaseUi::{Active,Paused,Blocked,Complete}` | `GoalPhase::{Active,Paused,Blocked,Complete}`（同名 snake_case 序列化） |
| `GoalUiState { text, phase, used_rounds, max_rounds, error }` | `GoalView.goal.{objective, phase, rounds_started, max_rounds, blocked_reason.message 或 last_error}`；`used_rounds=rounds_started`、`max_rounds=goal.max_rounds` |
| `GoalActionUi::{Create(text), Edit(text), Pause, Resume, Clear}` | `create_goal(conv, text, None)`；`edit_goal(conv, rev, Some(text), None)`；`pause_goal(conv, rev)`；`resume_goal(conv, rev)`；`clear_goal(conv, rev)`；`rev` 取当前 `GoalView.goal.revision` |
| `RewindModeUi::{Conversation, Checkpoint}` | `RewindMode::Conversation` / `RewindMode::ConversationAndFiles` |
| `RewindStateView { reverted_entry_ids, ghost_rounds }` + `RewindGhostRound { round_index, entry_id, step_count }` | `RewindState` 同名字段直接映射（`marker_count`/`full_history_available` 额外可用） |
| `RequestRewind { entry_id, mode }` | 先 `rewind_preview(conv, entry_id, mode)` 弹文件清单/运行中确认 → 用户确认后 `rewind_conversation(...)`；取消不调用；`RewindResult.target_text` 回填 Composer；`RewindResult.rewind` 回写 `ChatView::set_rewind_state`；`result.goal`（由 `goal(conv)` 重读）回写 `set_goal`；`result.files` 展示恢复/跳过/失败 |
| `RoundSelected { entry_id, reverted }` | 暗刻度（`ghost_rounds`）为已回退未加载轮次；审计内容通过 `rewind_history(conv)` 读取（不重建为可发送回合） |

### 6.1.2 读取与事件

- 目标：`orchestrator.goal(conv)` / `orchestrator.snapshot(conv)?.goal`；动作返回最新 `GoalView`；`goal_history(conv)` 审计。
- 回退：`orchestrator.rewind_state(conv)` / `orchestrator.snapshot(conv)?.rewind` / `rewind_history(conv)`（完整历史）。
- 订阅 `orchestrator.subscribe()`：`SessionEventKind::GoalChanged { operation, goal }`、`SessionEventKind::RewindApplied { result }`、以及回退时的 `EntryRemoved`（每个隐藏条目）、`ConversationUpdated`（新 `session_path`）。`events_since` 可重放 journal。
- 宿主（just-app）需新增命令/后台调用把 `GoalAction`/`RequestRewind` 映射到上述同步阻塞 API（在后台线程执行，勿阻塞 GPUI 主线程）；Goal 自动回合开始时后端会推 `EntryUpserted(User)`（内容以 `<goal_round>` 开头）+ `TurnChanged` + `GoalChanged(RoundStarted)`，结束后 `GoalChanged(Complete/Block)` 等，UI 应按事件刷新目标条。

### 6.1.3 禁止路径中需要 JA-31 修复的编译接线

1. `crates/just-chat-ui/src/model.rs`（`apply_event` 对 `SessionEventKind` 穷尽 match）需补 `SessionEventKind::GoalChanged { operation, goal }` 与 `SessionEventKind::RewindApplied { result }` 分支（可利用事件 payload 更新本地目标/回退状态，或忽略并标记刷新）。
2. `crates/just-chat-ui/tests/model_tests.rs`、`crates/just-chat-ui/tests/experience_tests.rs` 中 `SessionSnapshot { .. }` 字面量需补 `goal: None, rewind: RewindState::default()`（`just_session::RewindState` 已重导出）。
3. 其它直接构造 `SessionSnapshot` 或匹配 `SessionEventKind` 的 UI/宿主文件（由 `cargo check -p just-app -p just-chat-ui` 定位）同样补字段/分支。
   - 实测 `cargo check --offline -p just-chat-ui --all-targets` 当前首个错误：`crates/just-chat-ui/src/model.rs` 的 `apply_event` 对 `SessionEventKind` 非穷尽（缺 `GoalChanged`/`RewindApplied` 分支）；库修好后测试字面量还需补 `goal`/`rewind` 字段。本工单禁止改 UI crate，故未修复、也未运行 just-app/just-chat-ui 测试。
4. 真实 `GoalAction`/`RequestRewind` 宿主接线（JA-28 仅 UI 事件）；`ChatView::set_goal` 需要 `GoalView` → `GoalUiState` 映射中的阻塞/错误文案（`blocked_reason.message` 优先，其次 `last_error`）；`RewindResult.target_text` 回填输入框。

### 6.1.4 验证命令（本工作树）

见 §5 实际结果；`cargo fmt --all -- --check`、`cargo clippy --offline --all-targets -p just-contracts -p just-store -p just-pi -p just-session -p just-workbench -p just-settings -- -D warnings`、`cargo test --offline -p ...` 全绿；`Cargo.lock` 未修改/未提交。

## 7. 返修记录（JA-30 审查阻塞项）

基于初始提交 `49b79a1`，本轮返修解决 4 个阻塞项；未修改 `just-flow-bridge`，未引入新外部依赖，未删除既有测试断言。

1. **回退后新增消息无法再次回退（可见/隐藏/pi 分支映射）**
   - 根因：回退后发送新消息时，已隐藏条目仍计入 `target_round_index`（全部用户消息序号），但 pi 活动分支与本地可见条目只剩可见消息，导致 pi 对齐数量校验失败/对齐错误。
   - 修复：`HiddenPlan` 新增 `visible_target_index`（目标在当前可见用户消息中的 1 起序号），`orchestrator::rewind_conversation` 的可见用户数校验、pi 目标取条（`pi_users.get(visible_target_index-1)`）、fork 后用户数断言（`visible_target_index-1`）与错误文案全部改用可见序号；`target_round_index` 保留为稳定展示/审计/幽灵轮次序号。新增单测 `plan_hidden_maps_visible_target_after_rewind_and_new_message` 与端到端测试 `rewind_then_new_message_can_be_rewound_again`（u1,u2,u3 → 回退 u2 → 发 u4 → 再回退 u4 成功 → 再发 u5 正常，细节见 §4.3/§5.1）。

2. **模型/供应商失败回合被当作 Completed 并触发自动续跑**
   - 修复：`finish_assistant_message` 解析 `message_end` 的 `stopReason`/`errorMessage`，错误回合的助手/思考条目置 `Error`，记录 `RuntimeState.turn_error/turn_aborted`；`handle_agent_settled` 产出 `Failed`/`Aborted` 而不是 `Completed`，失败回合写 `last_turn.error`、会话状态 `Error`、对目标执行 `disarm_goal_locked(stop_reason="turn-failed", last_error=错误)` 并返回不触发自动续跑；新回合/`MessageStart` 重置错误标记，进程退出/中断/启动失败清空标记。新增 3 个集成测试覆盖目标回合 error+errorMessage、仅 stopReason=error、普通回合慢错误（见 §3.4/§5.1）。

3. **工作流会话与 Goal 自动驱动隔离**
   - 修复（双信号，均位于允许路径，`just-flow-bridge` 零改动）：运行期读取 flow bridge 既有的节点运行时选项 `JUST_FLOW_CONVERSATION_ID`；持久化侧在 `just-store` 新增 `conversation_bound_to_workflow` 扫描工作区地图与活跃 Run（running/waiting_for_user/paused/interrupted）快照中的 agent 节点会话绑定。`maybe_auto_continue` 直接跳过工作流会话；`send_locked` 拒绝工作流会话携带 Goal 标记的回合（Conflict）；`handle_agent_settled` 对工作流会话只落账普通回合，不解析 Goal 标记、不改目标、不续跑。新增 store 测试 `workflow_conversation_binding` 与集成测试 `goal_is_not_driven_for_workflow_conversations`（含清除标记后恢复驱动与普通主会话对照），见 §3.4/§5.1。

4. **文件恢复失败无回滚/原子性，以及 Windows 替换先删后改名丢数据**
   - 修复：`checkpoint.rs` 将恢复改为事务：先为计划改动文件备份当前内容，逐文件应用 `Restore`/`Delete`；任一失败立即回滚本批次已改文件（`restore_files_failure_rolls_back_files_already_applied`），`rewind_conversation` 取消整次回退并切回旧 pi 会话（不提交对话隐藏/元数据/marker，`rewind_files_failure_rolls_back_disk_and_cancels_rewind`）；全部成功返回 `FileRestoreTransaction`，仅在会话元数据与回退标记都落库后 `commit`，DB 任一步失败自动回滚文件（`rollback`）、还原会话元数据并回滚 pi fork（`rewind_commit_failure_rolls_back_files_and_keeps_them_on_success`），Drop 未提交自动回滚。`replace_file_with` 取消「remove 后 rename」：直接 rename；失败且目标为普通文件时先把原文件 rename 为同目录备份、再 rename 新文件，成功后删备份；第二次 rename 失败则把备份 rename 回原位，恢复也失败则保留备份并在错误中给出路径；目录目标不移动（`atomic_replace_failure_paths_never_lose_the_original_file`）。错误类型以 `Box<FileRestoreFailure>` 返回以满足 clippy `result_large_err`。细节见 §4.4/§5.1。

```text
返修后复验（全部 --offline）：
cargo fmt --all -- --check                         -> exit 0
cargo clippy --all-targets -p <六个允许 crate> -- -D warnings -> exit 0
cargo test -p <六个允许 crate>                    -> 250 passed, 0 failed, 0 ignored；doctest 4 passed
分项：just-contracts 17 / just-store 59 / just-pi 46 / just-session 75 / just-workbench 27 / just-settings 26
```
