# just-workbench

JA-07 的工作台领域服务（纯库，无 UI 依赖）：旧任务计划（`TaskService`）、pi 事件时间线投影、侧边对话元数据；JA-32 起新增 **任务时间线**（`TaskTimelineService`，DSH 对齐的任务树/讨论/周期报告/导入导出），对应存储迁移 v9。它只读依赖 `just-contracts`、`just-pi`、`just-store`，不直接调用真实模型/网络；周期报告由宿主注入 `SummaryModelRunner` 与 `TranscriptProvider`。

## 公共 API（crate 根全部 re-export）

### 任务：`TaskService`（`src/task.rs`）

- `TaskService::new(store: SqliteStore)`；`store()` 只读访问底层 store。
- `subscribe() -> Receiver<TaskEvent>`：每次成功 create/update/delete 同步发布事件；`TaskEvent { kind: Created|Updated|Deleted, task_id, conversation_id, task, previous_status, new_status, status_changed, at_ms }`。receiver 断开后下次发布自动清理。
- `create(NewTask) -> ServiceResult<Task>`；`get(id)`；`list(conversation_id)`；`list_all()`；`delete(id)`（子任务由 store 级联删除；删除事件先发根任务、再按 store 顺序发每个被删除的后代 `Deleted` 事件）。
- `update(task_id, TaskPatch) -> ServiceResult<Task>`：`TaskPatch` 的 `title`/`status`/`done`/`total`/`note`/`details` 是 `Option`（`None` 表示不变）；`parent: ParentChange` 默认 `Keep`，可用 `Clear` 或 `Set(id)`（`progress(done, total)` 同时设置两者）。更新前做环检测，再交给 store 做权威校验（计数、Done 要求 `done == total`、父子同对话、跨对话限制等）。
- `tree(conversation_id) -> ServiceResult<Vec<TaskNode>>`：`TaskNode { task, progress, children }`，子项保持 store 的 `created_at ASC, id ASC` 顺序。
- `summary(conversation_id) -> ServiceResult<TaskProgress>`：全部任务自身 `done/total` 的算术和；`TaskProgress { done, total, percent, tasks, completed_tasks }`（`percent = floor(done/total*100)`，`total==0` 为 0，最多 100）。`TaskNode.progress` 是包含本节点在内的子树同口径汇总。
- `NewTask::new(conversation_id, title)` 及 `with_parent/with_status/with_progress/with_note/with_details`；`TaskPatch::new()` 及 `title/status/progress/note/details/parent`。
- 纯逻辑自由函数：`would_create_cycle(tasks, task_id, new_parent_id) -> bool`；`build_task_forest(&[Task]) -> ServiceResult<Vec<TaskNode>>`（拒绝重复 id、缺失父任务、跨对话父子与环，不静默修正）；`summarize_tasks(&[Task]) -> TaskProgress`。

所有持久化都走 `SqliteStore` 现有 task API，不直接写 SQL。`TaskEvent.at_ms` 取已保存任务的 `updated_at`（删除时取当前 UTC 毫秒）。

### 时间线：`TimelineProjector`（`src/timeline.rs`）

输入 `TimelineEventInput { meta: TimelineEventMeta { at_ms, message_id }, event: PiEvent }`（`from_raw(at_ms, serde_json::Value)` 会调用 `PiEvent::from_value`；`with_message_id` 用于稳定消息条目 id）。输出 `Vec<TimelineEntry>`：

