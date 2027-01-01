# just-flow-core — 工作流共享纯领域模型（JA-13）

所有工作流 crate（UI、引擎、存储、插件宿主、会话网关）共用的纯领域类型、校验与端口 trait。
依赖 `just-contracts`（纯 serde 共享契约，提供 `ServiceError`）、`serde` / `serde_json`；禁止 IO、数据库、GPUI、网络、子进程与 unsafe。

规范来源：`WORKFLOW-CONTRACT.md`（§2–§6）、`GLOSSARY.md`、`docs/adr/0001-*`、`docs/adr/0002-*`。

## 快速开始

```rust
use just_flow_core::*;
use serde_json::json;

// 1) 构图
let mut map = WorkflowDocument::new();
map.nodes = vec![
    FlowNode::new("leader", "首领", NodeKind::agent("conv-leader")),
    FlowNode::new("role", "研究员", NodeKind::agent("conv-role")),
    FlowNode::new("dispatch", "分发", NodeKind::dispatch(["研究员"])),
    FlowNode::new("merge", "汇合", NodeKind::merge()),
    FlowNode::new("loader", "资料", NodeKind::loader(LoaderConfig::prompt("项目背景"))),
];
map.edges = vec![
    FlowEdge::new("e1", PortRef::new("leader", PORT_OUTPUT), PortRef::new("dispatch", PORT_INPUT)),
    FlowEdge::new("e2", PortRef::new("dispatch", "研究员"), PortRef::new("role", PORT_INPUT)),
    FlowEdge::new("e3", PortRef::new("role", PORT_OUTPUT), PortRef::new("merge", PORT_INPUT)),
    FlowEdge::new("e4", PortRef::new("merge", PORT_OUTPUT), PortRef::new("leader", PORT_INPUT)),
    FlowEdge::new("e5", PortRef::new("loader", PORT_CONTEXT), PortRef::new("leader", PORT_CONTEXT)),
];
map.set_leader("leader");

// 2) 校验（不 panic，返回结构化诊断）
let registry = NodeTypeRegistry::builtin();
let report = validate_graph_with_types(&map, &registry);
assert!(report.is_valid(), "{:?}", report.diagnostics);

// 3) 执行图（按 enabled 处理旁路/移除）
let effective = effective_graph_with_types(&map, &registry);

// 4) 轮次纯辅助
let mut draft = DispatchDraft::new(["研究员"]);
draft.submit("研究员", "请给出三条建议").unwrap();
let _ordered = draft.validate_complete().unwrap();
let verdict = parse_judge_result(r#"{"verdict":"yes","reason":"完整"}"#).unwrap();
```

## 模块地图

| 模块 | 内容 |
|---|---|
| `ids` | `NodeId` / `EdgeId` / `NodeTypeId` / `RunId` / `RoundId` / `AttemptId` / `ConversationId`（不透明字符串 newtype，JSON 为透明字符串） |
| `value` | `FlowValue`、`AttachmentRef`、`CapabilityRef`、`FlowBatch`、`FlowBatchEntry`、`FlowSignal`、`FlowFailure`、`EdgeEnvelope` |
| `graph` | `WorkflowDocument`、`FlowNode`、`NodeKind`、`LoaderConfig`、`FlowEdge`、`PortRef`、`Point`、`Viewport`、`SCHEMA_VERSION` |
| `port_desc` | `PortDataType`、`PortDescriptor`、`NodePorts`、`NodeTypeDescriptor`、`NodeTypeRegistry`、`builtin_node_types`、端口常量 |
| `schema` | `validate_schema`、`apply_schema_defaults`、`validate_params`、`SchemaDiagnostic`、`SchemaErrorKind` |
| `validate` | `validate_graph`、`validate_graph_with_types`、`ValidationReport`、`GraphDiagnostic`、`GraphDiagnosticCode` |
| `effective` | `effective_graph`、`effective_graph_with_types`、`EffectiveGraph`、`EffectiveEdge`、`BypassedNode`、`BlockedNode`、`BlockedReason` |
| `dispatch` | `DispatchDraft`、`DispatchSlot`、`validate_dispatch_slots`、`validate_dispatch_targets`（多错误 API 返回 `Vec<ServiceError>`） |
| `merge` | `MergeInput`、`MergeOutcome`、`aggregate_merge_inputs` |
| `judge` | `JudgeVerdict`、`JudgeVerdictValue`、`parse_judge_result`（解析错误为 `ServiceError`） |
| `run` | `Run`、`RunStatus`、`NodeRunStatus`、`NodeRunState`、`NodeAttempt`、`Round`、`RoundStatus`、`Checkpoint`、`CheckpointKind`、`DEFAULT_MAX_ROUNDS` |
| `ports` | `FlowRepository`、`AgentRuntime`、`JudgeRuntime`、`PluginRuntime` 及请求/结果类型 |
| `just-contracts` | 所有对外错误统一使用 `just_contracts::ServiceError`（`code()` / `message()`，JSON `code` 为稳定 snake_case；本 crate 在根模块重新导出同一类型，不定义重复错误） |

