# just-flow-ui

> JA-14 / JA-19：Just Agent 工作流地图的原生 GPUI 画布、节点/连线交互、运行投影、参数 Inspector，以及 Agent 右键“模型/思考强度”会话设置入口。

本 crate 是纯 Rust + GPUI 的可嵌入 UI，不读存储、不启动 pi/引擎、不访问网络、不引入 WebView / Electron / JS 运行时。
文档与运行状态的所有权都在宿主；视图只负责渲染用户交互并把 [`WorkflowIntent`] 交给宿主。

## 1. 模块结构

| 文件 | 职责 |
| --- | --- |
| `src/model.rs` | 公开输入/输出契约：`FlowSelection`、`WorkflowIntent`（含 `SetAgentModel` / `SetAgentThinking`）、`WorkflowMapHost`、`WorkflowMapProps`、`RunOverlay`、`SubagentActivity`、`GhostMarker`、`ConversationSettingsOption`、右键 `ContextAction`、`AgentSettingsSection` / `AgentSettingsEntry` / `AgentModelOption` / `AgentThinkingOption` |
| `src/geometry.rs` | 纯几何与命中：viewport 换算、缩放钳制、节点/端口布局、三次贝塞尔边、端口/节点/边命中、`ConnectionCheck` 与 `connection_check` |
| `src/scene.rs` | 派生缓存：节点几何、端口中心、边曲线与箭头、旁路/屏蔽集合；`move_node` 增量更新关联边；`measure_layout` CPU 基准 |
| `src/controller.rs` | 无 GPUI 窗口依赖的 `WorkflowMapState`：viewport、拖拽状态机、选择、右键菜单与 Agent 模型/思考二级菜单状态、会话设置投影查找、节点面板、Inspector 编辑状态、意图队列、运行/幽灵投影读取 |
| `src/inspector.rs` | 从 `NodeKind` + `NodeTypeRegistry` + 插件参数 JSON Schema 生成 `InspectorModel`；字段解析、校验、修改与错误展示；Dispatch 目标操作 |
| `src/palette.rs` | 合并内建类型与宿主注入的插件描述，按类别排序并做不区分大小写的搜索 |
| `src/text_input.rs` | 单行中文 IME 输入：选区、光标、剪贴板、Enter 提交；从仓库已有内嵌输入模式改写，尽量不新增依赖 |
| `src/view.rs` | `WorkflowMapView` 的 GPUI `Render`/`Focusable` 实现、鼠标/键盘/滚轮交互、自定义 Canvas 画边与箭头、节点卡片、Inspector、节点面板、右键菜单、HUD、空态、幽灵 ticker |
| `src/lib.rs` | 重导出公开 API |
| `tests/flow_ui_tests.rs` | 无窗口状态/交互/投影/Inspector/基准集成测试 |
| `tests/agent_settings_tests.rs` | JA-19：Agent 右键模型/思考菜单、宿主会话设置注入、意图与文档不变回归测试 |

## 2. JA-12 接入方式

宿主（JA-12 壳层）在父视图的 `cx.new(...)` 中创建 `WorkflowMapView`，把它作为中央主区渲染；左栏导航与底部 composer 仍由壳层提供。

```rust
use std::sync::Arc;
use gpui::{App, Context, Entity, Window};
use just_flow_core::{NodeTypeRegistry, WorkflowDocument};
use just_flow_ui::{
    ConversationSettingsOption, FlowSelection, RunOverlay, SubagentActivity, ConversationOption, WorkflowIntent,
    WorkflowMapHost, WorkflowMapProps, WorkflowMapView,
};

let registry = NodeTypeRegistry::builtin();
let props = WorkflowMapProps::new(document, registry)
    .with_selection(selection)
    .with_overlay(run_overlay)
    .with_subagent_activities(activities)
    .with_available_conversations(conversations)
    .with_conversation_settings(conversation_settings)
    .with_editable(!run_locked)
    .with_reduce_motion(reduce_motion)
    .with_ghost_limit(4)
    .with_theme(theme_mode);

let map: Entity<WorkflowMapView> = cx.new(|cx| {
    WorkflowMapView::new(props, cx).with_host(intent_sink.clone())
});
```

### 事件回传

- **推送式（推荐）**：`WorkflowMapHost::on_intent(&self, &WorkflowIntent)`；宿主用一个 `Arc<IntentSink>` 收集意图并通知父级。
- **拉取式**：不设置 host，宿主在合适时机调用 `map.update(cx, |view, _| view.drain_intents())`。
- 两种方式可同时用：无论是否设置 host，意图都会保留在队列中，直到 `drain_intents()`。
- 事件按发生顺序同步排队。**不要在 `on_intent` 回调里重入 `view.update(..set_document(..))`**（此时视图状态正在被修改）；把意图放进队列/异步任务，在回调返回后再应用文档并调用 `set_*`。

### 宿主更新视图

