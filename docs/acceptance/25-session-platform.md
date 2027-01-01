# JA-25 会话平台、上下文计量、时间线与导出（后端）验收说明

- 工单分支：`ticket/25-session-platform`
- 工作树：`D:/Project/just tree/25-session-platform`
- 基线：`1a52d15`
- 允许路径内改动：`crates/just-contracts/**`、`crates/just-store/**`、`crates/just-session/**`、`crates/just-pi/**`、`crates/just-workbench/**`、`docs/acceptance/25-session-platform.md`（`just-settings` 未改动；根文件、Cargo.toml、Cargo.lock、UI、just-app、flow 均未改）

## 1. 数据库迁移（schema v5 ← v4）

`just-store` 的 `SCHEMA_VERSION` 从 4 升到 5，新增纯 SQL 迁移 `session_platform_metadata`：

```sql
ALTER TABLE workspaces ADD COLUMN color TEXT;
ALTER TABLE workspaces ADD COLUMN icon TEXT;
ALTER TABLE conversations ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;
ALTER TABLE conversations ADD COLUMN last_turn_outcome TEXT;
```

- 全为 `ADD COLUMN`，不重写旧行：旧工作区 `color/icon=NULL`（默认外观）；旧会话 `unread=0`、`last_turn_outcome=NULL`（从未运行，状态点灰）。
- v1→v5 / v3→v5 / v4→v5 的升级测试均保留并扩展（不再只断言版本 4，而是断言 v5 列与迁移名）。
- `ConversationMeta.last_turn_outcome` 在 store 层拒绝写入 `Some(TurnOutcome::Running)`（运行中由 `status` 表达；保留上一次终态或 None）。

## 2. 状态点语义（`ConversationMeta.last_turn_outcome`）

| 路径 | 触发点 | 写入值 | 状态点建议 |
|---|---|---|---|
| 成功结算 | `agent_settled { aborted:false }` | `completed` | 绿 |
| 用户停止/pi 主动中止 | `agent_settled { aborted:true }` | `aborted` | 中性灰 |
| 进程退出/崩溃/关闭会话打断活动回合 | `ProcessExited`、`close_conversation`、重启修复 | `interrupted` | 红 |
| 发送/命令失败（未正常推进） | `fail_turn_start` | `failed` | 红 |
| 等待审批/追问 | `InteractionPending` / reconcile | `waiting_for_interaction` | 黄 |
| 运行中（新回合进行中） | `send` / `send_with_mode` 开始 | **不改写**：保留上一次终态或 None | 由 `status=Running` 另画 |
| 等待解除、回合回到 Running | `reconcile_waiting_state` | 恢复为上一次终态或 None（不写 waiting/running） | 由 `status` 决定 |
| 从未运行 | 默认 / 分叉重置 | `None`（DB NULL） | 灰 |

- 每次变化通过 `store.set_conversation_last_turn_outcome` 落 SQLite，并发布 `SessionEventKind::ConversationUpdated { conversation }`（`conversation_id` 为所属会话，事件 `seq` 正常递增；空闲会话事件 seq=0 与既有 `ConversationUpdated` 约定一致）。
- 重启/重新打开后 `get_conversation` / `list_conversations` / `snapshot().conversation` 均能读出该值；旧库默认 None。

## 3. 公共 API 清单（供 JA-31 / JA-30 接线）

### 3.1 `just-contracts`（`crates/just-contracts/src/lib.rs`）

```rust
pub const MAX_WORKSPACE_ICON_CHARS: usize = 64;
pub fn normalize_workspace_color(raw: &str) -> ServiceResult<String>; // 仅 #RRGGBB，统一大写
pub fn normalize_workspace_icon(raw: Option<&str>) -> ServiceResult<Option<String>>; // 小写 kebab [a-z0-9-]，≤64，空串→None

pub struct Workspace { /* 既有字段 */
    #[serde(default)] pub color: Option<String>,
    #[serde(default)] pub icon: Option<String>,
}

pub struct ConversationMeta { /* 既有字段 */
    #[serde(default)] pub unread: bool,
    #[serde(default)] pub last_turn_outcome: Option<TurnOutcome>,
}

pub enum TurnOutcome { Running, WaitingForInteraction, Completed, Aborted, Interrupted, Failed }
//   is_terminal(), is_success(), label_zh() —— 原 just_session::TurnOutcome 迁入 contracts，
//   just_session 通过 pub use 保持 just_session::TurnOutcome 路径兼容

pub enum SendMode { Steer, FollowUp } // #[default] Steer；DEFAULT=Steer；label_zh()=引导/排队

pub enum UsagePrecision { Exact, Estimated, Unavailable } // label_zh()=精确/估算/不可用
pub enum ContextCategory { SystemPrompt, ToolDefinitions, UserMessages, InjectedContext,
    SkillInjection, ToolCalls, ToolResults, Reasoning, AssistantOutput, Other } // label_zh()
pub struct ContextCategoryUsage {
    pub category: ContextCategory,
    pub tokens: Option<u64>,
    pub percent_of_window: Option<f64>,
    pub percent_of_used: Option<f64>,
    pub precision: UsagePrecision,
    pub note_zh: String,
}
pub struct TokenTotals { input, output, cache_read, cache_write, total: Option<u64> }
pub struct ContextUsage {
    pub conversation_id: Id, pub session_id: Option<String>, pub model_name: Option<String>,
    pub context_window: Option<u64>, pub max_output_tokens: Option<u64>,
    pub used_tokens: Option<u64>, pub remaining_tokens: Option<u64>,
    pub used_percent: Option<f64>, pub remaining_percent: Option<f64>,
    pub used_precision: UsagePrecision,
    pub totals: TokenTotals, pub totals_precision: UsagePrecision,
    pub cache_hit_rate: Option<f64>,
    pub turns: u64, pub steps: u64, pub elapsed_ms: Option<u64>, pub tokens_per_second: Option<f64>,
    pub categories: Vec<ContextCategoryUsage>, pub notes: Vec<String>, pub refreshed_at: Timestamp,
}
pub struct SessionLogExport { pub filename: String, pub media_type: String, pub bytes: Vec<u8> }
```