`lib.rs` 用 `pub use *_::*` 重导出以上全部公开项，调用方可 `use just_flow_core::*;`。

## 值、批值与边信号

- **FlowValue**：`text: String` 为主，`json: Option<Value>`、`attachments: Vec<AttachmentRef>`、`skill_refs: Vec<CapabilityRef>`、`mcp_refs: Vec<CapabilityRef>`。空字段默认省略序列化；`FlowValue::text(..)` / `with_json` / `with_attachment` / `with_skill` / `with_mcp` 便于构造。
- **FlowBatch**：`entries: Vec<FlowBatchEntry>`，每条 `source_node_id / source_node_name / source_port / value`；`FlowBatch::values()` 只取有序值。
- **FlowSignal**（`#[serde(tag = "kind", rename_all = "snake_case")]`）：
  - `Value(FlowValue)` → `{"kind":"value","text":...}`
  - `Batch(FlowBatch)` → `{"kind":"batch","entries":[...]}`（汇合输出）
  - `Skipped` → `{"kind":"skipped"}`
  - `Failure(FlowFailure)` → `{"kind":"failure","code":...,"message":...,"retryable":...}`
- **EdgeEnvelope**：`run_id`、`round_id: Option<RoundId>`、`source_node_id`、`source_port`、`sequence: u64`、可选 `edge_id`、`payload: FlowSignal`。
- 所有结构可 `serde_json` 往返（有测试）；比较用 `PartialEq`。

## 图文档

`WorkflowDocument` 字段：`schema_version`（当前 1）、`revision`、`leader_node_id: Option<NodeId>`、`nodes: Vec<FlowNode>`、`edges: Vec<FlowEdge>`、`viewport: Option<Viewport>`。
默认构造 `WorkflowDocument::new()` 给出 schema_version=1、revision=0。

`FlowNode`：`id`、`name`、`position: Point{x,y}`、`enabled`（默认 true）、`#[serde(flatten)] kind: NodeKind`。

| NodeKind（JSON kind） | 配置字段 | 说明 |
|---|---|---|
| `Agent { conversation_id }`（`agent`） | conversation_id | 只绑定独立对话；不复制模型/权限设置 |
| `Loader { config }`（`loader`） | config: LoaderConfig | 四种：`Prompt{text}` / `File{path}` / `Skill{skill_id}` / `Mcp{mcp_id}`（JSON `config.loader_type` = prompt/file/skill/mcp） |
| `Relay`（`relay`） | 无 | 纯布线透传 |
| `Dispatch { targets }`（`dispatch`） | targets: Vec<String> | 有序、唯一的 Agent 显示名；每个目标一个动态输出口（端口名 = 目标名） |
| `Merge`（`merge`） | 无 | 输出 FlowBatch |
| `Judge { condition, model_ref }`（`judge`） | condition、可选 model_ref | model_ref=None 继承全局默认模型 |
| `Plugin { type_id, params }`（`plugin`） | type_id: NodeTypeId、params: JSON（缺省 `{}`） | 第三方节点；描述由 NodeTypeRegistry 注入 |