```rust
// 在宿主自己的 update/异步任务中（不在 on_intent 调用栈里）：
map.update(cx, |view, cx| {
    view.set_document(new_document, cx);
    view.set_selection(new_selection, cx);
    view.set_overlay(new_overlay, cx);
    view.set_subagent_activities(new_activities, cx);
    view.set_conversation_settings(latest_session_options_projection, cx);
    view.set_editable(!run_locked, cx);
    view.set_theme(theme_mode, cx);
    view.set_reduce_motion(reduce_motion, cx);
});
```

可用的更新入口：`set_host`、`set_document`、`set_registry`、`set_selection`、`set_overlay`、`set_subagent_activities`、`set_available_conversations`、`set_conversation_settings`、`set_editable`、`set_theme`、`set_reduce_motion`、`set_ghost_limit`、`set_viewport`、`focus_node`、`drain_intents`。

JA-22 新增只读动效查询（additive）：`motion_enabled()`、`transition_epoch()`、`reveal_spec(speed, rise_px)`；宿主仍只需通过 `set_reduce_motion(bool, cx)` 控制本地低动态偏好，GPUI 全局 `App::reduce_motion` 也会被动画元素自动尊重。
`WorkflowMapView` 通过 `Deref/DerefMut` 暴露 `WorkflowMapState`（`state()`/`state_mut()`），宿主可只读查看 `viewport()`、`scene_stats()`、`focused_node()`、`document()` 等。
无窗口/自定义输入源可直接使用 `WorkflowMapState::pointer_down_primary(local, click_count) -> PrimaryPress`、`pointer_move(local)`、`pointer_up(local)`；视图的鼠标处理器委托给这三者，集成测试也按相同 down/move/up 顺序驱动它们。

初始 viewport 取 `document.viewport`（`Some` 时）；否则 `(0, 0)`、`zoom = 1.0`。视图内平移/缩放只改本地状态，不改宿主文档；需要持久化时读取 `view.viewport()` 并随文档保存。

## 3. 公开契约与事件表

### `WorkflowMapProps`

- `document: WorkflowDocument`：只读输入，视图不直接改它。
- `registry: NodeTypeRegistry`：内置 + 宿主注入插件类型；Dispatch 动态输出由 `ports_for_node` 计算。
- `selection`、`overlay`、`subagent_activities`、`available_conversations`、`conversation_settings`、`editable`、`reduce_motion`、`ghost_limit`、`theme: ThemeMode`。
- `conversation_settings: Vec<ConversationSettingsOption>`：宿主注入的**仅内存**会话模型/思考投影（非文档），按 `conversation_id` 与 Agent 绑定对话匹配；未注入时右键菜单入口可见但禁用。
- Builder：`with_selection` / `with_overlay` / `with_subagent_activities` / `with_available_conversations` / `with_conversation_settings` / `with_editable` / `with_reduce_motion` / `with_ghost_limit` / `with_theme`。

### `WorkflowIntent` 事件

| 事件 | 触发 | 宿主应做 |
| --- | --- | --- |
| `CreateNode { type_id, position, conversation_id }` | 双击空白打开节点面板后点击条目或 Enter 选第一项；`position` 为世界坐标；`conversation_id` 当前恒为 `None` | 校验类型，按类型构造节点；Agent 需由宿主分配新对话 ID 或使用默认空绑定；写文档后 `set_document` |
| `MoveNode { node_id, position }` | 节点拖动的屏幕位移超过 `NODE_DRAG_THRESHOLD_PX`（3 px）后松开，且最终位置相对按下时的初始位置确实变化；单击/抖动不触发 | 应用位置（并发 revision 校验由宿主负责）；若拒绝则推回旧文档 |
| `ConnectEdge { from, to }` | 从输出端口拖到兼容输入端口并释放且校验通过 | 创建稳定 EdgeId、追加边、`set_document` |
| `DeleteEdge { edge_id }` | 选中边后按 Delete | 删除边并清选择（视图已本地清选择） |
| `DeleteNode { node_id }` | 右键菜单删除或选中节点后 Delete；首领节点不会被视图允许 | 删除节点及其关联边；视图已本地清选择 |
| `RenameNode { node_id, name }` | Inspector 名称编辑应用或右键重命名 | 校验唯一/并发后重命名；空名/重名在本地已拒绝，错误显示在 Inspector |
| `UpdateNodeConfig { node_id, kind }` | Loader 值（非空）保存，或 Dispatch 目标增删/排序、Judge 条件/模型引用、Plugin 字段或 JSON 编辑；仅切换 Loader 类型不会立即发出 | 用新 `NodeKind` 替换配置，校验后 `set_document`；若类型改变导致端口变化，视图随文档重建几何 |
| `BindConversation { node_id, conversation_id }` | Agent Inspector 点击宿主提供的已有对话“绑定” | 更新 Agent 的 `conversation_id`，推回文档与可选对话列表 |
| `SetAgentModel { node_id, conversation_id, model_id }` | Agent 右键“模型”→二级列表选择并点击（包含“跟随全局默认”`None`）；仅在 `editable`、宿主已注入该对话选项、所选模型已启用且选择发生变化时发出 | **仅对绑定对话**调用 just-session `set_model(&conversation_id, model_id.as_deref())`（`model_id` 是本地 `ModelSpec.id`，不是上游 id）；成功后把最新 `SessionOptions` 映射回新 `ConversationSettingsOption` 并推回；不得写入 `FlowNode` / `NodeKind` / 节点配置；失败或未接线时不更新投影，UI 继续显示旧选择，不伪造成功 |
| `SetAgentThinking { node_id, conversation_id, thinking_level }` | Agent 右键“思考强度”→二级列表选择“默认”或六档中文档位并点击；仅在该档位受当前模型 `reasoning_levels` 支持且选择变化时发出 | 调用 just-session `set_thinking(&conversation_id, thinking_level.map(just_contracts::ThinkingLevel::as_str))`；成功后才回填最新 `SessionOptions` 到会话设置投影；失败/未接线保持旧投影，由宿主决定错误展示；不得写入图节点配置 |
| `OpenConversation { node_id, conversation_id }` | 双击 Agent 节点 | 切到该对话详情/会话视图 |
| `OpenInspector { node_id }` | 右键“打开参数”/非 Agent 双击/右键“重命名” | 多为宿主日志/持久化用；视图同时已在本地打开 Inspector |
| `SetLeader { node_id }` | 右键 Agent “设为首领” | 校验为启用的 Agent 并更新 `leader_node_id`；已是首领/非 Agent/停用节点在本地被拒绝 |
| `SetNodeEnabled { node_id, enabled }` | 非首领节点的右键“屏蔽/恢复” | 更新 `enabled`；旁路求值由 `effective_graph_with_types` 负责；当前首领被共享契约 `leader_disabled` 保护，视图拒绝发出此事件 |
| `Select { selection }` | 点击节点/端口/边/空白 | 可持久化选择或仅记录；视图已在本地更新 selection；清空/切走选中节点会关闭 Inspector 并清除编辑与待保存 Loader 类型 |