```rust
pub struct TimelineEntry {
    pub id: String,
    pub conversation_id: String,
    pub phase: TimelinePhase,          // UserMessage / AssistantMessage / Thinking / ToolCall / FileChange / Error / Turn
    pub title: String,                 // 中文标题；消息/思考预览最多 80 字；错误标题为中文类别 + 最多 240 字预览（均含省略号）
    pub status: TimelineStatus,        // Pending / Running / Succeeded / Failed / Cancelled / Info
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub tool_name: Option<String>,
    pub tool_summary: Option<String>,  // 最多 120 字
    pub file_path: Option<String>,     // 仅 FileChange 条目；ToolCall.file_path 恒为 None
    pub error: Option<String>,         // 失败工具调用最多 240 字；Error 条目最多 480 字
    pub counts: Option<TimelineCounts>, // 仅 Turn：{ total, tools, errors, files }（递归统计子项）
    pub children: Vec<TimelineEntry>,   // 仅 Turn 分组子项
}
```

- 使用：`TimelineProjector::new(conversation_id)` + `apply(&input)`/`apply_all(&[input])`；`entries()`/`into_entries()`；`filtered(filter)`；`clear()`；`rebuild(&events)`。一次性入口 `project_timeline(conversation_id, &events)` 与 `TimelineProjector::project(...)`。
- 纯内存、确定性 id、不读写数据库、不保存消息全文：相同事件 + 元数据每次重建完全一致（`clear()` 后重放、丢弃新建、`rebuild` 均相同）。
- 事件映射：`turn_start` 打开一个 `Turn` 分组（标题「第 N 轮」）；其后事件进入 `children`，`turn_end` 关闭（用户取消语义则 `Cancelled`，优先于错误状态；否则有错误/失败子项则 `Failed`；否则 `Succeeded`）；`agent_settled { aborted: true }` 把进行中的工具/思考标为 `Cancelled` 并把当前轮标为 `Cancelled`（无进行中轮次时标记最近一轮）；`agent_end` 不是终态，不关闭轮次。轮次外的事件直接成为顶层条目。
- `message_end`（权威最终消息）：`role=user` → `UserMessage`（标题为文本预览），`role=assistant` 且正常结束时 → `AssistantMessage`（仅文本预览）；助手消息 `content` 中若含 `thinking` 块且没有流式思考事件也会补出折叠 `Thinking` 条目。若 assistant 的 `stopReason=error` 或非空 `errorMessage`（且 `stopReason` 不是 `aborted`；`content` 可以为空），不生成 `AssistantMessage`，而是投影为中文 `模型错误` 的 `Error` 条目（`Failed`）。若 `stopReason=aborted`（或已由 aborted 的 `ProviderError` 标记）走取消语义：不生成 `Error` 或 `AssistantMessage`、不计错误数，轮次保持 `Cancelled`。
- 思考：`message_update` 的 `thinking_start/thinking_delta/thinking_end` 投影成一个 `Thinking` 条目（`Running` → `Succeeded`，`started_at`/`ended_at` 来自事件时间）；只有 `message_end` 的思考块同样覆盖。
- 工具：`tool_execution_start` → `ToolCall`（`Running`，`tool_summary` 为 args 的有界摘要）；`tool_execution_update` 只确保条目存在；`tool_execution_end` → `Succeeded`/`Failed`，`error` 取结果文本预览，`ended_at` 优先用 `started_at + durationMs`（无 `durationMs` 用事件时间），因此 `ended_at - started_at` 就是工具耗时。
- 文件改动：对成功的文件修改类工具（`edit`、`write`、`apply_patch`、`str_replace`、`create_file`、`write_file`、`edit_file`、`delete_file`、`move_file`、`multi_edit`、`notebook_edit`、`replace_file_content`、`multi_replace_file_content` 及 `edit_*`/`*_edit`）从 args 的 `path`/`file_path`/`file`/`target`/`paths`/`files`（可为字符串或数组）或 patch 文本的 `*** Update File:`/`*** Add File:`/`*** Delete File:`/`*** Move to:` 行提取全部路径，按出现顺序去重，每个路径各发一个同组 `FileChange` 条目（`file_path`、`tool_name`、起止时间）；`ToolCall.file_path` 恒为 `None`，路径只在 `FileChange` 上。失败的文件工具只保留失败的 `ToolCall`，不伪造改动。
- 错误与取消：`PiEventKind::Error`（扩展/模型/其他）、非成功的 `ProcessExited`（错误文案为「进程退出码：N」/「进程被信号终止（无退出码）」）、`message_update` 的 `MessageDelta::ProviderError`（`reason` 不是 `aborted`）、以及 assistant `message_end` 的模型失败，均生成 `Error`（`Failed`，带 `error`）；在轮次内成为子项并把轮次判为失败。真实 pi 的 `ProviderError.error` 可能是完整 `AssistantMessage` 的 JSON 字符串：只从 `errorMessage`（字符串或对象）及常见错误字段提取可读消息，**优先 `errorMessage`、忽略 `content` 流式正文、绝不输出原始 JSON 或 `api`/`provider`/`model`/`timestamp`**；无法提取时回退中文「模型调用失败」。真实 pi 一次模型失败同时产生 `ProviderError` 和带错误的 `message_end` 时，复用同一轮的首个 Error 条目并用最终 `errorMessage` 更新，避免重复条目与重复错误计数。`ProviderError.reason=aborted`、其 `error` 内 `stopReason=aborted` 或 assistant `message_end.stopReason=aborted` 均按用户取消处理：不生成 Error、不计错误数、进行中的工具/思考标 `Cancelled`、轮次保持 `Cancelled`。
- 筛选：`TimelineFilter::{All, Errors, Files}`（`ALL`、`label_zh()` 中文「全部/错误/文件」）；`filter_timeline(&entries, filter)` 递归剪枝，保留包含匹配子项的轮次/父分组；`TimelineEntry::matches_filter` 判断单个条目（Errors：Error 阶段 / Failed 状态 / 有 error；Files：FileChange 或带 file_path）。
- 时间线不写 DB；由调用方持有/重放 pi 事件即可重建。

