# just-store

Just Agent 的 SQLite 持久层与纯逻辑范围规则（JA-02），以及工作流地图/Run/检查点/投递/节点尝试持久化（JA-16）。下游：JA-05 设置、JA-06 目录分组、JA-07 任务、JA-10 会话、JA-11 设置页、JA-12 集成、JA-14/15/16/18 工作流。
公共类型来自 just-contracts；本 crate 只读。

## 快速开始

~~~rust
use just_store::SqliteStore;

let store = SqliteStore::open("just-agent.sqlite")?;
let ws = store.create_workspace("D:/work/demo", "Demo", true)?;
let conv = store.new_conversation(Some(&ws.id), "新对话", Default::default())?;
let decision = store.resolve_effective("cap-1", Some(&ws.id))?;
println!("{} {:?}", decision.enabled, decision.source);
# Ok::<(), just_contracts::ServiceError>(())
~~~

SqliteStore::open(path) 打开（不存在则创建）SQLite 文件，启用 WAL、foreign_keys=ON、
busy_timeout=5000ms，并运行版本化 migration；open_with_clock(path, Arc<dyn Clock>)
可注入时间（测试用固定时钟）。SqliteStore 可 Clone（内部 Arc<Mutex<Connection>> 共享）。
schema_version() 返回当前版本（当前 SCHEMA_VERSION = 4）；list_schema_migrations() 给
schema_migrations 的 (version,name,applied_at)。

## Schema

迁移在 src/migrations.rs 的 MIGRATIONS 数组里：v1 initial_schema、v2
seed_builtin_prompt_preset、v3 workflow_persistence、v4 rebrand_builtin_prompt_preset。建 schema_migrations 表与每项 migration 都在各自事务里执行（DDL 也事务化），
并写入 schema_migrations(version,name,applied_at)；重复 open 不会重复应用。
v1/v2/v3 历史 SQL 保持不变（v2 仍写入历史种子文案）。v4 在迁移事务内先查询所有非内置且 `name = 'Just 默认' COLLATE NOCASE` 的自定义预设，
按 id 升序确定性地改名为不冲突的“Just 默认（自定义 N）”（N 从 2 起循环探测，并以 `COLLATE NOCASE` 检查候选名是否已被现有名字占用，
例如已有“JUST 默认（自定义 2）”时跳到 3），再更新内置 pi-default 行的 name/description 为
'Just 默认' / '使用 Just 自带的系统提示词，不做覆写。'。改名只动冲突自定义预设的 name，保留其 id、description、text、mode、
created_at、updated_at、is_builtin=0 与所有引用；内置行保留 id/is_builtin/text/mode/时间戳，其它不冲突的自定义预设完全不变。
重复 open 不会重跑 v4，结果幂等。

表（至少覆盖工单要求）：schema_migrations、workspaces、conversations、prompt_presets、
providers、models（provider 的 ModelSpec）、capabilities、groups、group_members、
scope_overrides、tasks、app_settings；v3 新增 flow_maps、flow_runs、flow_checkpoints、
flow_deliveries、flow_node_attempts 及历史/唯一索引。

- 所有时间戳是 UTC 毫秒 i64；所有写操作在事务内（失败 rollback）。
- 所有 SQL 用 ?1 绑定参数（无字符串拼接用户输入）。
- 唯一约束：workspace.path、prompt_presets.name（NOCASE）、providers.name（NOCASE）、
  models(provider_id,name)、capabilities(kind,name)（NOCASE）、groups(scope_kind,COALESCE(workspace_id,''),name)、
  group_members(group_id,capability_id)、scope_overrides(scope 目标唯一)；流程表还有
  flow_maps(workspace_id) 主键、一图一活跃 Run 的 partial unique index、checkpoint (run_id, kind, attempt_id)、
  delivery 的 (run_id, round_id, target/edge_id/attempt_id) 三个 partial unique index（见下）。