`FlowEdge { id, from: PortRef, to: PortRef }`；`PortRef { node_id, port }`。from 必须是输出口，to 必须是输入口。
`FlowNode::new(id, name, kind)`、`NodeKind::agent/loader/relay/dispatch/merge/judge/plugin`、`LoaderConfig::prompt/file/skill/mcp`、`FlowEdge::new`、`WorkflowDocument::push_node/push_edge/set_leader` 等构造辅助已提供。

## 端口描述协议与 NodeTypeRegistry

`PortDescriptor { name, data_type: PortDataType, multi: bool, description }`：

- `PortDescriptor::new(name, type)` → `multi = true`（默认允许 fan-out / 多连）。
- `PortDescriptor::unique(name, type)` 或 `.with_multi(false)` → 唯一端口，**显式声明**后才限制为一条边。
- `PortDataType`：`Any`、`Flow`（通用数据，FlowValue 或 FlowBatch）、`Text`、`Json`、`Batch`、`Context`。
  `a.is_compatible_with(b)`：Any 与一切；相同类型；Flow ↔ Text/Json/Batch；Context 只与 Context/Any。
  内置数据口统一用 Flow，因此 Agent/Merge/Judge/Relay 互连天然兼容；Loader.context 只能接 Context 端口（Agent.context）。
- `NodeTypeDescriptor { type_id, name, description, category, inputs, outputs, params_schema, bypassable }`：
  内置节点与插件节点**同一结构**。内置 6 个由 `NodeTypeRegistry::builtin()` 提供：

| type_id | 输入 | 输出 | bypassable |
|---|---|---|---|
| `agent` | `input`(Flow)、`context`(Context) | `output`(Flow) | 否 |
| `loader` | 无 | `context`(Context) | 否 |
| `relay` | `input`(Flow) | `output`(Flow) | **是** |
| `dispatch` | `input`(Flow) | 动态：每个 target 一个 Flow 口（端口名 = target） | 否 |
| `merge` | `input`(Flow) | `output`(Batch) | 否 |
| `judge` | `input`(Flow) | `yes`(Flow)、`no`(Flow) | 否 |

- `NodeTypeRegistry::register(descriptor)` 供 JA-17 注入插件节点；校验非空 type_id、非内置保留名、不重复、name 非空、端口名非空且同方向不重复、params_schema 根为 object。失败返回 `ServiceError`：重复/保留名 `Conflict`，其余 `InvalidInput`，附中文原因。
- `registry.ports_for_node(&node)` 返回 `NodePorts`；Dispatch 的输出口由 targets 顺序动态生成。未注册插件类型返回 `ServiceError::not_found`（`code() == "not_found"`）。
- 端口常量：`PORT_INPUT`="input"、`PORT_OUTPUT`="output"、`PORT_CONTEXT`="context"、`PORT_YES`="yes"、`PORT_NO`="no"。

## 参数 JSON Schema 校验（`schema`）

```rust
pub fn validate_schema(schema: &Value, instance: &Value) -> Vec<SchemaDiagnostic>;
pub fn apply_schema_defaults(schema: &Value, instance: &Value) -> Value;
pub fn validate_params(schema: &Value, params: &Value) -> Result<Value, Vec<SchemaDiagnostic>>;
```