**只读模式**（`editable = false`）下：创建、移动、连线、删除、改名、切换配置、绑定、设首领、旁路切换全部拒绝且不产生意图；选择、平移、缩放、查看 Inspector、双击 Agent 打开对话仍可用。

### Agent 会话模型/思考投影与 WORKFLOW-CONTRACT（JA-19）

- **共享契约**：`WORKFLOW-CONTRACT` 规定 Agent 节点只存 `conversation_id`；模型、思考强度、权限、提示词来自绑定的独立对话（`just-session` 的对话元数据），节点配置不得复制这些设置。本 crate 通过直接依赖 `just-contracts` 复用 `ModelSpec` / `ThinkingLevel`（不复制 DTO/枚举），并**绝不把模型/思考写进 `FlowNode`、`NodeKind::Agent` 或节点 config**。
- **仅内存投影**：`ConversationSettingsOption { conversation_id, models: Vec<ModelSpec>, selected_model: Option<String>, selected_thinking: Option<String> }` 是宿主 `SessionOptions` 的模型/思考子集（非文档、非持久化）。`models` 为宿主注入的已启用模型（UI 仍按 `ModelSpec.enabled` 过滤）；`selected_model` 是显式本地 `ModelSpec.id` 或 `None`（跟随全局默认）；`selected_thinking` 是 `ThinkingLevel::as_str()` 或 `None`（默认）。
- **注入/更新**：`WorkflowMapProps::with_conversation_settings(...)`、`WorkflowMapView::set_conversation_settings(...)`、`WorkflowMapState::apply_conversation_settings(...)` 与只读查询 `conversation_settings(conversation_id)`。没有匹配对话的注入数据（或模型/选择为空）时，右键入口仍渲染但禁用，并显示中文状态“宿主未提供模型/思考选项”；只读时保持入口可见但禁用并提示“当前为只读模式，不能修改模型或思考强度”，均不产生意图。 对应入口 unavailable 时，`context_model_options()` / `context_thinking_options()` 返回空集合，`open_agent_settings_menu` 拒绝展开，`choose_context_model` / `choose_context_thinking` 在比较或修改菜单状态前即返回 false（不 emit、不改文档、不触发 Host `on_intent`）。
- **菜单与选择**：仅 Agent 节点在旧菜单项之后显示“模型”“思考强度”两个入口（旧菜单项语义/顺序/首领不可屏蔽规则不变）。二级列表显示当前选择徽标与对勾；模型列表包含“跟随全局默认”（`None`）及宿主已启用模型（名称 + 上游 `ModelSpec.model_id`）；若当前选中的模型被禁用或不在列表，会以禁用行显示并提示重选/恢复默认。思考强度包含“默认”（`None`）与 `ThinkingLevel::ALL` 六档中文标签（关闭/最低/低/中/高/超高）；选中显式模型时按其 `reasoning_levels` 禁用不支持档位并给出中文提示（无思考档位时禁用全部六档并提示）；选中“跟随全局默认”时默认模型档位未知，六档保持可选，最终兼容性仍由宿主/just-session 校验。 无可用投影、模型全禁用且未显式选择、或只读时，两个入口均 disabled，选项列表为空，任何 controller 选择路径都拒绝。
- **宿主接线**：收到 `SetAgentModel { node_id, conversation_id, model_id }` 后，对**绑定对话**调用 just-session `SessionOrchestrator::set_model(&conversation_id, model_id.as_deref())`；收到 `SetAgentThinking { node_id, conversation_id, thinking_level }` 后调用 `set_thinking(&conversation_id, thinking_level.map(ThinkingLevel::as_str))`。`model_id` 是本地 `ModelSpec.id`，不是上游模型名。just-session 仅在成功时更新对话元数据；宿主成功后读取最新 `SessionOptions`，把 `models / selected_model / selected_thinking` 连同绑定 `conversation_id` 映射为 `ConversationSettingsOption` 并推回 `set_conversation_settings`/`apply_conversation_settings`。失败、未接线或只推回旧快照时，UI 不采用乐观状态，仍显示旧选择，不伪造“已保存”；错误提示/重试反馈由宿主（JA-12）承担。
- **公共 controller 事件路径**：`open_context_menu(node_id, pos)` → `context_agent_settings()` → `open_agent_settings_menu(AgentSettingsSection::Model | Thinking)` → `context_model_options()` / `context_thinking_options()` → `choose_context_model(model_id)` / `choose_context_thinking(level)`；`close_agent_settings_menu()` 返回旧菜单，`agent_settings_section()` 查询当前二级列表。仅当 Agent 目标存在、可编辑、投影已注入、选择发生变化且模型启用/思考档位受支持时才发出意图；意图发出后关闭菜单，不修改文档、场景或注入投影。 被拒绝的选择不改变 `context_menu_state()` / `agent_settings_section()`；`apply_document` 或 `apply_conversation_settings` 使当前二级列表入口不可用时自动清除 `settings_submenu`（避免隐藏状态残留）。