- 外键级联：删 workspace -> 其 conversation / workspace group / workspace scope override / flow_maps / flow_runs 及其子表；
  删 conversation -> 其 tasks / 以其为 origin 的 side 对话；删 group/capability -> group_members；
  删 provider -> 其 models 并清 conversation.model_ref；删 model 清 provider.default_model / conversation.model_ref；
  删 task -> 其子任务；删 prompt_preset -> 清 conversation.prompt_preset_id；删 flow_run -> checkpoints/deliveries/node_attempts；
  删除 flow_map 不删除历史 flow_runs（快照与检查点保留供回看）。
- 既有 JSON 列（providers.api_key_ref、models.input、models.reasoning_levels）继续使用
  {"schema_version":1,"value":...} 信封；工作流 JSON 列：flow_maps.document_json / flow_runs.snapshot_json
  直接存 just-flow-core 的 WorkflowDocument JSON 并校验其中 schema_version == 1（缺失/不支持都报 InvalidInput），
  flow_checkpoints.payload_json / flow_deliveries.payload_json 原样存调用方 JSON 载荷；解码遇到缺版本 / 非法枚举 / 坏 JSON
  得到可读 InvalidInput，不 panic。
- providers.api_key_ref 只存 CredentialRef JSON（环境变量名 / Windows 凭据管理器 target），
  没有任何明文 key 列。
- app_settings 用 value_schema_version INTEGER 列记录 value 的 schema 版本（AppSetting 本身没有此字段）。

## 公共 API（SqliteStore 方法）

### 生命周期/诊断
- SqliteStore::open(path) -> ServiceResult<SqliteStore>
- SqliteStore::open_with_clock(path, Arc<dyn Clock>) -> ServiceResult<SqliteStore>
- schema_version() -> ServiceResult<i64>；list_schema_migrations() -> ServiceResult<Vec<SchemaMigration>>
- journal_mode() -> ServiceResult<String>；foreign_keys_enabled() -> ServiceResult<bool>；
  busy_timeout_ms() -> ServiceResult<u32>；path() -> &str

### Workspace
create_workspace(path, display_name, trusted) -> Workspace（生成 id，path 唯一）
get_workspace(id) / list_workspaces() -> 按 pinned DESC, last_opened_at DESC(NULL 最后), display_name
update_workspace(&Workspace) / delete_workspace(id) / touch_workspace(id)
set_workspace_pinned(id,bool) / set_workspace_trusted(id,bool)

### PromptPreset
create_prompt_preset(name, description, text, PromptMode) / get_prompt_preset(id) / list_prompt_presets()
update_prompt_preset(&PromptPreset) / delete_prompt_preset(id)
内置 pi-default（PromptPreset::pi_default，显示名“Just 默认”）由 migration 种子；稳定 id 保持 pi-default 以兼容已有数据库与调用方，
v4 迁移会把旧库内置行的显示名/说明升级为 Just 文案（新库最终一致）；若旧库已有 NOCASE 同名的自定义预设，v4 会先按 id 确定性改名
“Just 默认（自定义 N）”避免唯一约束冲突（保留该自定义预设的内容与引用）；is_builtin 的 update/delete 返回 ServiceError::PermissionDenied。

### Provider 与 Model
create_provider(name, base_url, api, api_key_ref: Option<CredentialRef>, default_model: Option<&str>, enabled)
  default_model 当前只接受 None：新提供商还没有任何模型；Some(..) 返回清晰 InvalidInput。
  创建模型后请调用 set_provider_default_model(provider_id, Option<model_id>) 设置默认模型。
get_provider(id) / list_providers() / update_provider(&ProviderProfile) / delete_provider(id)
set_provider_default_model(provider_id, Option<&str>)
create_model(provider_id, name, model_id, context_window, max_output_tokens, &[InputModality],
             &[ThinkingLevel], enabled) -> ModelSpec
get_model(id) / list_models() / list_models_by_provider(provider_id) / update_model(&ModelSpec) / delete_model(id)
update_model 若把模型换到另一 provider：同一事务清空旧 provider 的 default_model=该模型
（之后旧 provider 的 get/update 正常，不会悬空）。
list_models_by_provider(provider_id)：provider 不存在返回 NotFound；存在但没模型返回空 Vec。