### 侧边对话：`SidechatService`（`src/sidechat.rs`）

- `SidechatAnchor::{CompletedUserMessage{entry_id}, CompletedAssistantMessage{entry_id}, TurnBoundary{after_entry_id: Option<String>}}`；`label_zh()`、`after_entry_id()`。`Completed*` 由调用方保证消息已完成（服务不持有消息日志）。
- `SidechatService::new(store)`；`with_forker(Arc<dyn SidechatForker>)` 或 `with_fork_callback(|&ForkRequest| -> ServiceResult<ForkedSession>)` 注入实际 pi fork；`ForkRequest { origin_conversation_id, origin_session_path, anchor }`，`ForkedSession { session_path: Option<String> }`。
- `create_sidechat(origin_conversation_id, anchor) -> ServiceResult<Sidechat>` / `create_sidechat_with_title(...)`：校验锚点与来源必须是 Main →（可选）调用 fork 回调 → 用 `SqliteStore::new_conversation` 写入 `ConversationOrigin::Side{origin_conversation_id, after_entry_id}` → 若 fork 返回 `session_path` 则回填。默认标题「侧边对话 · 原标题」。返回 `Sidechat { conversation, source: SidechatSource{conversation_id, anchor}, saved_as_main }`。
- 侧边对话使用 store 的 origin 隔离，不出现在 `main_conversations`/`list_main_conversations`；`list_sidechats_for(origin_conversation_id: Option<&str>)` 可列侧边对话；`source_of(conversation_id)` 返回来源（对已保存的对话，服务内存登记表保留来源；数据库 origin 按契约变为 Main）。
  - **已知限制（R2，非跨重启持久）**：`source_of` 对已 `save_as_main` 的对话仅依赖当前服务实例（及其克隆）的进程内 `tracked` 登记表，不写入数据库；进程重启后该对话已是 `Main`，`source_of` 将返回 `None`，无法恢复原始侧边来源。数据库 schema 未改（本工单禁止修改 schema），需要跨重启溯源时应由后续票扩展存储契约。