### 3.2 `just-store`（`crates/just-store/src/store.rs`）

```rust
pub const SCHEMA_VERSION: i64 = 5;
// 既有 create_workspace/update_workspace/delete_workspace 保持；update_workspace 现会规范化/校验 color/icon 并检查路径冲突
pub fn set_workspace_color(&self, id: &str, color: Option<&str>) -> ServiceResult<Workspace>;
pub fn set_workspace_icon(&self, id: &str, icon: Option<&str>) -> ServiceResult<Workspace>;
pub fn reset_workspace_appearance(&self, id: &str) -> ServiceResult<Workspace>;
pub fn set_workspace_directory(&self, id: &str, path: &str) -> ServiceResult<Workspace>; // 只改 path；重复→Conflict(含已有工作区名/id)
pub fn delete_workspace_registration(&self, id: &str) -> ServiceResult<()>; // delete_workspace 同义：仅 DB 注册，不碰磁盘
pub fn set_conversation_unread(&self, id: &str, unread: bool) -> ServiceResult<ConversationMeta>;
pub fn set_conversation_last_turn_outcome(&self, id: &str, outcome: Option<TurnOutcome>) -> ServiceResult<ConversationMeta>;
pub fn move_conversation_to_workspace(&self, id: &str, target_workspace_id: &str) -> ServiceResult<ConversationMeta>;
```

- `update_workspace` / `set_workspace_directory` 在 Windows 上按大小写不敏感比较路径判重；`set_workspace_directory` 不改任何其它表（conversations、tasks、flow_maps、app_settings 原样保留）。
- `delete_workspace` 仅删除 `workspaces` 行并由外键级联清理 DB（conversations/tasks/groups/scope/flow_maps 等）；没有任何递归删盘逻辑。

### 3.3 `just-session`

```rust
// SessionOrchestrator
pub fn create_conversation(&self, workspace_id: Option<&str>, title: &str) -> ServiceResult<ConversationMeta>; // 签名不变；委托下者
pub fn create_conversation_with_preset(&self, workspace_id: Option<&str>, title: &str,
    prompt_preset_id: Option<&str>) -> ServiceResult<ConversationMeta>;
pub fn new_conversation_options(&self, workspace_id: Option<&str>) -> ServiceResult<NewConversationPresetOptions>;
pub fn set_workspace_color(&self, workspace_id: &str, color: Option<&str>) -> ServiceResult<Workspace>;
pub fn set_workspace_icon(&self, workspace_id: &str, icon: Option<&str>) -> ServiceResult<Workspace>;
pub fn reset_workspace_appearance(&self, workspace_id: &str) -> ServiceResult<Workspace>;
pub fn update_workspace_directory(&self, workspace_id: &str, path: &str) -> ServiceResult<Workspace>;
pub fn remove_workspace_registration(&self, workspace_id: &str) -> ServiceResult<()>;
pub fn set_conversation_unread(&self, conversation_id: &str, unread: bool) -> ServiceResult<ConversationMeta>;
pub fn move_conversation_to_workspace(&self, conversation_id: &str, target_workspace_id: &str)
    -> ServiceResult<ConversationMeta>;
pub fn fork_conversation(&self, conversation_id: &str) -> ServiceResult<ForkConversationResult>;
pub fn send_with_mode(&self, conversation_id: &str, text: &str, mode: SendMode) -> ServiceResult<SendReceipt>;
pub fn polish_prompt(&self, conversation_id: &str, text: &str, style: &str) -> ServiceResult<String>;
pub fn with_polish_timeout(mut self, polish_timeout: Duration) -> Self; // 默认 120s（测试可缩短）
pub fn context_usage(&self, conversation_id: &str) -> ServiceResult<ContextUsage>;
pub fn export_conversation_markdown(&self, conversation_id: &str) -> ServiceResult<String>;
pub fn export_session_log(&self, conversation_id: &str) -> ServiceResult<SessionLogExport>;

// just_session::types（并从 just_session re-export）
pub enum SendDisposition { Started, Queued, Steered, Handled } // label_zh()
pub struct SendReceipt { pub turn_id: TurnId, pub mode: SendMode, pub disposition: SendDisposition }
pub struct NewConversationPresetOptions {
    pub prompt_presets: Vec<PromptPreset>, pub global_default_prompt_preset: Option<Id>,
    pub workspace_default_prompt_preset: Option<Id>, pub resolved_default_prompt_preset_id: Id,
    pub default_permission: PermissionPreset,
}
pub struct ForkConversationResult { pub conversation: ConversationMeta, pub pi_session_copied: bool, pub note_zh: Option<String> }
pub use just_contracts::TurnOutcome; // 路径兼容

// just-session/src/pi_supervisor.rs
pub const POLISH_ONESHOT_ARGS: [&str; 4] = ["--no-extensions", "--no-tools", "--no-context-files", "--no-session"];
pub fn polish_config(&self, workspace_root: Option<&Path>) -> PiConfig;
```