### Capability / Group / 成员
create_capability(kind, name, description, source_path, version: Option<&str>) / get_capability(id) /
list_capabilities() / list_capabilities_by_kind(kind) / update_capability(&Capability) / delete_capability(id)
create_group(name, description, scope) / get_group(id) / list_groups() / list_groups_for_scope(&Scope) /
update_group(&Group) / delete_group(id)
update_group 若改变 scope：同一事务删除该组全部 group-target scope override（新 scope 需重新
set_group_enabled；旧 scope 状态不会静默复活）。
list_groups_for_scope：Workspace(id) 不存在返回 NotFound；存在但无组 / Global 无组返回空 Vec。
add_group_member(group_id, capability_id) -> GroupMember（幂等） / remove_group_member(group_id, capability_id) /
list_group_members(group_id) / list_all_group_members()

### Scope override 与判定
ScopeOverride { scope, target_kind: OverrideTargetKind::{Capability,Group}, target_id, value: Override, updated_at }
- set_scope_override(scope, target_kind, target_id, value: Override) -> ScopeOverride（upsert）
- get_scope_override(scope, target_kind, target_id) -> Option<ScopeOverride>
- list_scope_overrides() -> Vec<ScopeOverride>
- clear_scope_override(scope, target_kind, target_id) -> ()
- set_capability_override(scope, capability_id, value) / set_group_enabled(group_id, bool)
- SqliteStore::resolve_effective(capability_id, workspace_id: Option<&str>) -> ServiceResult<EffectiveDecision>
- SqliteStore::evaluate_override(capability_id, workspace_id) -> ServiceResult<OverrideEvaluation>

纯函数（同样导出）：
- just_store::resolve_effective(capability_id, workspace_id, &[Group], &[GroupMember], &[ScopeOverride]) -> EffectiveDecision
- just_store::evaluate_override(...) -> OverrideEvaluation（decision、workspace_explicit、global_explicit、
  groups: Vec<GroupEvaluation>{ group_id,name,scope,group_override,enabled,applicable,winning }，
  explanation_zh() 中文说明：工作区显式设置 / 全局显式设置 / 工作区组：name（id） / 全局组：name（id） / 默认关闭）
- just_store::validate_scope(&Scope) -> ServiceResult<()>

优先级严格按 CONTRACTS.md：① 工作区显式 On/Off（WorkspaceExplicit）→ ② 该工作区已启用组包含
（WorkspaceGroup(最小 group.id)）→ ③ 全局显式（GlobalExplicit）→ ④ 全局已启用组
（GlobalGroup(最小 group.id)）→ ⑤ 默认关 Default。组启用 = 该组自身 scope 的 group target
override == On（Inherit/无行/Off 均未启用）；一个组关闭不会抹掉直接显式；多个组 OR 取按
group.id 字典序最小的已启用组作为来源。workspace_id=None 时只走全局层；其它 workspace 的
override/组绝不生效。悬空 member（group 在 groups 快照里不存在）被忽略。
对无效 target_kind、Scope 与 group.scope 不一致的 group override → 可读 InvalidInput；
不存在 target → NotFound；空 Workspace id → InvalidInput。

### Conversation
create_conversation(&ConversationMeta)（按给定 id/时间原样保存；校验 workspace/preset/model/origin 存在）
new_conversation(workspace_id: Option<&str>, title, origin) -> 生成 id/timestamps，默认
PermissionPreset::FullAccess、computer_use=false、status=Idle
get_conversation(id) / list_conversations() / list_conversations_for_workspace(ws_id) /
list_main_conversations(Option<&str>) / update_conversation(&ConversationMeta) / delete_conversation(id)
set_conversation_title(id, title) / set_conversation_pinned(id,bool) / set_conversation_archived(id,bool) /
set_conversation_status(id, ConversationStatus)
列表排序：pinned DESC, updated_at DESC, created_at DESC, id ASC。
origin 校验：Side 只能源自 Main 对话；不能指向自己或形成环；仍有侧边对话以某对话为来源时，
该对话的 origin 必须保持 Main（不能改成 Side/Subagent）。违反返回 InvalidInput。
list_conversations_for_workspace(ws) / list_main_conversations(Some(ws))：ws 不存在返回 NotFound；
存在但无匹配对话返回空 Vec；list_main_conversations(None) 返回全部主对话。