### `ConnectionCheck`

- `ReadOnly`
- `MissingSourcePort` / `MissingTargetPort`
- `ContextRequiresLoader`：Agent 的 `context` 输入口只接受 Loader 节点
- `Incompatible { from, to }`：按 `PortDataType::is_compatible_with`
- `DuplicateEdge`：同一 `from -> to` 已存在
- `UniquePortOccupied(PortRef)`：`multi = false` 的端口已有边

每条检查都有 `message_zh()`（例如“上下文输入只接受加载节点”“类型不兼容：数据 → 上下文”）。拖线时非法目标显示危险色虚线反馈与文本；只有 `Valid` 才在释放时发出 `ConnectEdge`。

## 4. 坐标、布局与命中的约定

- 世界坐标不随缩放变化；本地画布坐标（相对 Canvas 左上角）换算：
  - `screen = world * zoom + (viewport.x, viewport.y)`
  - `world = (screen - (viewport.x, viewport.y)) / zoom`
- 缩放：`clamp(zoom, 0.25, 2.5)`；滚轮围绕指针位置缩放，保持指针下世界点不动。滚轮像素增量转因子：`exp(clamp(-delta_y_px * 0.0018, -0.4, 0.4))`；行增量按 32 px/行换算。
- 平移：中键拖拽，`viewport.x/y += pointer_delta`；不改变 zoom。
- 居中/定位：`reveal_viewport` 保持 zoom，把节点中心放到画布中心；`focus_node` / `reveal_node` 同时记录 `focused_node`。
- 节点固定宽 `224`；头部 `36`；端口行高 `20`；上下内边距 `8`；高度 = `36 + 16 + max(输入口数, 输出口数, 1) * 20`。Dispatch 输出口数 = `targets.len()`，名称即目标 Agent 名。
- 输入端口在卡片左边缘中点，输出在右边缘中点，按行居中分布；短标签映射为中文（输入/上下文/输出/是/否），长标签截断加省略号。
- 边为水平控制柄的三次贝塞尔曲线：`handle = clamp(|dx| * 0.5, 36, 160)`；箭头画在目标端口端。
- 命中顺序：**端口优先**（逆节点顺序查找，在节点内选距离最近的端口；屏幕半径 10 px 换算为 `10 / zoom` 世界半径）→ **节点**（逆文档顺序，后画的在上）→ **边**（屏幕容差 6 px 换算为 `6 / zoom` 世界距离，12 段近似）。
- 视口裁剪：节点按世界矩形与画布相交过滤；边仍按文档顺序逐条检查 `EdgeCurve::bounds().intersects_canvas` 预过滤，只有通过后才构建屏幕路径并绘制（没有边空间索引）；`zoom < 0.5` 时隐藏节点文字只保留几何和端口点，降低小倍率开销。

## 5. 交互一览