- `validate_params` 先递归补齐缺失对象属性上声明的 `default`（嵌套对象/数组已有元素也会递归），再校验；返回**补齐默认值后的新值**。`validate_schema` 不补默认值，只校验给定实例。
- 支持的子集：根 schema 必须是 JSON object；`type`（`string`/`number`/`integer`/`boolean`/`object`/`array`/`null`，及类型数组）；`required`；`properties`；`additionalProperties`（bool 或 schema）；`default`；`enum`；`minimum`/`maximum`；`minLength`/`maxLength`（Unicode 字符数）；`minItems`/`maxItems`/`uniqueItems`；`items`；`anyOf`。
- **未知字段策略**：默认允许（标准 JSON Schema）；`"additionalProperties": false` 拒绝并报 `AdditionalProperty`；`"additionalProperties": {schema}` 用该 schema 校验未知字段。插件 schema 建议显式 false。
- `SchemaDiagnostic { path, kind, message }`：`path` 从 `$` 开始（`$.field`、`$.items[0].x`）；`message` 为中文；`kind` 见 `SchemaErrorKind`（TypeMismatch/RequiredMissing/EnumMismatch/Minimum/Maximum/MinLength/MaxLength/MinItems/MaxItems/UniqueItems/AdditionalProperty/AnyOf/InvalidSchema）。
- 坏 schema（根非 object、未知 type、错误关键字类型、过深嵌套）返回 `InvalidSchema` 诊断而不是 panic。整数允许数学整数值的浮点（如 1.0）。
- `validate_schema` 先对整棵 schema 做与实例无关的结构/关键字类型预检，再遍历实例：即在 `type` 匹配/早退之前，即使实例类型不匹配（如 `{"type":"integer","minimum":"bad"}` 对 `"text"`）、对象属性缺省（如 `properties.a` 的坏 `minLength` 在实例没有 `a` 时仍报 `$.a`）、数组为空（`items` 子 schema 用 `$[0]` 占位）、没有未知字段（`additionalProperties` 子 schema 用 `$.*` 占位）或 `anyOf` 前面的分支已通过，也会递归访问所有子 schema 并报带路径的 `InvalidSchema`；随后仍保留正常的实例类型/约束诊断（两类诊断可同时出现）。
- 内置与插件节点共用同一份 `PortDescriptor` / `NodeTypeDescriptor.params_schema` 结构：内置节点配置由强类型 `NodeKind` 字段表达并经 `validate_graph` 校验，描述里的 `params_schema` 供 UI 统一渲染/提示；插件节点的 `params` 直接调用 `validate_params`（`validate_graph_with_types` 会用插件描述里的 schema 校验并报 `plugin_params_invalid`）。

## 图校验 `validate_graph`

```rust
pub fn validate_graph(graph: &WorkflowDocument) -> ValidationReport;              // 内置描述；插件节点宽松跳过端口/Schema 检查
pub fn validate_graph_with_types(graph: &WorkflowDocument, types: &NodeTypeRegistry) -> ValidationReport; // 完整（含插件端口/类型/参数 Schema）
```

`ValidationReport { diagnostics: Vec<GraphDiagnostic> }`；`is_valid()`、`has_code(code)`。
`GraphDiagnostic { code: GraphDiagnosticCode, message, node_id: Option<NodeId>, edge_id: Option<EdgeId> }`；`code.as_str()` 给稳定 snake_case 字符串。

检查项与 code：

| 范围 | code |
|---|---|
| 文档 | `unsupported_schema_version` |
| 节点 | `duplicate_node_id`、`empty_node_id`、`empty_node_name`、`duplicate_node_name`（按 trim 后比较） |
| 首领 | `leader_missing`、`leader_not_found`、`leader_not_agent`、`leader_disabled` |
| Agent/Loader/Judge/Plugin | `agent_conversation_missing`、`agent_conversation_duplicate`（对话一对一）、`loader_config_invalid`（四种子类空白）、`judge_condition_empty`、`plugin_type_missing`、`unknown_node_type`（严格模式下插件类型未注册/使用内置保留名）、`plugin_params_invalid`（参数 Schema 中文诊断） |
| Dispatch | `dispatch_no_targets`、`dispatch_target_duplicate`、`dispatch_target_not_found`、`dispatch_target_not_agent` |
| 边 | `duplicate_edge_id`、`empty_edge_id`、`duplicate_edge`（同一 from/to 元组重复，拒绝策略）、`edge_source_node_missing`、`edge_target_node_missing`、`edge_source_port_missing`、`edge_target_port_missing`、`dangling_dynamic_port`（Dispatch 目标已移除导致旧边悬空）、`incompatible_port_types`、`context_requires_loader`（Agent.context 只能接 Loader）、`unique_port_violation`（`multi=false` 的输入或输出被第二条边使用） |