### Task
create_task(conversation_id, parent_id: Option<&str>, title, status: TaskStatus, done: usize, total: usize,
            note, details) -> Task
get_task(id) / list_tasks(conversation_id) / list_all_tasks() / update_task(&Task) / delete_task(id)
校验 done<=total；status Done 必须 done==total；parent 必须同 conversation 且不能成环。
update_task：任务已有父任务/子任务，或新指定 parent_id 时，禁止跨 conversation 移动（InvalidInput）；
没有任何父子关联的孤立任务可迁移到另一对话。
list_tasks(conversation_id)：conversation 不存在返回 NotFound；存在但无任务返回空 Vec。

### AppSetting
set_app_setting(key, value)（value 必须是合法 JSON 文本）/ set_app_setting_versioned(key,value,schema_version)
get_app_setting(key) / get_app_setting_optional(key) / get_app_setting_versioned(key) -> Option<VersionedAppSetting>
list_app_settings() / delete_app_setting(key)

## 工作流持久化（JA-16）

设计参考成熟项目并做了取舍：借鉴 OpenCode 的 SQLite WAL + 有序索引、Codex 的“追加日志是事实、查询/投影可重建”、
pi 的保留历史且不覆盖已完成结果、DSH 崩溃后只修复未完成状态的恢复语义；不引入 JSONL 双数据源、异步数据库、
额外运行时或进程外依赖，全部落在既有 just-store 的同步 SQLite 事务与 just-flow-core 共享类型上。

v3 表结构：`flow_maps(workspace_id PK, document_json, revision, created_at, updated_at)`；
`flow_runs(id, workspace_id, snapshot_json, status, reason, round, max_rounds, created_at, updated_at, finished_at)`；
`flow_checkpoints(run_id, sequence, kind, node_id, round_id, attempt_id, payload_json, created_at)`；
`flow_deliveries(id, run_id, round_id, target, edge_id, attempt_id, node_id, payload_json, created_at)`；
`flow_node_attempts(attempt_id, run_id, node_id, round_id, status, started_at, finished_at, error)`。
workspace_id 同时就是该工作区唯一地图的键（一 Workspace 恰一张地图）；活跃 Run 的部分唯一索引保证
每个工作区/地图同时最多一个 Running/WaitingForUser/Paused/Interrupted Run。
所有公开 API 可直接用 `SqliteStore::open(":memory:")` 测试，也适用于 WAL 文件数据库；不需要异步运行时。

### 地图（MapRepository）

`SqliteStore` 已实现 `just_flow_core::FlowRepository`，并提供同名固有方法：

```rust
// FlowRepository / 固有方法
load_graph(workspace_id) -> ServiceResult<Option<WorkflowDocument>>; // 不存在 None
save_graph(workspace_id, expected_revision, &document) -> ServiceResult<u64>; // 返回新 revision
// 扩展地图 API
load_flow_map(workspace_id) -> ServiceResult<Option<FlowMapRecord>>; // 含 revision/timestamps
save_flow_map(workspace_id, expected_revision, &document) -> ServiceResult<u64>;
list_flow_maps() -> ServiceResult<Vec<FlowMapRecord>>; // workspace_id 升序
delete_flow_map(workspace_id) -> ServiceResult<()>; // 不存在 NotFound；不删历史 Run
```

- 地图不存在按 revision 0 处理；`expected_revision` 必须等于当前值，成功写入 `expected_revision + 1` 并返回新值，
  同时把文档内的 `revision` 同步为新值（不修改调用方传入文档）。冲突返回 `ServiceError::Conflict`（含期望/当前值），
  绝不覆盖现有文档；过期 expected 或不存在时 expected != 0 都冲突。
- 保存/加载都验证 `WorkflowDocument.schema_version == just_flow_core::SCHEMA_VERSION`（当前 1）并拒绝缺失/不支持的版本；
  JSON 损坏返回可读 `InvalidInput`。保存不做完整图语义校验，UI/引擎应在保存或启动前调用 `validate_graph`。