| 输入 | 行为 |
| --- | --- |
| 左键点击节点 | 选中并发出 `Select`；准备拖动但屏幕位移不足 3 px 时不会改场景/发 `MoveNode` |
| 左键拖动节点松开 | 视图记录按下世界点、指针偏移与初始位置；屏幕位移 `< 3 px` 不进入 moved；达到/超过阈值后实时更新场景缓存，松开时仅当最终位置变化才发一次 `MoveNode` |
| 左键点击边 | 选中并发出 `Select { Edge(id) }` |
| 左键点击空白 | 清空选择；双击空白打开节点面板（节点类型搜索） |
| 左键点击输入端口 | 选中父节点（输入端口不启动连线） |
| 左键从输出端口拖动 | 起草连线；移动到输入端口时实时校验并显示有效/错误反馈；合法释放发出 `ConnectEdge` |
| 中键拖动 | 平移画布；松开结束，不发文档事件 |
| 滚轮 | 围绕指针缩放 |
| 右键节点或端口 | 打开节点右键菜单 |
| 右键空白 | 关闭菜单 |
| 双击 Agent 节点 | 发出 `OpenConversation` |
| 双击非 Agent 节点 | 打开右侧 Inspector |
| Delete | 删除选中的节点或边（首领节点不可删） |
| Escape | 依次取消拖拽、关闭节点面板、关闭模型/思考二级列表、关闭右键菜单、取消 Inspector 编辑、关闭 Inspector、清空选择/焦点 |
| 节点面板输入 / Enter | 实时过滤节点类型；Enter 创建第一项；点击条目创建对应类型；输入框自动获得焦点 |
| Inspector 文本编辑 / Enter / 应用 / 取消 | 自动聚焦单行输入；应用成功后关闭输入；校验失败保留编辑态并在错误框显示路径与中文原因 |

**右键菜单项**：
- Agent：`设为首领`（已是首领或节点停用时禁用，标签相应变化）、`屏蔽/恢复`、`重命名`、`删除`（首领禁用）、`打开参数`。
- 当前首领：`屏蔽` 项禁用并显示“首领不可屏蔽”（共享契约优先于“所有节点可屏蔽”的宽泛措辞）；`toggle_bypass` 对首领直接返回 false 且不发出 `SetNodeEnabled`。
- 非 Agent：无“设为首领”，也不显示“模型/思考强度”，其余同上（4 项）。
- Agent（含首领）额外显示“模型”“思考强度”入口（旧菜单项不变）：点击展开二级列表（返回箭头返回右键菜单），显示当前选择徽标/对勾；模型默认“跟随全局默认”、已启用模型名称与上游 ID；思考默认“默认”+六档中文标签，不支持档位禁用并显示中文提示。首领仍不可屏蔽；只读/无注入数据时入口可见但禁用且不发出意图。
- 只读时右键菜单仍可打开以查看参数；视图只让“打开参数”保持可点击，其余修改项置灰/禁用且不产生意图。

**空格/中键**：当前只支持中键平移；未实现空格 + 左键拖动画布。

## 6. Inspector 与插件表单

- 所有可编辑字段仅在 `editable = true` 且节点存在时生效；只读模式在顶部显示“只读”并展示只读提示条。
- **通用**：名称必填且文档内唯一（trim 后比较）；空名/重名返回带 `$.name` 路径的中文错误。
- **Agent**：显示绑定对话；宿主通过 `with_available_conversations` 提供的对话（排除当前绑定）显示“绑定”按钮，产生 `BindConversation`。视图不会新建对话。
- **Loader**：提示词 / 文件 / 技能 / MCP 四种互斥子类型（`LoaderConfig`）；类型选择为 Choice。切换类型**只保存待切换的 `loader_type` 并在 Inspector 预览新表单**（值字段清空、提示“待保存”），**不会**发出空配置 `UpdateNodeConfig`，也未改宿主文档；输入非空合法值后才以新类型一次发出 `UpdateNodeConfig { Loader }`。空值/纯空白在本地报“加载配置不能为空”并保留待保存预览；切回当前类型会取消预览且不发射。宿主文档若应用了该新类型（或节点/选择消失）则清除预览。
- **Relay / Merge**：展示节点说明，只能改名。
- **Dispatch**：目标列表按顺序显示，支持移除、上移、下移；从文档中已有的 Agent（排除已在 targets 中的）添加；重复/不存在/空目标在本地拒绝并写入中文错误（`$.targets`）；成功发出 `UpdateNodeConfig { Dispatch { targets } }`。只读时直接返回 false 且不写 `inspector_errors`。视图不强制目标 Agent 处于启用状态，最终合法性由宿主校验。
- **Judge**：条件必填（空拒绝“判断条件不能为空”）；模型引用可选，空字符串保存为 `None`（需先有非空条件）；成功发出 `UpdateNodeConfig { Judge { condition, model_ref } }`。
- **选择生命周期**：`select()` 清空或切到其他节点、宿主 `apply_selection()`/`set_selection()` 切走时，复位 `inspector_open`、`editing` 与待保存 Loader 类型；重新选中同一节点保留 Inspector 打开状态但结束编辑。
- **Plugin**：按注册表对应 `params_schema` 展平表单：
  - `string` / `number` / `integer` / 无类型/数组/其他 JSON 文本（`TextValueKind` 分别为 Text/Number/Integer/Json）；
  - `boolean` 为开关（点击即校验并应用）；
  - `enum` 为 Choice 按钮组；
  - `object.properties` 递归展平，嵌套字段保留兄弟值；缺少可展平字段时退回原始 JSON 字段；
  - 修改前用 `apply_schema_defaults` 补齐默认并 `validate_params` 校验；任何校验失败（必填、类型、枚举、最小长度/数值等）都不产生 `UpdateNodeConfig`，错误以 `$.path + 中文诊断` 显示在 Inspector 底部；
  - 缺失/未注册插件类型：显示“未注册的节点类型”，仍能看类型/原始 JSON，但拒绝保存；
  - 当前**不提供**数组逐项编辑器、`anyOf` 可视化分支或条件显示；这些以 JSON 文本编辑并依赖 Schema 校验。