- **允许环**（包括自环）；不检查拓扑无环。
- 所有边均校验；任何问题只进 diagnostics，不 panic、不修改文档。
- 内置节点使用内置描述；插件节点只有在 `validate_graph_with_types` 且 type_id 已注册时才做端口/类型/Schema 校验。

## Effective Graph

```rust
pub fn effective_graph(graph: &WorkflowDocument) -> EffectiveGraph; // 内置描述
pub fn effective_graph_with_types(graph: &WorkflowDocument, types: &NodeTypeRegistry) -> EffectiveGraph;
```

`EffectiveGraph { nodes, edges, bypassed_nodes, blocked_nodes, removed_edge_ids }`：

- `nodes`：仅 enabled 节点（原顺序）。
- `edges: Vec<EffectiveEdge>`：enabled→enabled 的边保留原 id；跨过被旁路节点的边 id 为 `bypass:<起始原始边 id>`，`from/to` 直连上游输出口到下游输入口，`bypassed_through` 按顺序记录旁路节点，`original_edge_ids` 记录吸收的原始边。
- 可旁路条件（全满足）：节点 `enabled=false`；类型描述 `bypassable=true`；声明端口恰好 1 入 1 出且声明的输入类型与输出类型互相兼容；图上该节点恰好 1 条入边、1 条出边（且无自环）；上游源口→该节点输入口、该节点输出口→下游目标口都类型兼容。链式多个旁路节点合并为一条有效边并逐段校验；**还必须校验最终原始上游源口→最终下游目标口的类型兼容**（类型兼容不是传递关系，例如 Text→Batch 会被拒绝）。任一段或最终首尾不兼容时，链上的 relay 节点进入 `blocked_nodes`（`PortsIncompatible`），不产出 bypass 边，相关原始边进入 `removed_edge_ids`。
- 不满足条件的 disabled 节点进入 `blocked_nodes`，`reason`：`NotBypassable`（未注册/未声明）、`NotSingleInSingleOut`、`PortsIncompatible`；相关边都不进入有效边（也不计入下游等待），其原始边 id 进入 `removed_edge_ids`。
- `bypassed_nodes: Vec<BypassedNode{node_id,node_name}>`、`blocked_nodes: Vec<BlockedNode{node_id,node_name,reason}>` 供 UI 显示旁路/屏蔽标记；`incoming_edges/outgoing_edges/is_bypassed/is_blocked/node/edge` 辅助查询。
- 默认 `effective_graph` 未注册插件不可当旁路；插件声明 `bypassable` 后由 `effective_graph_with_types` 处理。

## 轮次纯辅助

### Dispatch（`dispatch`）

```rust
let mut draft = DispatchDraft::new(["A", "B"]);
draft.submit("A", "提示词").unwrap(); // 失败返回 Vec<ServiceError>（全部错误），不改草稿
let missing: Vec<String> = draft.missing_targets();
let ordered: Result<Vec<DispatchSlot>, Vec<ServiceError>> = draft.validate_complete();
```