- 未知 workspace 保存返回 `NotFound`；删除 workspace 级联地图；`delete_flow_map` 后 load 返回 None，之后可用 expected=0 重新创建。

### Run（RunRepository）

```rust
create_run(Run) -> ServiceResult<()>; // 原子插入；同工作区已有活跃 Run 返回 Conflict
load_run(&RunId) -> ServiceResult<Option<Run>>;
active_run(workspace_id) -> ServiceResult<Option<Run>>;
save_run(&Run) -> ServiceResult<()>;
list_runs() -> ServiceResult<Vec<Run>>; // created_at DESC, id ASC
list_runs_for_workspace(workspace_id) -> ServiceResult<Vec<Run>>; // workspace 不存在 NotFound
list_runs_by_status(RunStatus) -> ServiceResult<Vec<Run>>;
list_runs_filtered(workspace_id: Option<&str>, status: Option<RunStatus>) -> ServiceResult<Vec<Run>>;
recover_interrupted_runs() -> ServiceResult<Vec<RunId>>; // open 自动调用且可显式幂等调用
```

- 创建时快照 JSON 与 workspace_id 写入后不可变；`save_run` 只更新 status/reason/round/max_rounds/updated_at/finished_at，
  即使传入的 snapshot/workspace_id/created_at 已变也不会覆盖（快照始终是启动时图）。历史 Run 永久保留，Completed/Stopped 可回看。
- 状态转换合法路径（同状态重复保存幂等允许；非法转换返回 `Conflict`）：
  `Running -> WaitingForUser | Paused | Interrupted | Completed | Stopped`；
  `WaitingForUser -> Running | Paused | Interrupted | Stopped`；
  `Paused -> Running | Interrupted | Stopped`；`Interrupted -> Running | Paused | Stopped`；
  `Completed | Stopped` 为终态，不能再转其它状态。`reason` 原样持久化（None 存 NULL）。
- 活跃状态 = Running/WaitingForUser/Paused/Interrupted；同一 workspace 第二个活跃 Run 被部分唯一索引和事务检查共同拒绝，
  已完成/已停止 Run 后可创建新 Run；不同 workspace 互不影响。
- **重启恢复**：`SqliteStore::open` / `open_with_clock` 自动调用 `recover_interrupted_runs()`：只把遗留 Running Run 改为
  Interrupted（空 reason 写入 `RESTART_INTERRUPTED_REASON`，已有 reason 保留，更新 updated_at），同时把遗留 Running 节点尝试
  改为 Interrupted（空 error 写入重启说明，finished_at 补齐）；已完成检查点、快照、完成结果一律不改。显式调用幂等并返回被标记 RunId。

### 检查点、投递与节点尝试投影（Continue / 幂等）

```rust
append_checkpoint(Checkpoint) -> ServiceResult<()>; // 原子写检查点 + 自动节点尝试 Completed 投影
append_checkpoint_with_projections(Checkpoint, Vec<FlowDelivery>) -> ServiceResult<()>; // 同一事务
load_checkpoints(&RunId) -> ServiceResult<Vec<Checkpoint>>; // sequence 升序；Run 不存在 NotFound
load_checkpoint_for_attempt(&RunId, CheckpointKind, &AttemptId) -> ServiceResult<Option<Checkpoint>>;
save_delivery(&FlowDelivery) -> ServiceResult<FlowDelivery>; // 返回已有或新记录
list_deliveries(&RunId) -> ServiceResult<Vec<FlowDelivery>>; // created_at, 写入顺序升序
save_node_attempt(&NodeAttempt) -> ServiceResult<NodeAttempt>; // 按 attempt_id upsert，首次 started_at 保留
load_node_attempt(&AttemptId) -> ServiceResult<Option<NodeAttempt>>;
list_node_attempts(&RunId) -> ServiceResult<Vec<NodeAttempt>>;
list_node_states(&RunId) -> ServiceResult<Vec<NodeRunState>>; // 每节点最新投影
```