## 7. 运行投影与幽灵标记

### `RunOverlay`（只读）

- `run_status: Option<RunStatus>`：左上 HUD 显示中文状态与色点（运行中/等待用户/已暂停/已中断/已完成/已停止）。
- 节点状态：`node.enabled == false` → `Bypassed`；否则 `overlay.nodes[node_id]`，缺省 `Idle`。
- 边状态：优先 `overlay.edges[edge_id]`；否则按节点状态推导：`Running / WaitingForUser → Active`、`Completed → Completed`、`Skipped / Bypassed → Skipped`、`Failed → Failed`、`Interrupted → Interrupted`；先取目标节点，目标为 `Idle` 再取源节点。
- 端口状态：优先 `overlay.ports` 的显式条目；否则回退到所属节点状态。
- `apply_overlay` 仅替换投影字段，不重建场景、不清除拖拽中的节点位置覆盖；拖动与投影可同时存在。
- 边以颜色/线宽/虚线区分 Idle、Active、Completed、Skipped、Failed/Interrupted 与选中态；节点卡片显示状态色与中文标签（含旁路/屏蔽）。

### 幽灵子代理（`SubagentActivity` / `GhostMarker`）

- 宿主用 `with_subagent_activities` / `set_subagent_activities` 传入每个 Agent 的瞬时子代理名字；视图不把它们写入文档、端口、布局或命中测试。
- `ghost_markers()`：按 `agent_node_id` 聚合名字；不存在或非 Agent 的活动被忽略；空名字列表忽略；每个父 Agent 最多显示 `ghost_limit` 个名字，其余用 `overflow` 汇总；同一父节点多条活动合并后统一截断。
- 渲染为父节点上方的小圆角 chip；`zoom < 0.45` 时隐藏 chip 内容，避免缩小时文字拥挤；节点或画布裁剪不影响数据。
- 渐隐动画由按需 ticker 驱动：仅当 `!reduce_motion` 且存在非空幽灵时每 80 ms 请求一次重绘；幽灵为空或 `reduce_motion` 时不再调度任务。`reduce_motion` 下幽灵为固定半透明静态显示。

### 细微过渡动效（JA-22）

- **视觉**：默认深色 graphite，强调/选中/焦点环/状态色全部取 `just-ui::ThemeColors` 单色中性 token（暗色白灰、浅色石墨灰）；仅错误/危险状态使用低饱和暖 `danger`。画布节点/边/端口仍全部从 `ThemeColors` 取色，没有 raw rgb/rgba。
- **过渡**：Inspector、节点类型 palette、右键菜单与 Agent 二级菜单分别用 GPUI one-shot `with_animation` 做 120–180ms 淡入（opacity-only，不改变绝对定位/命中/布局），无效连线提示与空态提示同样淡入；稳定 ID 不含易变指针信息，不重播拖动过程中的面板动画。
- **重播与低动态**：controller 在打开/关闭/切换 Inspector、菜单、二级菜单、palette 或改变选区时递增 `transition_epoch`（逐键输入 palette 查询不递增，避免每键闪烁）；动画 key 包含 epoch。`reveal_spec` 在 `reduce_motion == true` 时返回 `None`，视图直接渲染终态、不挂动画元素；`set_reduce_motion(true)` 同时停止幽灵 ticker（既有行为），空闲后无常驻动画重绘。
- **性能**：新过渡不创建线程/ticker，使用 GPUI 帧调度并在一次性动画结束后停止（`with_max_fps(60)`）；未改变文档、意图队列与命中测试契约。测试：`motion_epoch_advances_on_surface_changes_and_reduce_motion_disables_specs` 覆盖初始/中间/终态数值、surface 切换 epoch 增长、逐键输入不重播、reduce_motion 禁用。

## 8. 性能设计与 CPU 基准

- 文档/注册表变更才重建派生场景；节点拖动只更新该节点几何和关联边曲线，不重建全图。
- 投影（overlay）、选择、幽灵、主题、只读切换不重建场景缓存；只读切换若取消拖动时重建一次以恢复文档几何。
- 渲染侧只生成可见节点 Div；边仍按文档顺序遍历，但先用世界包围盒 `intersects_canvas` 预过滤，只有可见边才构建屏幕路径；边曲线缓存世界坐标，绘制时只做 viewport 变换；`Canvas` 自定义 `paint` 里直接 `paint_path`/arrow。
- 文本输入只在需要时创建实体；节点面板/Inspector 输入不常驻。