- 错误统一为 `just_contracts::ServiceError`（`code()` / `message()`，中文原因）：未知目标/空提示词/缺失目标为 `InvalidInput`（`invalid_input`）；固定 targets 重复与重复填槽为 `Conflict`（`conflict`）。示例文案：“未知的分发目标 `X`”“分发目标 `X` 已经填过，不能重复”“固定目标 `X` 重复”“分发目标 `X` 的提示词不能为空”“分发目标 `X` 还没有收到提示词”。
- **固定 targets 自身重复必须校验/拒绝**：`validate_dispatch_targets(&targets)`、`DispatchDraft::try_new(..)`、`DispatchDraft::validate_targets()`、`validate_complete()`、`is_complete()` 与 `submit(..)` 都会拒绝重复 targets（`conflict`）。`DispatchDraft::new` 只作构造便利（兼容反序列化），不保证 targets 合法；需要立即拒绝用 `try_new`。
- `submit(&mut self, target, prompt) -> Result<(), Vec<ServiceError>>`：一次返回全部适用错误（未知目标、targets 重复、重复填槽、空提示词）；例如未知 target 且 prompt 为空会同时得到未知目标与“提示词不能为空”两条 `invalid_input`；有错误时不修改草稿。
- `validate_dispatch_slots(&targets, &slots)` 纯函数：校验 targets 重复、未知/重复/空/缺失（未知 target 的空 prompt 也报空提示词）；成功返回按 **targets 顺序** 排列的槽（提交顺序无关）；失败返回全部 `ServiceError`。
- `DispatchDraft::from_parts` 可从检查点恢复草稿（不校验，完成时经 validate_complete 校验）；公开字段 `targets`/`slots` 可序列化保存。

### Merge（`merge`）

`MergeInput { round_id, edge_id, order, source_node_id, source_node_name, source_port, signal }`。
`aggregate_merge_inputs(round_id: Option<&RoundId>, inputs: &[MergeInput]) -> MergeOutcome`：

- 只选 `round_id` 匹配的输入（Some 精确匹配；None 只选根输入）；按 `(order, edge_id)` 升序。
- 任一入边为 `Failure` → `MergeOutcome::Blocked { failures }`（不产出值）。
- `Skipped` 不入批；`Value` 生成条目；`Batch` 的条目展开并入（保留各自来源）。
- 没有任何非跳过条目（全 Skipped 或空）→ `MergeOutcome::Skipped`；否则 `Batch { batch: FlowBatch }`。
- `into_signal()` 转成 `FlowSignal`（Batch/Skipped/Failure）。

### Judge（`judge`）

`parse_judge_result(raw: &str) -> Result<JudgeVerdict, ServiceError>` 与 `JudgeVerdict::from_json_value(&Value)`：
要求严格 JSON 对象 `{"verdict":"yes"|"no","reason":"非空"}`（verdict 忽略大小写与首尾空白；未知字段忽略）。
无效 JSON、顶层非对象、缺少 verdict/reason、verdict 非 yes/no、reason 非字符串或为空白，全部返回 `ServiceError::InvalidInput`（`code() == "invalid_input"`）+ 可定位中文原因——**绝不默认 No**；重试一次由引擎决定。

## Run / 节点状态 / 检查点类型（`run`）

- `RunStatus`：`Running`、`WaitingForUser`、`Paused`、`Interrupted`、`Completed`、`Stopped`；`is_active()` = 非终态（Completed/Stopped 为终态），`can_continue()` = Paused/Interrupted，`label_zh()` 中文。
- `NodeRunStatus`：`Idle`（待命）、`WaitingInput`（等待输入）、`Running`、`WaitingForUser`、`Completed`、`Skipped`、`Bypassed`、`Failed`、`Interrupted`；`label_zh()` / `is_finished()`。
- `Run { id, workspace_id, snapshot: WorkflowDocument, status, reason, round, max_rounds, created_at, updated_at, finished_at }`；`DEFAULT_MAX_ROUNDS = 32`；`Run::new(id, workspace_id, snapshot, now_ms).with_max_rounds(n)`。
- `Round { id, ordinal, dispatch_node_id, targets, status, created_at, updated_at }`、`RoundStatus{Pending,Running,Completed,Failed,Interrupted}`。
- `NodeRunState { node_id, status, round_id?, attempt_id?, detail? }`、`NodeAttempt { attempt_id, run_id, node_id, round_id?, status, started_at, finished_at?, error? }`。
- `Checkpoint { run_id, sequence, kind, node_id?, round_id?, attempt_id?, payload: Value, created_at }`；`CheckpointKind`：`AgentTurn`、`Dispatch`、`PromptDelivery`、`Merge`、`Judge`、`LoaderContribution`、`PluginResult`。构造器 `Checkpoint::new(..).with_node/with_round/with_attempt`。