- **检查点只追加、不覆盖**：`flow_checkpoints` 以 `(run_id, sequence)` 为主键；同一 `(run_id, kind, attempt_id)`（attempt_id 非空）
  重复追加幂等成功，不新增记录也不覆盖已有 payload/sequence/created_at；sequence 被不同键占用返回 `Conflict`。
- `append_checkpoint` 在插入成功后，若检查点同时有 `node_id` 与 `attempt_id`，会在同一事务内把该节点尝试投影为 `Completed`
  （保留原 started_at，finished_at 取检查点 created_at，清空 error）；已有 attempt 属于其他 Run/节点则冲突并整笔回滚。
- `append_checkpoint_with_projections` 把检查点与一组投递放在同一事务内，任一写入失败全部回滚，不会半写检查点/投递/尝试投影；
  检查点重复仍可补写尚不存在的投递，投递重复同样幂等。
- **投递幂等**：`FlowDelivery { run_id, round_id?, target?, edge_id?, attempt_id?, node_id?, payload, created_at }`，
  构造函数 `FlowDelivery::dispatch/edge/attempt`；`target`/`edge_id`/`attempt_id` 至少一个非空。
  同一 `(run_id, round_id)` 下 `target`、`edge_id`、`attempt_id` 分别有 partial unique index；重复写入返回已有记录（第一笔为准），
  不同 round 可重复；payload 完整保存/取回。
- **节点尝试与待继续**：节点尝试表保存 Idle/WaitingInput/Running/WaitingUser/Completed/Skipped/Bypassed/Failed/Interrupted；
  引擎可用 `save_node_attempt` 将中断 Agent 置为 `Interrupted` 并写 error/detail，`list_node_states` 直接给出每节点最新
  `NodeRunState`（含 round_id/attempt_id/detail）。store 不调用模型、不决定 Continue，只保证已完成结果可原样读回。
- Continue 推荐流程：`load_run`（重启后为 Interrupted）→ `load_checkpoints` / `load_checkpoint_for_attempt` 复用已完成结果，
  不重写、不重发 → `list_node_states` 找 Interrupted 的 Agent → `load_node_attempt` / 请求携带稳定 attempt/round →
  新成功结果用 `append_checkpoint` 写入并投影为 Completed → `save_run(Running/Completed...)`。

## 错误约定

- 不存在 id：ServiceError::NotFound（带中文 message）。
- 唯一约束冲突、地图 revision 冲突与非法 Run 状态转换：ServiceError::Conflict（带可读中文 message）。
- 非法输入/CHECK/外键：ServiceError::InvalidInput。
- 内置 prompt preset 被改/删：ServiceError::PermissionDenied。
- 其它：Internal / Unavailable（如数据库被锁）。用 e.code() 分支，不要匹配 message 文案。

## 测试

~~~powershell
cargo fmt --all -- --check
cargo test -p just-store
cargo clippy -p just-store --all-targets -- -D warnings
~~~

tests/scope_precedence.rs 覆盖 36 个 5 层优先级真值组合（含工作区组启但全局显式关→开、
全局组启但工作区显式关→关、无组默认关、多组 OR、别的工作区不影响、Inherit 跳过），
tests/store_crud.rs 覆盖迁移/重开/CRUD/唯一约束/级联/凭据引用；
tests/flow_store.rs 覆盖全新迁移表/索引、v2→v4 升级、地图乐观锁/重开/隔离/删除、Run 状态转换与不可变快照、历史/状态查询、
二活跃 Run 拒绝、checkpoint/投递/节点尝试幂等、模拟写失败整笔回滚、重启恢复与 Continue 复用、大文本与 120 节点/200 边快照、
workspace 级联；src/migrations.rs 的 upgrade_from_v2 / upgrade_from_v3 单测验证旧数据保留、内置预设显示名升级及其它字段不变，`upgrade_from_v3_resolves_just_default_custom_name_conflicts` 覆盖精确同名/大小写变体/候选名占用/重复 open 幂等，`rebrand_migration_handles_multiple_conflicting_rows_deterministically` 覆盖多个冲突行的防御性确定性改名；src/store.rs 的 transaction_tests 覆盖事务 commit/rollback。