### 无窗口 CPU 基准（非 GPU 帧率声明）

`tests/flow_ui_tests.rs` 中 `benchmark_100_nodes_200_edges_layout_and_cached_interactions` 构造 100 个 Relay 节点、200 条唯一合法边，测量纯 CPU 的 `DerivedScene::build` 与缓存交互循环；本机 debug 测试构建一次观测（会随机器/负载波动）：

- `measure_layout`：20 次全量构建共约 19.0 ms，约 **950.6 µs/iter**（100 节点/200 边）；
- 40 次 overlay/selection/hit 缓存交互循环共约 **224 µs**（约 5.6 µs/次）；
- 20 次高连接度节点 `move_drag` 局部更新共约 **86 µs**。

测试只对“非零且低于 100 ms/iter 的保守上限”做断言，避免把调试构建计时当作 SLA。**GPU 实际 50fps 与 120MiB 内存目标未在本 crate 测试中验证**，需在 Windows 目标 GPU + JA-12 真窗口集成测试中实测。

## 9. 借鉴来源与取舍

以下仅借鉴交互/结构经验；没有复制其运行时或第三方依赖：

| 来源 | 借鉴点 | 本实现的取舍 |
| --- | --- | --- |
| **pi-gpui** | GPUI 中 `Render`/长生命周期 `Entity` 分离、稳定 ID（节点/边/端口引用稳定）、按可见区域裁剪、动画只在活跃时按 ticker 驱动、避免持续全树动画 | 用 GPUI `Entity` + `canvas` 自绘边；只对可见节点/边生成元素；幽灵 ticker 空闲即停。未采用 pi-gpui 的打包/应用外壳；其 macOS-only app 体积不能作为 Windows 120MiB 证据 |
| **DSH** | 紧凑行高、状态图标/色点、稳定 keyed 身份、空态与只读态、当前项互斥、输入焦点返回 | 复用 `just-ui` 主题 token（`ThemeMode`）；节点/边稳定 ID 命中；Esc/应用后把键盘焦点还给地图根；Inspector/节点面板/右键菜单互斥关闭。未引入其 Web/React 视图 |
| **OpenCode** | 命令面板式搜索、中文文案、侧栏/抽屉切换、焦点恢复 | 双击空白打开节点类型搜索；右侧 Inspector 按需显示；关键交互中文标签和错误均中文化；弹出输入关闭后恢复地图焦点。未引入终端 UI 运行时 |
| **ComfyUI（GraphView / LiteGraph）** | 指针中心缩放、端口/节点拖拽、右键菜单、双击空白搜索建节点、小地图思路 | 世界/屏幕坐标分离并保持指针下世界点不动；端口有类型/唯一性/上下文规则校验；右键动作按节点类别生成；双击空白出节点面板。**不做 minimap**（避免额外常驻绘制与 JA-14 范围膨胀），也不使用 Web/LiteGraph/复杂仪表盘 |
| **Codex** | 安静的单左栏 + 中央主区 + 按需右侧 Inspector + 底部 composer 的壳层节奏 | 本 crate 只提供可嵌入的中央工作流画布与右侧按需 Inspector；左栏与 composer 留给 JA-12 壳层。坚持纯 Rust 原生 GPUI，不嵌入 WebView |
| **仓库内已有实现** | `just-workbench-ui` 的单行输入（IME/选区/剪贴板）模式；`just-ui` 的 Lucide 图标与 theme token；`just-flow-core` 的类型注册表、端口描述、Schema 校验、effective graph、运行状态枚举 | 直接依赖 `just-flow-core` 与 `just-ui`，不重复造领域模型/图标/主题；`FlowTextInput` 针对地图 Inspector/面板场景裁剪为轻量单行实现，未改 `just-workbench-ui` 本身 |

## 10. 已知限制与风险