## 端口 trait（`ports`）

全部同步、**对象安全**（方法无泛型/不返回 Self），统一用 `just_contracts::ServiceError`（`code()` / `message()`）；测试用 `Box<dyn ...>` 与 fake 证明可动态分发。

```rust
pub trait FlowRepository {
    fn load_graph(&self, workspace_id: &str) -> Result<Option<WorkflowDocument>, ServiceError>;
    fn save_graph(&mut self, workspace_id: &str, expected_revision: u64, document: &WorkflowDocument)
        -> Result<u64, ServiceError>; // 乐观并发：当前 revision == expected；新 revision = expected+1；返回新 revision
    fn load_run(&self, run_id: &RunId) -> Result<Option<Run>, ServiceError>;
    fn active_run(&self, workspace_id: &str) -> Result<Option<Run>, ServiceError>;
    fn create_run(&mut self, run: Run) -> Result<(), ServiceError>; // 原子：同一工作区最多一个活跃 Run
    fn save_run(&mut self, run: &Run) -> Result<(), ServiceError>;
    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), ServiceError>; // 原子 + attempt 幂等
    fn load_checkpoints(&self, run_id: &RunId) -> Result<Vec<Checkpoint>, ServiceError>; // 按 sequence 升序
}

pub trait AgentRuntime {
    fn execute_turn(&mut self, request: &AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError>;
}
pub trait JudgeRuntime {
    fn judge(&mut self, request: &JudgeRequest) -> Result<JudgeVerdict, ServiceError>;
}
pub trait PluginRuntime {
    fn invoke(&mut self, request: &PluginNodeRequest) -> Result<PluginNodeResult, ServiceError>;
}
```

- **AgentRuntime**：`AgentTurnRequest { run_id, node_id, conversation_id, attempt_id, round_id?, input?: AgentInput, hidden_context, dispatch_tools, continue_interrupted }`；`AgentInput`：`StartInstruction{text}` / `DispatchPrompt{prompt}` / `Value{value}` / `Batch{batch}`。正常回合 input 必须 Some；`AgentTurnRequest::continue_interrupted(...)` 构造继续回合：input=None、continue_interrupted=true（网关向同一对话发用户消息“继续”，不重发原输入）。`validate()` 检查基本一致性。`AgentTurnOutcome`：`Completed{output}` / `WaitingForUser{interaction_id,prompt}` / `Interrupted{reason}`。`ContextContribution` 描述 Loader 隐藏贡献；`DispatchToolBinding` 指定要暴露的分发工具。
- **JudgeRuntime**：`JudgeRequest { run_id, node_id, attempt_id, round_id?, condition, model_ref?, input: FlowSignal }`；实现必须结构化解析校验，无效返回错误，不能默认 No。
- **PluginRuntime**：`PluginNodeRequest { run_id, node_id, attempt_id, round_id?, type_id, params, inputs: Vec<PluginPortInput>, timeout_ms? }`，`idempotency_key()` = (run_id,node_id,attempt_id)；同一 key 重复调用必须幂等。`PluginNodeResult { outputs: Vec<PluginPortOutput{port,signal}> }`，`output(port)` 查询。
- **FlowRepository**：`append_checkpoint` 约定：同一 `(run_id, kind, attempt_id)` 且 attempt_id 存在时重复追加返回 Ok 且不新增（fake 测试已演示）；`create_run` 必须原子拒绝第二活跃 Run。`load_graph` 不存在返回 None；`save_graph` 冲突返回 `ServiceError::Conflict`（`code() == "conflict"`）。