- `save_as_main(side_conversation_id) -> ServiceResult<Sidechat>`：把 store 中 `origin` 改为 `Main`（之后进入主对话列表）；重复保存幂等；普通主对话/子代理对话返回 `InvalidInput`。
- 服务只通过 store 既有 conversation API 工作，不改 schema；`tracked` 来源登记只在内存、随服务克隆共享，不写入数据库（因此不能跨重启恢复来源，见上方 R2 已知限制）。

### 任务时间线（JA-32：`task_timeline.rs` / `task_timeline_model.rs`）

- `TaskTimelineService::new(store)`：每个主会话可有活动任务树；树/任务/讨论/报告存 `just-store` 的 `task_timeline` 表（集成后 schema v9）。任务六态、权重、note、优先级与 history 由模型/服务写入，子代理会话不提供时间线工具与提示。
- 5 个工具处理器：`handle_timeline_tool(service, ctx, name, params)`，名称 `timeline_tree` / `timeline_tasks` / `timeline_pull` / `timeline_read` / `timeline_reply`；`TimelineToolContext { conversation_id, is_subagent }`。
- 导入/导出：`.timeline.json` 计划导入始终创建新树 id（活动叶子变 `paused` 并附 note），`TimelineImportOptions { notify_agent: bool }`，不做幂等复用；`notify_agent` 只生成 continuation 文本。运行中 `set_running` / `is_running` 守卫删除树与导入；`delete_tree` 在事务内校验树归属并按 `target_tree_id` 清理讨论。
- 周期报告：`generate_due_reports(conversation_id, now, runner, workspace_id, transcript)`。`ActivityInput { tool_count, ranges, open }` 中 `tool_count` 为会话累计水位、`ranges` 为观察到活动区间；`tool_delta = tool_count - previous_covered`，任务 `updated_at`/history 更新也计活动，无活动只推进水位。
- 门禁与提示：先解析时间线总结模型（`resolve_summary_model`：时间线专用默认 → 全局默认），再校验 `SummaryModelRunner::model_id()` 与 `SummaryInput.model`，并要求 `TranscriptProvider::transcript_prefix(conversation_id, start_ms, end_ms)` 返回非空片段；缺失/空片段/错误记 failure，不调用模型。`NoModel` 或未注入 runner 属于跳过，写独立 notice 键 `just-app.timeline.report_notice.<conversation>`；真正失败写 `just-app.timeline.report_failure.<conversation>`，成功 `add_report` 后清理旧 failure/notice。
- 报告保留：`add_report` 按调度器 `retention_ms` / `max_reports` 触发 `prune_timeline_reports_with`（默认 7 天 / 50,400 条）；`ReportScheduler` 配置可覆盖。`SummaryInput.model` 显式携带解析模型，`child_reports` 汇总层带子报告摘要。
- 旧任务板 `TaskService` 与活动时间线 `TimelineProjector` 保留为库 API/历史数据，UI 不再挂载旧任务板。

## 测试与 fixtures

- `tests/task_service.rs`：store CRUD/事件订阅、环与跨对话拒绝、嵌套进度汇总、fixture 树与坏树拒绝。
- `tests/timeline.rs`：fixture 事件 → 分组条目（工具耗时/文件改动/错误/取消）、筛选、丢弃重建与 clear/rebuild 可重复、长消息只留预览；真实 `ProviderError` 与 assistant `message_end` 失败回归（含完整 AssistantMessage JSON 载荷只取 `errorMessage`）、真实 aborted 载荷取消语义、同轮失败去重、多文件 `apply_patch` 每个去重路径各发 `FileChange`。
- `tests/sidechat.rs`：来源记录、主列表隔离、fork 回调（含 turn 边界/闭包注入）、保存为主会话、非法来源不触发 fork。
- `fixtures/workbench/tasks.json`、`timeline_events.json`、`sidechat.json` 是可读的示例输入/快照；测试直接加载它们。

```powershell
cargo test -p just-workbench
cargo clippy -p just-workbench --all-targets -- -D warnings
```