- **未做真窗口/GPU 目检**：本环境完成 `cargo check/test/clippy` 与无窗口状态测试，没有启动 GPUI 窗口，因此实际字体排版、DPI 缩放、GPU 路径、指针捕获/失焦行为、实时 IME 组合输入与滚动/拖动在真机上的观感仍需 JA-12 集成时目检；JA-22 过渡动画也只验证了策略曲线/状态与编译，未做逐帧像素或帧率测量。
- **未实测 50fps / 120MiB**：CPU 基准只说明布局缓存和交互状态更新成本低，不等价于 GPU 帧率或进程内存。
- **未实现 minimap、多选、框选、撤销/重做、边重连/边右键菜单、节点自动布局、拖到画布边缘自动平移**；边删除通过选中后 Delete。
- **平移仅中键**，不区分触控板双指手势/空格拖拽；滚轮始终缩放，不提供无修饰键的滚轮平移。
- **节点尺寸固定**（宽 224，高度按端口行数），不支持手工调整尺寸；长名称在卡片内省略显示，补全信息在 Inspector 标题。
- **单行文本输入**：点击输入框会将光标置于末尾（不按点击位置定位）；未支持鼠标拖选、双击选词、IME 取消组合的特殊边界；键盘选区/光标、Ctrl+A/C/X/V、Enter、极限字符边界已实现。
- **视图只读打开 Inspector** 时仍可看参数；修改类动作被拒绝且不产生意图。只读右键菜单仍渲染条目，但视图禁用修改项（仅 `OpenInspector` 可点击）；`WorkflowMapState::context_actions()` / `context_actions_for` 本身只依赖文档，不包含 `editable` 过滤。
- **view 不发出 viewport 持久化事件**；需要保存平移/缩放时宿主读取 `state.viewport()` 并自行持久化。
- **同步 host 回调不可重入 view**：见第 2 节；应用文档应排到回调返回之后，避免借用冲突。
- 宿主必须自行保证文档 revision 并发控制、边/节点稳定 ID 分配、`CreateNode` 后 Agent 对话创建/绑定、以及 `UpdateNodeConfig` 后的最终领域校验；视图的本地校验只是 UX 前置校验。
- **JA-19 会话设置**：模型/思考强度只是宿主注入的会话投影；本 crate 不调用 just-session/存储，也不乐观更新选择或显示“已保存”。宿主失败/未接线时保持旧选择；模型切换和当前思考档位不兼容、默认模型不支持某档位等最终校验由宿主/just-session 负责，错误呈现由 JA-12 外壳负责。
- 模型二级列表未做搜索框（默认“跟随全局默认”可作为清空/恢复入口）；模型列表只展示宿主注入的已启用项，当前选中但被禁用/未知的模型以禁用行显示；不改写 `FlowNode` / `NodeKind` / config。
- **JA-19 依赖**：`just-flow-ui` 直接依赖工作区 `just-contracts` 以复用 `ModelSpec` / `ThinkingLevel`（未复制 DTO/枚举），并重导出这两个类型。
- 工作区其他 crate 的 Cargo manifest 在构建时会出现与本 crate 无关的 `missing [lints]` 等 warning；`just-flow-ui` 源码在 `clippy -D warnings` 下为 0 warning。

## 11. 测试与验证

本 crate 的测试均为 headless：

```sh
cargo test --offline -p just-flow-ui
cargo clippy --offline -p just-flow-ui --all-targets -- -D warnings
cargo fmt --all -- --check
```

- `src/geometry.rs` 内 11 个单元测试：世界/屏幕往返、指针锚定缩放、滚轮因子有界、节点/端口布局、Dispatch 动态口、屏幕半径端口命中、边曲线命中/箭头、上下文/类型/唯一端口规则、端口→节点→边命中优先级、reveal 居中。
- `tests/flow_ui_tests.rs` 17 个集成测试：viewport/缩放/平移/reveal、命中与删除选中、节点面板搜索/注入插件/创建事件、节点拖动+3px 屏幕阈值+外部文档推入时保持 override+取消回滚、视图 down/move/up 顺序回归（单击/抖动不发 `MoveNode`，超过阈值仅一次）、拖线合法/非法/重复/唯一端口/只读、右键动作标签与首领不可屏蔽规则、重命名/设首领/旁路/删除/打开对话、Loader 四种类型待保存预览/空值拒绝/一次 Update/切回取消/只读、选择清空或切走复位 Inspector/编辑/待保存 Loader 类型、Agent 绑定对话选项与事件、Dispatch 目标增删/排序/校验/只读不写错误、Judge 条件与模型引用、Plugin Schema 全类型字段/嵌套/JSON/校验错误/未注册类型、RunOverlay 节点/边/端口/运行状态/禁用覆盖/不重建场景、幽灵截断/过滤/不进入文档或命中、100 节点/200 边 CPU 基准与缓存交互，以及 JA-22 动效 epoch/reveal_spec/reduce_motion 回归。
- `tests/agent_settings_tests.rs` 9 个 JA-19 集成测试：Agent/首领菜单入口与旧菜单/首领不可屏蔽语义保持、当前选择与对应会话投影、模型/思考二级菜单路径发出 `SetAgentModel`/`SetAgentThinking` 且文档/节点 kind 不变并保持 `validate_graph` 通过、启用模型过滤与上游 ID、禁用/未知当前模型、六档思考标签与不支持档位禁用及中文提示、默认模型档位由宿主最终校验、无注入/错对话/空投影禁用且不产生意图、只读门控、宿主失败不伪造已保存、默认值清空与重复选择不重复发意图；并包含三组直接 controller 边界回归（空投影、模型全禁用且未选模型/档位、只读）：断言选项为空、choose 全部返回 false、菜单状态不被修改、无 pending、Host 无回调、文档不变且 `validate_graph` 通过，以及 `apply_document` 使投影不可用时清除旧二级列表状态。
- 当前合计 11 个单元测试 + 17 个既有/动效集成测试 + 9 个 JA-19 集成测试 = **37 个测试**；`cargo test --offline -p just-flow-ui` 全部通过（0 failed）。
- 只读模式、中文错误路径、选区/意图队列、稳定 ID、窗口焦点恢复逻辑均在状态/视图代码中覆盖或由编译检查；真实 GPU 窗口运行与视觉验收留待集成环境。