### 3.4 `just-workbench`（timeline）

```rust
pub enum TimelinePhase { /* 既有 */ UserMessage, AssistantMessage, Thinking, ToolCall, FileChange, Error, Turn,
    Compaction, ContextInjection, Skill } // label_zh() 增加 压缩/上下文注入/技能
pub enum TimelineActivity { UserMessage, AssistantMessage, Thinking, Edit, Read, Write, Shell, Subagent,
    Compaction, ToolCall, Skill, ContextInjection, ComputerUse, FileChange, Error, Turn } // label_zh()
pub struct TimelineDetails {
    pub input: Option<Value>, pub output: Option<String>, pub error: Option<String>,
    pub files: Vec<String>, pub command: Option<String>, pub skill: Option<String>,
    pub agent: Option<String>, pub source: Option<String>, pub payload: Option<Value>,
} // is_empty()
pub struct TimelineEntry { /* 既有字段全部保留 */
    #[serde(default)] pub activity: Option<TimelineActivity>,
    #[serde(default)] pub turn: Option<u64>,          // 1 起的轮次序号；轮次外 None
    #[serde(default)] pub details: TimelineDetails,
    #[serde(default)] pub expandable: bool,
    #[serde(default)] pub default_expanded: bool,      // 仅建议默认值，UI 偏好可覆盖
} // category_label_zh()
```

### 3.5 `just-pi`

无库公共 API 变更；仅更新 `tests/fixtures/fake-pi.mjs` 的 `get_session_stats` 响应以覆盖 pi 1.12.0 真实字段并加测试。

## 4. 语义与口径

### 4.1 工作区