## 给其他票的接线指引

- **JA-14 UI**：`NodeTypeRegistry::builtin().list()` 给节点面板；`ports_for_node` 给 Dispatch 动态口；连线候选前用 `PortDataType::is_compatible_with`（或 `validate_graph` 看具体边诊断）；节点状态用 `NodeRunStatus::label_zh()`；Bypass/屏蔽用 `EffectiveGraph.bypassed_nodes/blocked_nodes`；参数表单用 `NodeTypeDescriptor.params_schema` + `validate_params` 显示中文诊断；本案只提供模型不渲染。
- **JA-15 引擎**：启动前 `validate_graph_with_types`；把快照放进 `Run`；调度用 `effective_graph_with_types`（只对有效边等待/派发）；Dispatch 用 `DispatchDraft`；Merge 用 `MergeInput` + `aggregate_merge_inputs`；Judge 用 `parse_judge_result`；通过四个 trait 注入 fake/真实实现；每步生成稳定 `attempt_id` 与 `Checkpoint`。
- **JA-16 存储**：实现 `FlowRepository`（SQLite 事务里实现原子 `create_run` / `append_checkpoint` / 幂等键）；地图用 `WorkflowDocument` JSON（校验 schema_version）；Run 用 `Run` JSON 快照；检查点用 `Checkpoint`。
- **JA-17 插件宿主**：把清单中的工作流节点转成 `NodeTypeDescriptor` 并 `NodeTypeRegistry::register`；执行时实现 `PluginRuntime::invoke`（带 attempt_id/超时/隔离）；参数预检复用 `validate_params`。
- **JA-18 会话网关**：实现 `AgentRuntime`（同一 conversation_id 的持久对话；continue_interrupted 发“继续”；WaitingForUser/Interrupted 语义）与 `JudgeRuntime`（结构化解析失败返回错误）。

## 测试与验证

```text
cargo fmt --all -- --check
cargo test --offline -p just-flow-core
cargo clippy --offline -p just-flow-core --all-targets -- -D warnings
git diff --name-only main...HEAD
```

测试文件：`tests/value_graph_tests.rs`（值/批值/信封/节点 JSON/端口描述/注册表）、`tests/schema_tests.rs`（Schema 子集/默认值/未知字段/路径）、`tests/validate_tests.rs`（环/坏图/动态口/唯一口/插件 Schema）、`tests/effective_tests.rs`（旁路重连/链/多入屏蔽/类型不兼容/插件旁路）、`tests/round_tests.rs`（Dispatch/Merge/Judge/Run 类型）、`tests/ports_tests.rs`（对象安全/fake 仓库/幂等）。

## 已知边界（刻意不做）

- 不做 IO、持久化、调度状态机、UI、模型调用、插件进程；这些属于 JA-14–18。
- 不实现 JSON Schema 的 `$ref`/`patternProperties`/`oneOf`/`allOf` 等完整规范，仅实现参数表单所需的上述子集（`anyOf` 已支持）。
- `validate_graph` 默认不校验未注册插件节点的端口/参数；需要完整检查请用 `validate_graph_with_types` 并提供注册表。
- 不强制每条边去重时“自动去重”：重复边（按 from/to）与重复边 id 均作为诊断拒绝。
- **当前持久化范围诚实边界**：`FlowRepository` 草案只覆盖工作流图的 `load_graph` / `save_graph`、`Run` 的 `load_run` / `active_run` / `create_run` / `save_run`，以及 `Checkpoint` 的 `append_checkpoint` / `load_checkpoints`。历史 Run 列表与查询、节点尝试投影、大文本/附件引用持久化、交付幂等表、恢复/重放等能力**尚未定义**，留给 JA-15（引擎）/ JA-16（存储）在其 API 与适配器中扩展；本 crate 不实现这些能力，也不宣称已经具备。