- `color`：`#RRGGBB`，去首尾空白后校验，存为大写（如 `#0A1B2C`）；非法返回 `invalid_input`。`None` 清除。
- `icon`：Lucide 小写 kebab，仅 `[a-z0-9-]`，最多 64 字符；空串/`None` 归一为 `None`。
- `update_workspace_directory`：服务层校验路径存在且为目录 → `std::path::absolute` 绝对化 → 去掉 Windows `\\?\` 前缀 → `store.set_workspace_directory`；重复路径返回 `Conflict`（含已有工作区名与 id，Windows 大小写不敏感）。只改 `workspaces.path`，会话/任务/工作流地图/设置默认值全部按 workspace id 保留。
- `remove_workspace_registration`：关闭并移除该工作区活动 pi 进程、清理 `session.state.<conv>` 键、发布 `ConversationDeleted` 事件、只删 DB 注册（级联 DB 行）。**不删除项目目录、不删除任何磁盘文件（含 pi 会话 JSONL）**。
- 既有 `delete_workspace` / `delete_workspace_registration` 文档明确“只删注册”。
- `touch_workspace` / recent / pinned / display_name 逻辑未改。

### 4.2 会话操作

- `ConversationMeta.id` 即 Session ID；导出与日志文件名都用它，不另造易变 ID。
- `set_conversation_unread`：落库并发布 `ConversationUpdated`（活动会话页状态同步）。
- `move_conversation_to_workspace`：目标不存在→`NotFound`；运行时/等待交互→`Conflict`；只改 `workspace_id` 与 `updated_at`。消息、任务、置顶/归档/未读/最后一回合结果/模型/preset 等全部保留；不增删工作流地图（地图引用按对话 id 解析）；侧边对话是独立会话行，不随主对话迁走但 `origin_conversation_id` 引用仍有效；源工作区允许变空；空闲 pi 进程会安全关闭，下次发送在新工作区 cwd 重启。
- `fork_conversation`：
  - 源会话必须无活动回合/待回答交互（否则 `Conflict`）；不修改源。
  - 新会话：同 `workspace_id`，`origin=Main`，标题 `"{原标题} · 分叉"`（最多 200 字），复制 `model_ref/thinking/prompt_preset_id/permission/computer_use`，`pinned/archived/unread=false`、`last_turn_outcome=None`、`status=Idle`；不复制任务；新的 Session ID 与 pi 会话文件路径。
  - 有真实 pi 会话文件：同目录临时文件 + `rename` 原子复制全部字节（pi JSONL 为 append-only 树，末条即当前 leaf → 从当前活动分支最新位置继续）；同时复制已持久化的可见 transcript 与回合报告（`conversation_id` 改为新 id、清空 pending 交互、journal 不复制、`next_event_seq=0`）。
  - 源会话从未启动/无 pi 会话文件：仍创建空的新会话（配置已复制），`pi_session_copied=false`，`note_zh` 明确说明未复制任何 pi 历史。
  - 发布 `ConversationUpdated` 事件（`conversation_id=新 id`，`seq=0`）让列表刷新插入新会话。

### 4.3 Agent 预设

- `create_conversation_with_preset`：显式 `Some(id)` 校验存在（`NotFound`）；`None` 按 `SettingsService::resolve_prompt_preset_for` 的真实优先级解析（**会话显式 > 工作区默认 > 全局默认 > Just 默认 `pi-default`**）并写入 `ConversationMeta.prompt_preset_id`（创建后不随默认变化被追改）。
- 说明：工单正文写“global_default_prompt_preset → 工作区默认”，与仓库既有实现/既有测试的真实优先级不一致；这里按“现有真实优先级”（工作区默认优先于全局默认）实现并测试，未破坏既有默认提示词测试。
- `session_options` 保持；新增 `new_conversation_options(workspace_id)` 返回预设列表 + 全局默认 + 工作区默认 + 解析结果 + 默认权限。
- `set_prompt_preset` 既有语义不变（已有会话切换/清除）。

### 4.4 发送模式

- `SendMode::Steer`（引导，默认）/ `SendMode::FollowUp`（排队）；中文标签 `引导/排队`。
- `send_with_mode` 空闲：与 `send` 同一路径创建用户条目/回合/状态并 `prompt`（无 `streamingBehavior`）→ 回执 `Started`；pi 返回 `handled` 时回滚本次未开始的回合/条目/状态并返回 `Ok(SendReceipt{disposition:Handled})`（不伪造回合）；传输失败/超时/`success:false` 与 `send` 一样回滚为 `Failed` 并返回结构化错误。旧 `send` 语义/测试未改（返回值仍 `TurnId`）。
- `send_with_mode` 运行中：`Steer` → `prompt_streaming(text, StreamingBehavior::Steer)`（pi JSON `{"type":"prompt","message":...,"streamingBehavior":"steer"}`）；`FollowUp` → `streamingBehavior:"followUp"`。只有 pi 响应 `disposition=queued` 才把用户条目记入 transcript（挂在当前回合 id 下）并返回 `Steered`/`Queued`；`handled` 返回 `Handled` 且不记条目；未知 disposition → `Unavailable`；传输失败 → 结构化错误，不吞消息、不伪造成功。
- 等待审批/交互（无论是否运行中）：`Conflict`，不发送、不改待回答交互。
- `SendReceipt.turn_id`：`Started`=新回合 id；`Steered/Queued`=当前活动回合 id；`Handled` 空闲时=已回滚的分配编号（不代表存在回合），运行中=当前回合 id。

### 4.5 提示词润色

- `polish_prompt(conversation_id, text, style)`：`style` 仅支持 `concise`（空串按 concise）；其它/空文本/会话不存在均结构化错误。
- 以 `PiSupervisor::polish_config(workspace_root)` 启动一次性 pi 会话：`--no-extensions`（不加载权限门/用户扩展）、`--no-tools`、`--no-context-files`、`--no-session`，不指定 `--session`/session 文件，cwd 为会话工作区（若可读），模型认证复用 base 的 agent_dir；若会话模型可解析则 `set_model`，否则用 pi 默认模型。
- 提示词要求模型保持原意、更简洁明确、只输出结果；读取 `message_end` 的 assistant 文本（回退流式 delta），等待 `agent_settled`。
- 不写/不改任何 ConversationMeta/transcript/事件/会话列表，不触碰活动会话的 pi 进程与上下文；无论成功/失败/超时都在返回前 `shutdown` 一次性进程（不残留进程，不写会话文件）。
- 模型不可用/`success:false`/空响应/被中止/`handled`/`queued` → `Unavailable`；超时 → `Timeout`（默认 120s，可 `with_polish_timeout`）。
- 自动化测试用 fake pi 验证真实 RPC 调用与隔离参数（未发真实外网模型请求，遵守工单规则）。

### 4.6 上下文用量计量（真实 / 估算 / 不可用）

已安装 pi 依据（`%APPDATA%/npm/node_modules/@earendil-works/pi-coding-agent`，`package.json` version `1.12.0`）：

- `dist/core/agent-session.d.ts:204-221` `SessionStats`：`sessionFile, sessionId, userMessages, assistantMessages, toolCalls, toolResults, totalMessages, tokens{input,output,cacheRead,cacheWrite,total}, cost, contextUsage?`。
- `dist/core/extensions/types.d.ts:223-230` `ContextUsage { tokens: number|null; contextWindow: number; percent: number|null }`；`dist/core/agent-session.js:3690-3721` `getContextUsage()`（压缩后无新 usage 时 tokens/percent 为 null）。
- `dist/modes/rpc/rpc-mode.js:486-489` `get_session_stats` 返回 `session.getSessionStats()`；`get_entries` 返回 `{ entries, leafId }`；`get_messages` 返回 `{ messages }`。
- `dist/core/compaction/compaction.js:195-260` `estimateTokens`（UTF-16 字符数 / 4 向上取整；图片按 4800 字符），`getSessionStats` 使用真实 usage 汇总。
- 真实 pi 1.12.0 内置工具名：`bash, edit, find, grep, ls, read, write`（`dist/core/tools/*.js`）；`/skill:name` 在 `dist/core/agent-session.js:1901-1918` 展开为 `<skill name="..." location="...">…</skill>` 块。
- CLI 参数 `--no-tools, --no-extensions, --no-context-files, --no-session` 见 `dist/cli/args.js`。

`ContextUsage` 口径：

| 字段 | 来源 | 精度 |
|---|---|---|
| `used_tokens` / `used_percent` / `remaining_*` | `get_session_stats.contextUsage` 的 `tokens/contextWindow/percent`（`tokens` 由 pi 基于最近真实 usage + 尾部估算） | `Estimated`（无数据 `None` + `Unavailable`） |
| `context_window` | `contextUsage.contextWindow` 优先，回退到项目 `ModelSpec.context_window` | 真实配置/pi 值 |
| `max_output_tokens` | 项目 `ModelSpec.max_output_tokens` | 真实配置 |
| `totals.input/output/cache_read/cache_write/total` | pi `tokens`（真实 usage 求和；total = input+output+cacheRead+cacheWrite） | `Exact`（无字段 `Unavailable`） |
| `cache_hit_rate` | `cache_read / (input + cache_read + cache_write)`；无真实缓存数据为 `None`（不造 0） | 由精确值计算 |
| `turns` | 本服务持久化的 `TurnReport` 数（真实回合尝试数，含失败/中断/等待） | 真实 |
| `steps` | pi `assistantMessages`；无 pi 统计回退为本地 Assistant 条目数 | 真实 |
| `elapsed_ms` | 各终态回合 `updated_at - started_at` 之和 | 真实时间戳 |
| `tokens_per_second` | 累计总 token / 耗时秒；无法计算为 None | 由真实值计算 |
| 分类占用 | `get_entries` 当前活动分支（leaf 向上父链）：user 消息→用户消息（`<skill name=...>` 开头→技能注入）、assistant text→回答、thinking→推理、toolCall（name+arguments JSON）→工具调用、toolResult/bashExecution→工具结果、custom/custom_message/compaction/branch_summary→注入上下文、其余→其他 | `Estimated`（UTF-16 chars/4，图片 4800）；`SystemPrompt`/`ToolDefinitions` 恒 `Unavailable`（pi RPC 未暴露其 token，不伪造） |

- 实时查询仅在该会话已有运行中的 pi 进程时进行（不启动新进程）：`get_session_stats` + `get_entries(None)`（失败/超时只影响对应部分，并写 notes）。
- 空会话、未启动会话、关闭/恢复后进程未运行的会话：返回结构化快照（`context_window` 等模型可得值、`turns/steps/elapsed` 来自持久状态），其余为 `None` + `Unavailable` 并在 `notes` 说明原因（例如“会话未启动或 pi 进程未运行…”）。
- 仅会话不存在返回 `NotFound`。

### 4.7 导出

- `export_conversation_markdown`：只读（不启动 pi、不改会话/updated_at/transcript）。输出确定性 GFM Markdown：YAML front matter（`session_id/title/workspace/workspace_id/model_ref/prompt_preset_id/thinking/permission/computer_use/created_at/updated_at`）+ 标题 + 元信息列表 + 按条目顺序的可见内容（用户、助手正文及状态、`<details>` 思考、`<details>` 工具卡含摘要/参数 JSON/结果/错误/耗时、通知）。工具参数/结果使用动态长度围栏（比内容中最长反引号串更长），不会破坏代码块。不包含系统提示词、凭据引用或设置项；工具输出按可见原文导出（若工具输出本身含敏感信息，导出会原样包含，调用方需自行判断）。
- `export_session_log`：只读返回真实 pi 会话 JSONL 原始字节（不脱敏、不修改），`media_type=application/x-ndjson`，文件名为 `session-<conversation id>-<safe title>.jsonl`；id/title 仅保留字母数字（含 CJK）、`-`、`_`，其余（含 `/ \\ : .` 与 NUL）替换为 `_`，标题空用 `untitled`，长度截断 → 不会路径穿越。未启动/无 session 文件/空文件 → `NotFound`，message 含“会话尚未开始”。不提供 ZIP。

### 4.8 时间线活动覆盖

- `TimelinePhase` 既有值保持：工具类仍是 `ToolCall`（edit/bash/apply_patch 等既有测试与 UI 期望不破坏），新增 `Compaction`、`ContextInjection`、`Skill` 三个 phase 表达非工具活动。
- `TimelineActivity` 给出活动级类别（中文 `label_zh`）与 `TimelineEntry.activity`；`details` 提供可展开载荷（input / output / error / files / command / skill / agent / source / payload）；`turn` 为 1 起轮次序号；`expandable` 与 `default_expanded` 为可展开/建议默认展开提示（Error/Turn 建议 true，其余 false；UI 偏好可覆盖）。

| 活动 | 来源（真实 pi 事件/工具名） | phase / activity | 详情载荷 |
|---|---|---|---|
| 思考/推理 | `message_update` thinking_* / `message_end` thinking blocks | Thinking / Thinking | output=思考原文（有界 4000 字符） |
| 子智能体 | 工具 `task`, `subagent`, `spawn_agent`, `agent`, `delegate`, `dispatch_agent`, `subagent_task`, `run_subagent`（或 `subagent*`） | ToolCall / Subagent | input=args，agent=agent/subagent_type/type/description/name，output=结果 |
| 压缩 | `compaction_start` / `compaction_end` | Compaction / Compaction | source=reason，output=result.summary，payload=result，error/状态（aborted→Cancelled，errorMessage→Failed） |
| 编辑 | 工具 `edit`, `apply_patch`, `str_replace`, `multi_edit`, `edit_file`, `delete_file`, `move_file`, `replace_file_content` 等（或 `*_edit`） | ToolCall / Edit（另派生 FileChange 子条目） | input=args，files，output/error |
| 读取 | 工具 `read`, `read_file`, `grep`, `find`, `ls`, `glob`, `search`, `view`, `cat`, `list_dir` 等（或 `read_*`/`list_*`） | ToolCall / Read | input=args，output/error |
| 写入 | 工具 `write`, `write_file`, `create_file` 等 | ToolCall / Write（另派生 FileChange） | input=args，files，output/error |
| 一般工具调用 | 其它未知/自定义工具名 | ToolCall / ToolCall | input=args，source=工具名，output/error |
| Shell 命令 | 工具 `bash`, `powershell`, `shell`, `exec`, `terminal`, `command`, `run_command` 等 | ToolCall / Shell | command=args.command/cmd/script，input=args，output/error |
| 上下文注入 | `entry_appended` 中 `entry.type=custom_message` | ContextInjection / ContextInjection | source=customType，output=content，payload=entry.details；同 entry id 去重 |
| 使用技能 | user 消息中 pi `/skill:` 展开块 `<skill name="..." location="...">`；或工具 `skill/use_skill/load_skill` | Skill / Skill（工具为 ToolCall/Skill） | skill=名称，source=location，output=正文片段（有界） |
| 操作电脑 | 工具 `computer`, `computer_use`, `screenshot`, `click`, `type_text`, `key_press`, `mouse_move`, `scroll`, `drag` 等（或 `computer_*`） | ToolCall / ComputerUse | input=args，output/error |
| 文件改动 | 成功的编辑/写入类工具派生 | FileChange / FileChange | files=[path] |
| 错误 | `error` / provider error / 进程异常退出 / 工具失败 | Error / Error | error=有界错误文本；default_expanded=true |

- 仅映射真实 pi 事件/工具名；pi 不产生的类型不会伪造（例如普通 `custom` 条目不会生成 ContextInjection）。
- 旧序列化的 `TimelineEntry` JSON 没有新字段时按 serde 默认反序列化（activity/turn=None、details 空、expandable/default_expanded=false）。
- `TimelineEntry` 新字段要求 just-app 的字面量构造与 just-workbench-ui 的 `phase_icon` 穷尽匹配在接线票更新（见第 6 节）。

## 5. 验证命令与实测结果

工作树 `D:/Project/just tree/25-session-platform`，Rust toolchain 按 `rust-toolchain.toml`，全部 `--offline`：

```
cargo test --offline -p just-contracts   -> 12 passed; 0 failed; 0 ignored
cargo test --offline -p just-store       -> 55 passed; 0 failed; 0 ignored  (7+10+15+6+16+1)
cargo test --offline -p just-pi          -> 47 passed; 0 failed; 0 ignored  (15+7+1+5+6+12+1)
cargo test --offline -p just-session     -> 33 passed; 0 failed; 0 ignored  (12 lib + 6 permissions + 1 runtime + 5 flow + 9 platform + 0 doc)
cargo test --offline -p just-workbench   -> 28 passed; 0 failed; 0 ignored  (0+3+5+14+5+1)
cargo test --offline -p just-settings    -> 27 passed; 0 failed; 0 ignored  (1+5+8+7+5+1)
# 合计：202 passed; 0 failed; 0 ignored
cargo clippy --offline --all-targets -p just-contracts -p just-store -p just-pi -p just-session -p just-workbench -p just-settings -- -D warnings  -> exit 0
cargo fmt --all -- --check -> exit 0
```

新增/扩展的关键自动化测试（全部 fake pi / 内存库 / 临时目录，无真实外网模型请求、无 `%LOCALAPPDATA%/Just` 真实数据）：

- `crates/just-contracts/src/lib.rs`：`workspace_appearance_is_serde_backward_compatible_and_validated`、`conversation_meta_new_fields_default_for_old_json`、`send_mode_defaults_to_steer_with_chinese_labels`、`context_usage_types_round_trip_and_precision_labels`。
- `crates/just-store/src/migrations.rs`：`upgrade_from_v4_adds_session_platform_columns_without_losing_data`（旧 v4 库无损升 v5）；既有 v2/v3 升级测试保留并更新为 v5 断言。
- `crates/just-store/tests/session_platform_store.rs`：颜色/图标校验规范化与重置、目录更新保留会话/任务/地图/默认键、路径冲突、删除注册不触碰磁盘、未读/状态点持久化重开、移动保留元数据任务侧边关系地图。
- `crates/just-session/tests/session_platform.rs`：工作区外观/目录/注册安全；预设选择与默认优先级；空闲/运行中发送模式（断言 fake pi 收到 `prompt` + `streamingBehavior=steer/followUp`）、等待 Conflict、handled；未读/移动/分叉（含 pi 文件字节复制、空分叉、运行中 Conflict）；润色隔离（一次性会话 argv 记录 `--no-tools --no-extensions --no-context-files --no-session`、无 `-e`，不改会话/不污染上下文/失败超时清理）；上下文真实统计与未知状态；Markdown/JSONL 导出与安全文件名；五类状态点持久化重开；重启修复中断回合。
- `crates/just-session/src/context.rs`：真实 pi 字段解析、活动分支过滤、技能/图片分类、缺失 contextUsage 不伪造、unavailable 快照。
- `crates/just-session/src/export.rs`：UTC 格式化、安全文件名、Markdown 元信息/动态围栏/确定性。
- `crates/just-workbench/tests/timeline_activities.rs`：全部活动类别与详情/展开提示、压缩 aborted/failed、错误默认展开、旧 JSON 兼容、详情有界、确定性重建。
- `crates/just-pi/tests/session_rpc.rs`：`session_stats_and_entries_cover_real_pi_1_12_0_fields`；`crates/just-pi/tests/fixtures/fake-pi.mjs` 的 `get_session_stats` 已按真实字段更新（含 `contextUsage{tokens,contextWindow,percent}`）。
- 既有 just-session/just-workbench/just-store/just-pi/just-settings 测试全部保留并通过（仅 schema 版本 4→5、迁移名列表的期望值按新迁移更新，并补充新断言；未删除既有断言）。

## 6. 需要 lead / 其它 crate 接线（本工单禁止修改）

1. `crates/just-workbench-ui/src/timeline.rs:446` `phase_icon` 对 `TimelinePhase` 的穷尽 match 需补 `Compaction`、`ContextInjection`、`Skill` 三个分支；建议同时按 `entry.activity` / `category_label_zh()` / `details` / `expandable` / `default_expanded` 渲染活动图标与可展开详情。
2. `crates/just-app/src/backend.rs` 的 `TimelineEntry { ... }` 字面量（约 1929、1944、1959、1975、1993、2076 行）需补新字段 `activity`、`turn`、`details`、`expandable`、`default_expanded`（或改用带默认值的构造辅助）。
3. `crates/just-chat-ui/tests/model_tests.rs:74` 的 `ConversationMeta { ... }` 字面量需补 `unread: false, last_turn_outcome: None`（UI 组件若展示未读/状态点可读取这两个新字段）。
4. UI/应用接线时可直接使用：`SessionOrchestrator::{set_conversation_unread, move_conversation_to_workspace, fork_conversation, send_with_mode, polish_prompt, context_usage, export_conversation_markdown, export_session_log, create_conversation_with_preset, new_conversation_options, update_workspace_directory, remove_workspace_registration, set_workspace_color, set_workspace_icon, reset_workspace_appearance}`；事件沿用 `SessionEventKind::ConversationUpdated`（分叉新会话/移动/未读/状态点）与既有 `TurnChanged/EntryUpserted/...`。
5. 设置里“默认引导/排队”可复用 `SendMode::DEFAULT`/`SendMode::label_zh()`；输入区切换与设置持久化（若需要新的 app_settings 键）由设置/UI 票接线（本单只提供 `SendMode` 与真实 `send_with_mode` 后端能力，未新增设置项）。

说明：本单在 6 个允许 crate 上 `cargo test --offline`、`clippy -D warnings`、`fmt --check` 全绿；但整工作区 `cargo check --offline -p just-app` 目前会先在 `just-workbench-ui` 的穷尽 match 处失败（随后 just-app 的 `TimelineEntry` 字面量与 just-chat-ui 测试的 `ConversationMeta` 字面量需要上述接线），这些均在本工单禁止修改范围之外。

## 7. 已知限制 / 未测项

- 真实 pi/真实模型调用：自动化测试全部使用 fake pi，未发真实外网模型请求（按要求）；`get_session_stats`/`get_entries`/派发参数基于只读检查已安装 pi 1.12.0 源码与文档，未在真实 pi 进程上做端到端联网调用。
- 提示词润色只用 fake pi 验证了真实 RPC 往返与隔离参数；真实模型润色的质量/延迟/失败率未测。`--no-session`、`--no-tools` 等参数已在 pi 1.12.0 CLI 源码确认存在，并由 `polish_config` 单测断言 argv；未实际启动真实 pi 验证这些参数组合。
- 工作区目录更新要求目标目录在更新时存在且为目录（按工单）；不监听目录迁移/网络路径；Windows 路径大小写不敏感的判重仅在 store 层实现并在 Windows 测试。
- `remove_workspace_registration` 只清 DB 注册与内存进程，**故意不删除磁盘上的 pi 会话 JSONL**（“不触碰磁盘目录/文件”）；这会留下孤立会话文件，如需清理由上层另行决定（既有 `delete_conversation` 仍会删除该会话文件）。
- 分叉采用 pi 会话文件原子字节复制而非 pi RPC `clone`；要求源会话空闲（运行中/等待交互返回 Conflict）。对真实 pi，假定 JSONL 末条为当前 leaf（pi session-manager `append-only` 树，`getLeafId` 为最后追加条目）；若源文件为空（0 字节）视作无会话文件（空分叉）。分叉复制可见 transcript 与回合报告，但不复制事件 journal（`latest_event_seq=0`），副本中的 `TurnReport.turn_id` 与条目 id 保持原值（同一副本内唯一）。
- 运行中 `send_with_mode` 的排队/引导消息若被 pi 以 `queued` 接收，会在当前回合 id 下补一条用户条目用于显示；不单独创建 `TurnReport`（pi 把排队消息作为同一活动 run 处理）。若在等待 pi 响应期间回合并发结束，条目仍挂在原回合 id 上（极端竞态，未做专门测试）。
- `send_with_mode` 对 pi 未知 disposition 报 `Unavailable`；空闲 `handled` 返回 `Ok(SendReceipt{Handled})` 且回滚回合，旧 `send` 对 `handled` 仍返回 `Unavailable`（保持原语义）。
- 上下文分类中 `SystemPrompt` 与 `ToolDefinitions` 永远不可用（pi RPC 不暴露其 token）；其它分类按活动分支原文 chars/4 估算，可能与 pi 的 `contextUsage.tokens` 不完全一致（分类占比仅供参考且标注估算）。`turns` 为本地回合报告数（含失败/中断尝试）；`steps` 优先 pi `assistantMessages`，无 pi 统计时用本地 Assistant 条目数；速度按终态回合 `updated_at-started_at` 之和计算，不包含等待用户审批的挂起时间之外的真实墙钟（仅回合报告时间）。
- 上下文快照不自动启动 pi：从未启动/已关闭/重启后未运行的会话只返回模型窗口与本地计数，实时用量为 `None`+`Unavailable`；需要实时用量时先发送/打开（运行进程）再刷新。
- 导出 Markdown 不包含隐藏系统提示词/凭据/设置，但工具参数/结果/助手正文按可见原文导出，可能包含用户或工具产生的敏感数据；JSONL 为 pi 原始日志字节，不做脱敏。不提供 ZIP。
- 时间线：工具类 `phase` 保持 `ToolCall` 以兼容既有字段/测试/UI，细分类别看 `activity`；上下文注入仅识别 `entry_appended` 的 `custom_message`（pi 其它注入方式未在 RPC 暴露则不显示）；技能识别依赖 pi `/skill:` 展开的 `<skill name=...>` 文本与常见 skill 工具名；子智能体/操作电脑依赖工具名启发式映射，自定义工具名不在映射表内时归为一般 `ToolCall`（不伪造类别）。时间线仍是内存投影，详情文本有界（4000 字符/命令 2000 字符）。
- 未运行整工作区测试/未更新 UI、just-app、flow 等禁止路径；上述第 6 节为必须接线项。未新增外部依赖、未改 `Cargo.lock`/根 `Cargo.toml`/README。
