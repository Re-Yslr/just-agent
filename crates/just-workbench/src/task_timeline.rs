//! 任务时间线（JA-32，对齐 DSH timeline/todo）：服务、周期报告与模型工具。
//!
//! 独立实现；所有写操作在每会话互斥锁 + SQLite 事务中执行，成功后发布 TimelineChanged。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{Clock, ServiceError, ServiceResult, Timestamp};
use just_settings::SettingsService;
use just_store::SqliteStore;
use just_store::{TimelineAnnotationRecord, TimelineReportRecord, TimelineTaskRecord, TimelineTreeRecord};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use crate::task_timeline_model::*;

const MAX_ANNOTATIONS: usize = 10_000;
/// 时间线 guidance：多步规划与完成前自检。
pub const GUIDANCE_PLANNING: &str = "## 任务规划（任务时间线）\n\n进行实质性的多步工作前，先复用目标的任务树，或用 timeline_tree 新建；按交付物分组，把大步骤拆成可检查的子任务。在检查点用 timeline_tasks 更新叶子，并在范围变化时修订任务树，保留已完成的工作。\n\n在计划工作的最终答复前，保存进度并调用 timeline_pull 检查该目标。在范围内继续可执行的工作并重复检查。重新核对被阻塞的依赖一次，并记录仍然阻塞的事项。只有用户要求时才恢复已暂停的工作。\n\n共享任务树由你负责维护。委派前先保存任务。给子代理的指派与改派必须包含 \"Timeline: tree=<id>; tasks=<ids>\"、范围与完成标准。转达相关讨论与暂停/继续请求。保存子代理的进度与阻塞，确认结果后再标记完成，并由你保存共享回复。等待子代理时保存进度并让出本轮。\n\n周期报告在启用时独立运行；回复始终聚焦用户的工作。\n";
/// 时间线 guidance：时间线工具描述附带的写作规范。
pub const GUIDANCE_TOOL_TASK_PROMPT: &str = "标题使用简短、结果导向的表述；note 写清楚本轮改变了什么（结果或阻塞），details 写证据、限制与影响；完成状态前先核对证据。";
/// 隐藏的运行时 guidance 段名（规划）。
pub const GUIDANCE_SECTION_PLANNING: &str = "timeline:planning";
/// 隐藏的运行时 guidance 段名（状态）。
pub const GUIDANCE_SECTION_STATE: &str = "timeline:state";
/// 隐藏的运行时 guidance 段名（维护提醒）。
pub const GUIDANCE_SECTION_MAINTENANCE: &str = "timeline:maintenance";
/// 连续多少个主代理迭代没有成功调用 timeline_tasks 后触发简版维护提醒。
pub const MAINTENANCE_REMINDER_ITERATIONS: u32 = 24;
/// 简版维护提醒文本（与 01 runtime 的迭代计数配合）。
pub const GUIDANCE_MAINTENANCE: &str = "任务进度检查点：保存当前目标的任务树进度；若这个多步目标还没有任务树，先用 timeline_tree 新建。选择下一项工作时使用 timeline_pull。";
/// 未结束讨论的提醒尾注（timeline:state 的一部分）。
pub const GUIDANCE_STATE_OPEN_DISCUSSIONS: &str = "请在安全检查点处理未结束的讨论。需要完整消息或上下文时用 timeline_read 并传入 annotation；用 timeline_reply 保存回复。确认暂停或继续前，先把请求落实到对应范围的任务。";

const GUIDANCE_CONTEXT_ITEM_LIMIT: usize = 12;
const GUIDANCE_CONTEXT_NOTE_LIMIT: usize = 160;

/// 生成 timeline:state 运行时 guidance 文本：当前活动树未完成顶层任务/组、全树有效优先级队列、
/// 未结束讨论（无回复且控制请求尚未有结果）。没有树也没有未结束讨论时返回空串，不注入。
pub fn guidance_state(view: &TimelineView) -> String {
    let mut trees = Vec::new();
    for tree in &view.trees {
        let priorities = effective_priority(&tree.tasks);
        let parents: HashSet<&str> = tree
            .tasks
            .iter()
            .filter(|task| task.status != TaskTimelineStatus::Retired)
            .filter_map(|task| task.parent.as_deref())
            .collect();
        let mut unfinished: Vec<&TimelineTask> = tree
            .tasks
            .iter()
            .filter(|task| {
                !parents.contains(task.id.as_str())
                    && !matches!(task.status, TaskTimelineStatus::Done | TaskTimelineStatus::Retired)
            })
            .collect();
        unfinished.sort_by_key(|task| priority_rank(priorities.get(&task.id).copied().flatten()));
        let selected: Vec<&TimelineTask> =
            unfinished.iter().take(GUIDANCE_CONTEXT_ITEM_LIMIT).copied().collect();
        let mut item = Map::new();
        item.insert("id".to_owned(), json!(tree.id));
        item.insert("title".to_owned(), json!(tree.title));
        let root_status =
            measure_tasks(&tree.tasks).get(&None).map(|measure| measure.status.as_str()).unwrap_or("pending");
        item.insert("status".to_owned(), json!(root_status));
        if !unfinished.is_empty() {
            item.insert("unfinished".to_owned(), json!(unfinished.len()));
        }
        if view.active_tree_id.as_deref() == Some(tree.id.as_str()) {
            let by_id: HashMap<&str, &TimelineTask> =
                tree.tasks.iter().map(|task| (task.id.as_str(), task)).collect();
            let mut groups: HashSet<&str> = HashSet::new();
            for task in &selected {
                let mut parent = task.parent.as_deref();
                while let Some(parent_id) = parent {
                    if groups.contains(parent_id) || groups.len() >= GUIDANCE_CONTEXT_ITEM_LIMIT {
                        break;
                    }
                    groups.insert(parent_id);
                    parent = by_id.get(parent_id).and_then(|group| group.parent.as_deref());
                }
            }
            if !groups.is_empty() {
                let group_items: Vec<Value> = tree
                    .tasks
                    .iter()
                    .filter(|task| groups.contains(task.id.as_str()))
                    .map(|task| {
                        let mut group = Map::new();
                        group.insert("id".to_owned(), json!(task.id));
                        if let Some(parent) = &task.parent {
                            group.insert("parent".to_owned(), json!(parent));
                        }
                        group.insert("title".to_owned(), json!(task.title));
                        Value::Object(group)
                    })
                    .collect();
                item.insert("groups".to_owned(), Value::Array(group_items));
            }
            let task_items: Vec<Value> = selected
                .iter()
                .map(|task| {
                    let mut entry = Map::new();
                    entry.insert("id".to_owned(), json!(task.id));
                    if let Some(parent) = &task.parent {
                        entry.insert("parent".to_owned(), json!(parent));
                    }
                    entry.insert("title".to_owned(), json!(task.title));
                    entry.insert("status".to_owned(), json!(task.status.as_str()));
                    let done = task.done_units();
                    if done != [0, 1] {
                        entry.insert("done".to_owned(), json!(done));
                    }
                    if !task.note.is_empty() {
                        let note: String = task.note.chars().take(GUIDANCE_CONTEXT_NOTE_LIMIT).collect();
                        entry.insert("note".to_owned(), json!(note));
                    }
                    if let Some(priority) = priorities.get(&task.id).copied().flatten() {
                        entry.insert("priority".to_owned(), json!(priority.as_str()));
                    }
                    Value::Object(entry)
                })
                .collect();
            item.insert("tasks".to_owned(), Value::Array(task_items));
        }
        trees.push(Value::Object(item));
    }
    let open_annotations: Vec<&Annotation> = view
        .annotations
        .iter()
        .filter(|annotation| {
            annotation.reply.is_none()
                && annotation.control.as_ref().is_none_or(|control| control.outcome.is_none())
        })
        .collect();
    if trees.is_empty() && open_annotations.is_empty() {
        return String::new();
    }
    let mut payload = Map::new();
    payload.insert("selectedTree".to_owned(), json!(view.active_tree_id));
    payload.insert("trees".to_owned(), Value::Array(trees));
    let mut prioritized: Vec<(u8, Value)> = Vec::new();
    for tree in &view.trees {
        let priorities = effective_priority(&tree.tasks);
        for task in leaves(&tree.tasks) {
            if !matches!(task.status, TaskTimelineStatus::Active | TaskTimelineStatus::Pending) {
                continue;
            }
            let Some(priority) = priorities.get(&task.id).copied().flatten() else {
                continue;
            };
            prioritized.push((
                priority_rank(Some(priority)),
                json!({
                    "tree": tree.id,
                    "task": task.id,
                    "title": task.title,
                    "priority": priority.as_str(),
                    "status": task.status.as_str(),
                }),
            ));
        }
    }
    prioritized.sort_by_key(|(rank, _)| *rank);
    let priority_items: Vec<Value> =
        prioritized.into_iter().take(GUIDANCE_CONTEXT_ITEM_LIMIT).map(|(_, value)| value).collect();
    if !priority_items.is_empty() {
        payload.insert("priorities".to_owned(), Value::Array(priority_items));
    }
    if !open_annotations.is_empty() {
        let annotation_items: Vec<Value> = open_annotations
            .iter()
            .take(GUIDANCE_CONTEXT_ITEM_LIMIT)
            .map(|annotation| {
                let mut entry = Map::new();
                entry.insert("id".to_owned(), json!(annotation.id));
                entry.insert(
                    "target".to_owned(),
                    serde_json::to_value(&annotation.target).unwrap_or(Value::Null),
                );
                if let Some(control) = &annotation.control {
                    entry.insert("requestedAction".to_owned(), json!(control.action.as_str()));
                }
                Value::Object(entry)
            })
            .collect();
        payload.insert("openAnnotations".to_owned(), Value::Array(annotation_items));
    }
    let mut text = format!("当前任务时间线计划（回合开始状态，不是新请求）：{}", Value::Object(payload));
    if !open_annotations.is_empty() {
        text.push('\n');
        text.push_str(GUIDANCE_STATE_OPEN_DISCUSSIONS);
    }
    text
}

/// 读取会话时间线并生成 timeline:state guidance 文本。
pub fn guidance_state_for(service: &TaskTimelineService, conversation_id: &str) -> ServiceResult<String> {
    service.view(conversation_id).map(|view| guidance_state(&view))
}

/// 简版维护提醒计数接口：01 runtime 在每次主代理迭代开始前调用 record_iteration，
/// 每次 timeline_tasks 工具结束后调用 record_tool_result("timeline_tasks", is_error)；
/// 连续达到阈值（默认 24）次迭代没有成功更新任务时，在下一轮请求准入时注入 reminder()。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineMaintenanceTracker {
    threshold: u32,
    turn: Option<u64>,
    last_step: Option<u64>,
    stale: u32,
}

impl Default for TimelineMaintenanceTracker {
    fn default() -> Self {
        Self::new(MAINTENANCE_REMINDER_ITERATIONS)
    }
}

impl TimelineMaintenanceTracker {
    /// 使用给定阈值（至少 1）创建计数接口。
    pub fn new(threshold: u32) -> Self {
        Self { threshold: threshold.max(1), turn: None, last_step: None, stale: 0 }
    }

    /// 阈值。
    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    /// 记录一次主代理迭代（同一 turn 的同一 step 只计一次）；返回本次是否计入。
    pub fn record_iteration(&mut self, turn: u64, step: u64) -> bool {
        if self.turn != Some(turn) {
            self.turn = Some(turn);
            self.last_step = None;
            self.stale = 0;
        }
        if self.last_step == Some(step) {
            return false;
        }
        self.last_step = Some(step);
        self.stale = self.stale.saturating_add(1);
        true
    }

    /// 记录工具结果：仅成功的 timeline_tasks 清零连续计数。
    pub fn record_tool_result(&mut self, name: &str, is_error: bool) {
        if name == "timeline_tasks" && !is_error {
            self.stale = 0;
        }
    }

    /// 当前连续未成功更新任务的迭代数。
    pub fn stale_iterations(&self) -> u32 {
        self.stale
    }

    /// 是否达到提醒阈值。
    pub fn should_remind(&self) -> bool {
        self.stale >= self.threshold
    }

    /// 达到阈值时返回简版维护提醒文本；否则 None。
    pub fn reminder(&self) -> Option<&'static str> {
        self.should_remind().then_some(GUIDANCE_MAINTENANCE)
    }

    /// 清空计数（例如会话切换或子代理）。
    pub fn reset(&mut self) {
        self.turn = None;
        self.last_step = None;
        self.stale = 0;
    }
}

/// 时间线事件：UI/宿主订阅后刷新对应会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimelineChanged {
    /// 对话 id。
    pub conversation_id: String,
    /// 变化的树 id（删除时为被删除树或当前选中树；可能为空）。
    pub tree_id: Option<String>,
}

/// 时间线事件接收端：应用可注入回调或 mpsc。
pub trait TimelineEventSink: Send + Sync {
    /// 处理一次变化。
    fn publish(&self, event: TimelineChanged);
}

impl<F> TimelineEventSink for F
where
    F: Fn(TimelineChanged) + Send + Sync,
{
    fn publish(&self, event: TimelineChanged) {
        self(event);
    }
}

/// 默认空事件接收端（订阅使用服务内建的 mpsc 总线）。
pub struct NoopTimelineEventSink;
impl TimelineEventSink for NoopTimelineEventSink {
    fn publish(&self, _event: TimelineChanged) {}
}

/// 模型工具调用上下文。
#[derive(Debug, Clone, Default)]
pub struct TimelineToolContext {
    /// 当前对话 id。
    pub conversation_id: String,
    /// 是否来自子代理会话（子代理不能使用 timeline_*）。
    pub is_subagent: bool,
}

/// 工具错误（稳定错误码 + 中文消息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineToolError {
    /// invalid_input / not_allowed / not_found / conflict / internal。
    pub code: &'static str,
    /// 中文消息。
    pub message: String,
}

impl TimelineToolError {
    /// 从 ServiceError 映射：PermissionDenied→not_allowed，其余同名码。
    pub fn from_service(error: ServiceError) -> Self {
        let code = match &error {
            ServiceError::InvalidInput { .. } => "invalid_input",
            ServiceError::NotFound { .. } => "not_found",
            ServiceError::Conflict { .. } => "conflict",
            ServiceError::PermissionDenied { .. } => "not_allowed",
            _ => "internal",
        };
        Self { code, message: error.message().to_owned() }
    }

    /// 构造错误。
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for TimelineToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for TimelineToolError {}

/// 单任务 patch 输入（字段 None 表示保持原值）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct TimelineTaskPatch {
    /// 任务 id。
    pub id: String,
    /// 父任务；外层 None 保持，内层 None 移到根。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<Option<String>>,
    /// 标题。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 范围说明。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 状态。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskTimelineStatus>,
    /// 叶子计数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<[u32; 2]>,
    /// 权重。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    /// note。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// details。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// 与 retired 搭配的子树标记。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtree: Option<bool>,
}

/// 新任务草稿（新任务的计数/状态可选，默认 0/1 + pending）。
#[derive(Debug, Clone, Serialize)]
pub struct NewTimelineTask {
    /// 树内 id。
    pub id: String,
    /// 父任务 id。
    pub parent: Option<String>,
    /// 标题（必填）。
    pub title: String,
    /// 范围说明。
    #[serde(default)]
    pub description: Option<String>,
    /// 状态。
    #[serde(default)]
    pub status: Option<TaskTimelineStatus>,
    /// 计数。
    #[serde(default)]
    pub done: Option<[u32; 2]>,
    /// 权重。
    #[serde(default)]
    pub weight: Option<f64>,
    /// note。
    #[serde(default)]
    pub note: String,
    /// details。
    #[serde(default)]
    pub details: String,
    /// 优先级（仅导入检查点使用）。
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    /// 历史（仅导入检查点使用）。
    #[serde(default)]
    pub history: Vec<TaskRevision>,
}

/// 一次批量 patch 的选项。
#[derive(Debug, Clone, Default)]
pub struct TimelinePatchInput {
    /// 指定树；None 使用当前选中树。写入成功后该树成为当前树。
    pub tree: Option<String>,
    /// 新任务列表。
    pub create: Vec<NewTimelineTask>,
    /// 更新列表。
    pub patches: Vec<TimelineTaskPatch>,
    /// 来自检查点（不要求内部状态转换的 note）。
    pub source_from_checkpoint: bool,
}

/// patch 返回回执。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineTaskReceipt {
    /// 回执版本。
    pub version: u32,
    /// 树 id。
    pub tree: String,
    /// 计划标题。
    pub title: String,
    /// 分支标题（存在共同父任务时）。
    pub branch: Option<String>,
    /// 修改时间。
    pub at: i64,
    /// 上次任务更新时间。
    pub previous_at: Option<i64>,
    /// 修改前总进度。
    pub before: f64,
    /// 修改后总进度。
    pub after: f64,
    /// 语义变化的任务数。
    pub total: usize,
    /// 预览任务（最多 6 个）。
    pub tasks: Vec<TimelineReceiptTask>,
}

/// 回执中的单个任务变化。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimelineReceiptTask {
    /// 任务 id。
    pub id: String,
    /// 标题。
    pub title: String,
    /// note 或说明。
    pub note: String,
    /// 当前状态。
    pub status: TaskTimelineStatus,
    /// 修改前进度。
    pub before: f64,
    /// 修改后进度。
    pub after: f64,
}

/// 优先级候选（供 pull / 上下文的优先工作列表）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrioritizedWork {
    /// 树 id。
    pub tree: String,
    /// 任务 id。
    pub task: String,
    /// 标题。
    pub title: String,
    /// 有效优先级。
    pub priority: TaskPriority,
    /// 状态。
    pub status: TaskTimelineStatus,
}

/// 批量 patch 结果。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelinePatchOutcome {
    /// 树 id。
    pub tree: String,
    /// 根进度。
    pub progress: Measure,
    /// 回执。
    pub receipt: TimelineTaskReceipt,
}

/// pull 分类计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct PullCounts {
    /// active 叶子。
    pub active: usize,
    /// pending 叶子。
    pub pending: usize,
    /// blocked 叶子。
    pub blocked: usize,
    /// paused 叶子。
    pub paused: usize,
    /// done 叶子。
    pub done: usize,
}

/// pull 建议。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PullTask {
    /// 任务 id。
    pub id: String,
    /// 父任务 id。
    pub parent: Option<String>,
    /// 标题。
    pub title: String,
    /// 状态。
    pub status: TaskTimelineStatus,
    /// 计数。
    pub done: [u32; 2],
    /// note。
    pub note: String,
    /// 有效优先级。
    pub priority: Option<TaskPriority>,
}

/// pull 返回。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelinePullResult {
    /// 树摘要（无树为 None）。
    pub tree: Option<TreeSummary>,
    /// work / recheck-blocked / paused / done / plan。
    pub next: String,
    /// 分类计数。
    pub counts: PullCounts,
    /// 候选叶子（最多 limit）。
    pub tasks: Vec<PullTask>,
    /// 候选总数。
    pub total: usize,
    /// 是否还有更多。
    pub has_more: bool,
    /// 时间线错误（报告失败等）。
    pub error: Option<String>,
}

/// 树摘要。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeSummary {
    /// 树 id。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 根进度。
    pub progress: MeasureSummary,
}

/// 序列化的度量摘要。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeasureSummary {
    /// 进度。
    pub progress: f64,
    /// 状态。
    pub status: TaskTimelineStatus,
}

impl From<&Measure> for MeasureSummary {
    fn from(measure: &Measure) -> Self {
        Self { progress: measure.progress, status: measure.status }
    }
}

/// 可读任务（模型读视图）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadableTask {
    /// 任务 id。
    pub id: String,
    /// 父任务 id。
    pub parent: Option<String>,
    /// 标题。
    pub title: String,
    /// 说明。
    pub description: String,
    /// note。
    pub note: String,
    /// details。
    pub details: String,
    /// 权重。
    pub weight: f64,
    /// 自身优先级。
    pub priority: Option<TaskPriority>,
    /// 有效优先级。
    pub effective_priority: Option<TaskPriority>,
    /// group 或 leaf。
    pub kind: String,
    /// 派生状态。
    pub status: TaskTimelineStatus,
    /// 派生进度。
    pub progress: f64,
    /// 叶子计数（仅叶子）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<[u32; 2]>,
}

/// 可读树。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadableTree {
    /// 树 id。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 说明。
    pub description: String,
    /// 根进度。
    pub progress: Option<MeasureSummary>,
    /// 全部任务。
    pub tasks: Vec<ReadableTask>,
}

/// 读取请求。
#[derive(Debug, Clone, Default)]
pub struct TimelineReadRequest {
    /// 树 id。
    pub tree: Option<String>,
    /// 任务 id。
    pub task: Option<String>,
    /// 报告 id。
    pub report: Option<String>,
    /// 讨论 id。
    pub annotation: Option<String>,
    /// 叶子状态过滤：unfinished 或六态之一。
    pub status: Option<String>,
    /// 叶子列表上限（1–50，默认 12）。
    pub limit: Option<usize>,
}

/// 读取结果（按请求类型填充相应字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimelineReadOutcome {
    /// 单条讨论。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<Value>,
    /// 单条讨论的上下文。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
    /// 单条报告。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<TimelineReport>,
    /// 单条报告的讨论。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Vec<Value>>,
    /// 树（读取单任务时为摘要）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<Value>,
    /// 单任务详情。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<ReadableTask>,
    /// 全部树摘要。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<Vec<TreeListEntry>>,
    /// 最近报告摘要。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reports: Option<Value>,
    /// 状态查询的叶子列表。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Value>>,
    /// 状态查询的未完成叶子总数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    /// 是否还有更多叶子。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    /// 错误提示。
    pub error: Option<String>,
}

/// 树列表项。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeListEntry {
    /// 树 id。
    pub id: String,
    /// 标题。
    pub title: String,
}

/// reply 结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineReplyOutcome {
    /// 讨论 id。
    pub annotation: String,
    /// 是否已解决普通讨论。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved: Option<bool>,
    /// 控制请求已回复。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replied: Option<bool>,
    /// 控制计划状态或 unconfirmed。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_state: Option<String>,
}

/// 导入选项。
///
/// 导入始终创建一棵新的时间线树（新树 id），并把活动叶子置为 paused；不提供幂等重试
/// 或复用旧树的语义。notify_agent 仅决定是否生成供宿主发送的继续执行文本。
#[derive(Debug, Clone, Default)]
pub struct TimelineImportOptions {
    /// 导入后通知智能体继续执行：返回的 continuation 文本供宿主作为用户消息发送。
    pub notify_agent: bool,
}

/// 导入结果。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineImportOutcome {
    /// 新树。
    pub tree: TimelineTree,
    /// 预览。
    pub preview: CheckpointPreview,
    /// 活动叶子（已置 paused，附 note）。
    pub resume: Vec<String>,
    /// 是否生成了继续执行的用户消息文本。
    pub notified: bool,
    /// 继续执行消息文本。
    pub continuation: Option<String>,
}

/// 周期调度配置。
#[derive(Debug, Clone, PartialEq)]
pub struct ReportScheduler {
    /// 基础周期（默认 15 分钟）。
    pub interval_ms: i64,
    /// 汇总因子（默认 [4,4] → 15m/1h/4h）。
    pub rollup_factors: Vec<i64>,
    /// 保留时长（默认 7 天）。
    pub retention_ms: i64,
    /// 保留条数（默认 50,400）。
    pub max_reports: usize,
    /// 自动调度开关（默认开）。
    pub enabled: bool,
}

impl Default for ReportScheduler {
    fn default() -> Self {
        Self {
            interval_ms: DEFAULT_REPORT_INTERVAL_MS,
            rollup_factors: DEFAULT_ROLLUP_FACTORS.to_vec(),
            retention_ms: REPORT_RETENTION_MS,
            max_reports: MAX_REPORTS,
            enabled: true,
        }
    }
}

impl ReportScheduler {
    /// 从配置计算各层级周期。
    pub fn periods(&self) -> Vec<i64> {
        let mut periods = vec![self.interval_ms.max(1)];
        let mut current = self.interval_ms.max(1);
        for factor in &self.rollup_factors {
            current = ((current as f64) * ((*factor).max(1) as f64)).round() as i64;
            periods.push(current);
        }
        periods
    }

    /// JSON 策略字符串（与 DSH 兼容的 [interval, factor...]）。
    pub fn policy(&self) -> String {
        let mut values = vec![self.interval_ms];
        values.extend(self.rollup_factors.iter().copied());
        serde_json::to_string(&values).unwrap_or_else(|_| format!("[{}]", self.interval_ms))
    }
}

/// 某对话的活动观察（调度器据此决定是否报告）。
///
/// 语义：tool_count 是**自会话开始以来的累计工具调用数**（只增不减）；调度器把上次报告
/// 的 covered 水位作为已计入点，只把增量视为新活动。ranges 是宿主观察到的活动区间
/// [start,end]（毫秒时间戳），只统计与上一报告结束之后窗口重叠的部分；open 表示当前
/// 仍有打开的回合。任务 patch 更新（updated_at/history.at）落在窗口内也属于活动。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActivityInput {
    /// 主会话是否正在有活动回合（running 且有活动）。
    pub running: bool,
    /// 已观察到的工具调用累计数（历史水位，不是本周期增量）。
    pub tool_count: u64,
    /// 活动区间 [start,end]（已开始/结束的 burst，时间戳毫秒）。
    pub ranges: Vec<[i64; 2]>,
    /// 是否仍有打开的回合。
    pub open: bool,
}

/// 主会话片段提供者：由宿主（合并后由 just-runtime）捕获指定窗口内的主会话文本。
/// 返回该窗口内的用户/助手消息、关键工具调用等可读前缀；不得静默返回空串以外的占位，
/// 空片段会被调度器视为失败而不是发送空上下文给模型。
pub trait TranscriptProvider: Send + Sync {
    /// 捕获 [start_ms, end_ms] 窗口内的主会话片段。
    fn transcript_prefix(&self, conversation_id: &str, start_ms: i64, end_ms: i64) -> Result<String, String>;
}

/// 一次报告生成的输入。
#[derive(Debug, Clone, PartialEq)]
pub struct SummaryInput {
    /// 对话 id。
    pub conversation_id: String,
    /// 树 id。
    pub tree_id: String,
    /// 设置解析出的模型 id（timeline_summary_default → 全局默认）。
    pub model: String,
    /// 周期层级。
    pub level: u32,
    /// 覆盖区间。
    pub start_ms: i64,
    /// 覆盖终点。
    pub end_ms: i64,
    /// 来源（Model 才调用模型）。
    pub source: ReportSource,
    /// 主会话片段（捕获的前缀/时间窗口文本或消息）。
    pub transcript_prefix: String,
    /// 当前树摘要（JSON 文本）。
    pub tree_summary: String,
    /// 下级子报告摘要（层级 >0 时）。
    pub child_reports: Vec<Value>,
    /// 覆盖到的工具调用次数。
    pub tool_count: u64,
    /// 活动区间。
    pub ranges: Vec<[i64; 2]>,
    /// 有效工作时长。
    pub work_ms: Option<i64>,
}

/// 报告模型运行器：合并时由 lead 用一次性 pi 无工具会话实现。
pub trait SummaryModelRunner: Send + Sync {
    /// 调用的模型 id（来自设置；None 表示未解析）。
    fn model_id(&self) -> Option<String>;
    /// 对提示返回模型文本（应为 JSON）。
    fn run(&self, input: &SummaryInput) -> Result<String, String>;
}

/// 本次调度生成的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct ReportGenerationOutcome {
    /// 对话 id。
    pub conversation_id: String,
    /// 生成的报告（升序）。
    pub reports: Vec<TimelineReport>,
    /// 跳过原因：no-model / no-activity / disabled。
    pub skipped: Option<ReportSkip>,
    /// 失败消息（已写入 failure 记录）。
    pub failure: Option<String>,
}

/// 跳过原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportSkip {
    /// 无可用模型。
    NoModel,
    /// 未到周期。
    NotDue,
    /// 调度关闭。
    Disabled,
}

enum ReportModelGate<'a> {
    Ready { model: String, runner: &'a dyn SummaryModelRunner },
    SkipNoModel(&'static str),
    Failed(String),
}

fn gate_report_model<'a>(
    service: &TaskTimelineService,
    workspace_id: Option<&str>,
    runner: Option<&'a dyn SummaryModelRunner>,
) -> ReportModelGate<'a> {
    let Some(model) = service.resolve_summary_model(workspace_id) else {
        return ReportModelGate::SkipNoModel("没有可用的时间线总结模型，请在设置中选择模型");
    };
    let Some(runner) = runner else {
        return ReportModelGate::SkipNoModel("未接入周期报告模型运行器");
    };
    if let Some(runner_model) = runner.model_id() {
        if runner_model != model {
            return ReportModelGate::Failed(format!(
                "周期报告运行器模型 {runner_model} 与设置解析模型 {model} 不一致"
            ));
        }
    }
    ReportModelGate::Ready { model, runner }
}

fn tasks_updated_between(tree: &TimelineTree, start_ms: i64, end_ms: i64) -> bool {
    tree.tasks.iter().filter(|task| task.status != TaskTimelineStatus::Retired).any(|task| {
        (task.updated_at > start_ms && task.updated_at <= end_ms)
            || task.history.iter().any(|revision| revision.at > start_ms && revision.at <= end_ms)
    })
}

/// 解析摘要 JSON：progress 1–4 条、uncertainties ≤2、userActions ≤2，每条非空 ≤600 字；拒绝多余字段。
pub fn parse_report_summary(text: &str) -> Result<ReportSummary, String> {
    let trimmed = text.trim();
    let trimmed = trimmed
        .strip_prefix("\u{0060}\u{0060}\u{0060}json")
        .or_else(|| trimmed.strip_prefix("\u{0060}\u{0060}\u{0060}"))
        .and_then(|inner| inner.strip_suffix("\u{0060}\u{0060}\u{0060}"))
        .unwrap_or(trimmed)
        .trim();
    let value: Value = serde_json::from_str(trimmed).map_err(|err| format!("不是合法 JSON：{err}"))?;
    let object = value.as_object().ok_or_else(|| "摘要必须是 JSON 对象".to_owned())?;
    for key in object.keys() {
        if !matches!(key.as_str(), "progress" | "uncertainties" | "userActions") {
            return Err(format!("包含不允许的字段：{key}"));
        }
    }
    let read_list = |key: &str, min: usize, max: usize| -> Result<Vec<String>, String> {
        let raw = object.get(key).ok_or_else(|| format!("缺少字段 {key}"))?;
        let array = raw.as_array().ok_or_else(|| format!("{key} 必须是字符串数组"))?;
        if array.len() < min || array.len() > max {
            return Err(format!("{key} 数量必须在 {min}–{max} 条之间"));
        }
        let mut out = Vec::with_capacity(array.len());
        for item in array {
            let text = item.as_str().ok_or_else(|| format!("{key} 的条目必须是字符串"))?.trim();
            if text.is_empty() {
                return Err(format!("{key} 的条目不能为空"));
            }
            if text.chars().count() > 600 {
                return Err(format!("{key} 的条目不能超过 600 个字符"));
            }
            out.push(text.to_owned());
        }
        Ok(out)
    };
    let progress = read_list("progress", 1, 4)?;
    let uncertainties = object
        .get("uncertainties")
        .map(|_| read_list("uncertainties", 0, 2))
        .transpose()?
        .unwrap_or_default();
    let user_actions =
        object.get("userActions").map(|_| read_list("userActions", 0, 2)).transpose()?.unwrap_or_default();
    Ok(ReportSummary { progress, uncertainties, user_actions })
}

/// 待操作文本：最新非 no-activity 报告的 summary.userActions[0]。
pub fn pending_action(reports: &[TimelineReport]) -> Option<(String, String)> {
    let mut latest: Option<&TimelineReport> = None;
    for report in reports.iter().filter(|report| report.source != ReportSource::NoActivity) {
        if latest
            .is_none_or(|current| (report.end_ms, report.created_at) >= (current.end_ms, current.created_at))
        {
            latest = Some(report);
        }
    }
    let report = latest?;
    report.summary.user_actions.first().cloned().map(|text| (report.id.clone(), text))
}

/// 持久化的默认时钟。
struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> Timestamp {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

type SessionLock = Arc<Mutex<()>>;

/// 任务时间线服务。
pub struct TaskTimelineService {
    store: SqliteStore,
    settings: Arc<SettingsService>,
    clock: Arc<dyn Clock>,
    locks: Mutex<HashMap<String, SessionLock>>,
    sink: Arc<dyn TimelineEventSink>,
    subscribers: Arc<Mutex<Vec<std::sync::mpsc::Sender<TimelineChanged>>>>,
    reports: Mutex<Vec<(String, ReportGenerationOutcome)>>,
    running_provider: Mutex<HashMap<String, ActivityInput>>,
    running_conversations: Mutex<HashSet<String>>,
    scheduler: ReportScheduler,
    next_id: AtomicU64,
}

impl std::fmt::Debug for TaskTimelineService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskTimelineService").field("store", &self.store).finish()
    }
}

impl TaskTimelineService {
    /// 基于 store 创建设置与任务时间线服务（默认 mpsc 事件总线，可用 subscribe 订阅）。
    pub fn new(store: SqliteStore) -> Self {
        let settings = Arc::new(SettingsService::new(store.clone()));
        Self::with_parts(store, settings, Arc::new(SystemClock), Arc::new(NoopTimelineEventSink))
    }

    /// 注入时钟、设置服务与事件 sink（测试可用 Fake sink / 固定时钟）。
    pub fn with_parts(
        store: SqliteStore,
        settings: Arc<SettingsService>,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn TimelineEventSink>,
    ) -> Self {
        Self {
            store,
            settings,
            clock,
            locks: Mutex::new(HashMap::new()),
            sink,
            subscribers: Arc::new(Mutex::new(Vec::new())),
            reports: Mutex::new(Vec::new()),
            running_provider: Mutex::new(HashMap::new()),
            running_conversations: Mutex::new(HashSet::new()),
            scheduler: ReportScheduler::default(),
            next_id: AtomicU64::new(1),
        }
    }

    /// 订阅 TimelineChanged（mpsc 总线；接收端断开后自动清理）。
    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<TimelineChanged> {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.subscribers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(sender);
        receiver
    }

    /// 使用自定义 sink 替换默认事件总线（链式构造）。
    pub fn with_sink(self, sink: Arc<dyn TimelineEventSink>) -> Self {
        Self { sink, ..self }
    }

    /// 设置覆盖（默认 ReportScheduler::default()）。
    pub fn with_scheduler(mut self, scheduler: ReportScheduler) -> Self {
        self.scheduler = scheduler;
        self
    }

    /// 当前调度配置。
    pub fn scheduler(&self) -> &ReportScheduler {
        &self.scheduler
    }

    /// 事件 sink。
    pub fn sink(&self) -> &Arc<dyn TimelineEventSink> {
        &self.sink
    }

    /// 当前时钟毫秒。
    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// 宿主同步某会话是否正在运行；运行中禁止导入/删除任务计划（app 在状态变化时调用）。
    pub fn set_running(&self, conversation_id: &str, running: bool) {
        let mut running_set =
            self.running_conversations.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if running {
            running_set.insert(conversation_id.to_owned());
        } else {
            running_set.remove(conversation_id);
        }
    }

    /// 某会话当前是否被宿主标记为运行中。
    pub fn is_running(&self, conversation_id: &str) -> bool {
        self.running_conversations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(conversation_id)
    }

    fn lock_session(&self, conversation_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(locks.entry(conversation_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    fn publish(&self, conversation_id: &str, tree_id: Option<String>) {
        let event = TimelineChanged { conversation_id: conversation_id.to_owned(), tree_id };
        if let Ok(mut senders) = self.subscribers.lock() {
            senders.retain(|sender| sender.send(event.clone()).is_ok());
        }
        self.sink.publish(event);
    }

    fn new_tree_id(&self, prefix: &str) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let now = self.clock.now_ms();
        let slug: String = prefix.chars().filter(|ch| ch.is_ascii_hexdigit()).take(4).collect();
        let slug = if slug.is_empty() { "0000".to_owned() } else { slug };
        format!("tree-{slug}{seq:02x}{:x}", now & 0xffff)
    }

    fn new_report_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("report-{:x}-{seq:04x}", self.clock.now_ms() & 0xffff_ffff)
    }

    fn new_annotation_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("note-{:016x}", ((self.clock.now_ms() as u64) << 16) ^ seq)
    }

    /// 启动一棵新树并设为 active；返回 (树 id, 标题) 列表快照。
    pub fn start_tree(
        &self,
        conversation_id: &str,
        title: &str,
        description: Option<&str>,
    ) -> ServiceResult<TimelineView> {
        validate_title(title)?;
        if let Some(description) = description {
            validate_description(description)?;
        }
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = self.store.get_conversation(conversation_id)?;
        let existing = self.store.list_timeline_trees(conversation_id)?;
        if existing.len() >= MAX_TREES {
            return Err(ServiceError::conflict(format!(
                "每个会话最多 {MAX_TREES} 个任务计划；请先删除不用的计划"
            )));
        }
        let now = self.clock.now_ms();
        let id = self.new_tree_id(conversation_id);
        let tree = TimelineTreeRecord {
            id: id.clone(),
            conversation_id: conversation_id.to_owned(),
            title: title.trim().to_owned(),
            description: description.unwrap_or("").trim().to_owned(),
            created_at: now,
            updated_at: now,
            tasks: Vec::new(),
        };
        self.store.save_timeline_tree(&tree)?;
        self.store.set_active_timeline_tree(conversation_id, Some(&id))?;
        self.publish(conversation_id, Some(id));
        self.view(conversation_id)
    }

    /// 选择一棵已存在的树作为当前计划。
    pub fn select_tree(&self, conversation_id: &str, tree_id: &str) -> ServiceResult<TimelineView> {
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let trees = self.store.list_timeline_trees(conversation_id)?;
        if !trees.iter().any(|tree| tree.id == tree_id) {
            return Err(ServiceError::not_found(format!("找不到任务计划 {tree_id}")));
        }
        self.store.set_active_timeline_tree(conversation_id, Some(tree_id))?;
        self.publish(conversation_id, Some(tree_id.to_owned()));
        self.view(conversation_id)
    }

    /// 当前选中的树（无则 None）。
    pub fn active_tree(&self, conversation_id: &str) -> ServiceResult<Option<TimelineTree>> {
        let Some(id) = self.store.active_timeline_tree_id(conversation_id)? else {
            return Ok(None);
        };
        Ok(self
            .store
            .list_timeline_trees(conversation_id)?
            .into_iter()
            .find(|tree| tree.id == id)
            .map(record_to_tree))
    }

    /// 列出某对话的全部树。
    pub fn list_trees(&self, conversation_id: &str) -> ServiceResult<Vec<TimelineTree>> {
        Ok(self.store.list_timeline_trees(conversation_id)?.into_iter().map(record_to_tree).collect())
    }

    /// 读取完整视图（树、讨论、报告、当前 active 与最近错误）。
    pub fn view(&self, conversation_id: &str) -> ServiceResult<TimelineView> {
        let _ = self.store.get_conversation(conversation_id)?;
        let trees = self.list_trees(conversation_id)?;
        let active_tree_id = self.store.active_timeline_tree_id(conversation_id)?;
        let annotations = self
            .store
            .list_timeline_annotations(conversation_id)?
            .into_iter()
            .map(record_to_annotation)
            .collect::<ServiceResult<Vec<_>>>()?;
        let reports = self
            .store
            .list_timeline_reports(conversation_id)?
            .into_iter()
            .map(record_to_report)
            .collect::<ServiceResult<Vec<_>>>()?;
        let error = match self.store.timeline_report_failure(conversation_id)? {
            Some(message) => Some(format!("最近一次报告生成失败：{message}")),
            None => self.store.timeline_report_notice(conversation_id)?,
        };
        Ok(TimelineView { active_tree_id, trees, annotations, reports, error })
    }

    /// 最近一次报告失败消息（供 UI Notice）。
    pub fn last_report_failure(&self, conversation_id: &str) -> ServiceResult<Option<String>> {
        Ok(self
            .store
            .timeline_report_failure(conversation_id)?
            .map(|message| format!("最近一次报告生成失败：{message}")))
    }

    /// 删除一棵树；运行中或归属不符时拒绝（归属校验在 store 删除事务内完成）。
    pub fn delete_tree(&self, conversation_id: &str, tree_id: &str) -> ServiceResult<TimelineView> {
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_running(conversation_id) {
            return Err(ServiceError::conflict("会话运行中，不能删除任务计划"));
        }
        self.store.delete_timeline_tree(conversation_id, tree_id)?;
        self.publish(conversation_id, Some(tree_id.to_owned()));
        self.view(conversation_id)
    }

    /// 事务化原子批量 patch/新增任务；校验失败整体回滚且不改数据。
    pub fn patch_tasks(
        &self,
        conversation_id: &str,
        input: TimelinePatchInput,
    ) -> ServiceResult<TimelinePatchOutcome> {
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if input.create.is_empty() && input.patches.is_empty() {
            return Err(ServiceError::invalid_input("tasks 不能为空"));
        }
        let trees = self.store.list_timeline_trees(conversation_id)?;
        let tree_id = match &input.tree {
            Some(tree) => {
                if !trees.iter().any(|item| &item.id == tree) {
                    return Err(ServiceError::not_found(format!("找不到任务计划 {tree}")));
                }
                tree.clone()
            }
            None => self
                .store
                .active_timeline_tree_id(conversation_id)?
                .ok_or_else(|| ServiceError::invalid_input("请先用 timeline_tree 创建任务计划"))?,
        };
        let record = trees.into_iter().find(|tree| tree.id == tree_id).unwrap();
        let mut tree = record_to_tree(record.clone());
        let now = self.clock.now_ms();
        let previous = tree.clone();
        let mut tasks = record.tasks_into_none();
        apply_patch_batch(&mut tree, &mut tasks, &input, now)?;
        let measures = measure_tasks(&tasks);
        let root = measures.get(&None).cloned().unwrap_or(Measure {
            progress: 0.0,
            remaining_ms: None,
            status: TaskTimelineStatus::Pending,
            parts: ProgressParts::default(),
        });
        let old_measures = measure_tasks(&previous.tasks);
        let old_root = old_measures.get(&None).map(|m| m.progress).unwrap_or(0.0);
        record_task_history(&previous.tasks, &mut tasks, &old_measures, &measures, now);
        let receipt =
            build_receipt(&previous, &tree, &tasks, &old_measures, &measures, &input, &root, old_root, now);
        tree.tasks = tasks.clone();
        tree.updated_at = now;
        let new_record = tree_to_record(&tree);
        if tree.id != previous.id {
            return Err(ServiceError::internal("任务计划 id 不应改变"));
        }
        self.store.save_timeline_tree(&new_record)?;
        if input.tree.is_some() {
            self.store.set_active_timeline_tree(conversation_id, Some(&tree.id))?;
        }
        self.publish(conversation_id, Some(tree.id.clone()));
        Ok(TimelinePatchOutcome { tree: tree.id, progress: root, receipt })
    }

    /// 模型工具 timeline_pull：优先级排序的候选叶子。
    pub fn pull(
        &self,
        conversation_id: &str,
        tree: Option<&str>,
        limit: Option<usize>,
    ) -> ServiceResult<TimelinePullResult> {
        let view = self.view(conversation_id)?;
        let tree = match tree {
            Some(id) => Some(
                view.trees
                    .iter()
                    .find(|tree| tree.id == id)
                    .ok_or_else(|| ServiceError::not_found(format!("找不到任务计划 {id}")))?,
            ),
            None => view.active_tree(),
        };
        let limit = limit.unwrap_or(12).clamp(1, MAX_TASKS);
        let Some(tree) = tree else {
            return Ok(TimelinePullResult {
                tree: None,
                next: "plan".to_owned(),
                counts: PullCounts::default(),
                tasks: Vec::new(),
                total: 0,
                has_more: false,
                error: view.error,
            });
        };
        let readable = readable_tree(tree);
        let measures = measure_tasks(&tree.tasks);
        let leaf_ids: HashSet<&str> = leaves(&tree.tasks).iter().map(|task| task.id.as_str()).collect();
        let mut counts = PullCounts::default();
        for task in &tree.tasks {
            if !leaf_ids.contains(task.id.as_str()) {
                continue;
            }
            match task.status {
                TaskTimelineStatus::Active => counts.active += 1,
                TaskTimelineStatus::Pending => counts.pending += 1,
                TaskTimelineStatus::Blocked => counts.blocked += 1,
                TaskTimelineStatus::Paused => counts.paused += 1,
                TaskTimelineStatus::Done => counts.done += 1,
                TaskTimelineStatus::Retired => {}
            }
        }
        let work: Vec<&ReadableTask> = readable
            .tasks
            .iter()
            .filter(|task| {
                task.kind == "leaf"
                    && matches!(task.status, TaskTimelineStatus::Active | TaskTimelineStatus::Pending)
            })
            .collect();
        let blocked: Vec<&ReadableTask> = readable
            .tasks
            .iter()
            .filter(|task| task.kind == "leaf" && task.status == TaskTimelineStatus::Blocked)
            .collect();
        let mut candidates: Vec<&ReadableTask> = if work.is_empty() { blocked.clone() } else { work.clone() };
        candidates.sort_by(|a, b| {
            (a.effective_priority.unwrap_or(TaskPriority::P3) == TaskPriority::P3
                && a.effective_priority.is_none())
            .cmp(
                &(b.effective_priority.unwrap_or(TaskPriority::P3) == TaskPriority::P3
                    && b.effective_priority.is_none()),
            )
            .then_with(|| priority_rank(a.effective_priority).cmp(&priority_rank(b.effective_priority)))
            .then_with(|| {
                (b.status == TaskTimelineStatus::Active).cmp(&(a.status == TaskTimelineStatus::Active))
            })
        });
        let total = candidates.len();
        let tasks = candidates
            .iter()
            .take(limit)
            .map(|task| {
                let source = tree.tasks.iter().find(|item| item.id == task.id).unwrap();
                PullTask {
                    id: task.id.clone(),
                    parent: task.parent.clone(),
                    title: task.title.clone(),
                    status: task.status,
                    done: source.done_units(),
                    note: task.note.clone(),
                    priority: task.effective_priority,
                }
            })
            .collect();
        let next = if !work.is_empty() {
            "work"
        } else if !blocked.is_empty() {
            "recheck-blocked"
        } else if counts.paused > 0 {
            "paused"
        } else if counts.active + counts.pending + counts.blocked + counts.paused + counts.done > 0 {
            "done"
        } else {
            "plan"
        };
        Ok(TimelinePullResult {
            tree: Some(TreeSummary {
                id: tree.id.clone(),
                title: tree.title.clone(),
                progress: measures
                    .get(&None)
                    .map(MeasureSummary::from)
                    .unwrap_or(MeasureSummary { progress: 0.0, status: TaskTimelineStatus::Pending }),
            }),
            next: next.to_owned(),
            counts,
            tasks,
            total,
            has_more: total > limit,
            error: view.error,
        })
    }

    /// 模型工具 timeline_read。
    pub fn read(
        &self,
        conversation_id: &str,
        request: &TimelineReadRequest,
    ) -> ServiceResult<TimelineReadOutcome> {
        let view = self.view(conversation_id)?;
        if request.annotation.is_some() || request.report.is_some() {
            if request.tree.is_some()
                || request.task.is_some()
                || request.status.is_some()
                || request.limit.is_some()
                || (request.annotation.is_some() && request.report.is_some())
            {
                return Err(ServiceError::invalid_input("读取单份报告或讨论时不能带其他过滤条件"));
            }
            if let Some(id) = &request.annotation {
                let annotation = view
                    .annotations
                    .iter()
                    .find(|item| &item.id == id)
                    .ok_or_else(|| ServiceError::not_found(format!("找不到讨论 {id}")))?;
                let context = match &annotation.target {
                    AnnotationTarget::Report { report } => {
                        view.reports.iter().find(|item| &item.id == report).map(report_to_json)
                    }
                    AnnotationTarget::Tree { tree } => {
                        view.trees.iter().find(|item| &item.id == tree).map(|tree| json!(readable_tree(tree)))
                    }
                    AnnotationTarget::Task { tree, task } => view
                        .trees
                        .iter()
                        .find(|item| &item.id == tree)
                        .and_then(|tree| readable_tree(tree).tasks.into_iter().find(|item| &item.id == task))
                        .map(|task| serde_json::to_value(task).unwrap_or(Value::Null)),
                };
                return Ok(TimelineReadOutcome {
                    annotation: Some(annotation_to_json(annotation)),
                    context,
                    ..Default::default()
                });
            }
            let id = request.report.as_ref().unwrap();
            let report = view
                .reports
                .iter()
                .find(|item| &item.id == id)
                .ok_or_else(|| ServiceError::not_found(format!("找不到时间线报告 {id}")))?;
            let annotations = view
                .annotations
                .iter()
                .filter(|annotation| matches!(&annotation.target, AnnotationTarget::Report { report } if report == id))
                .map(annotation_to_json)
                .collect();
            return Ok(TimelineReadOutcome {
                report: Some(report.clone()),
                annotations: Some(annotations),
                ..Default::default()
            });
        }
        let tree = match &request.tree {
            Some(id) => Some(
                view.trees
                    .iter()
                    .find(|tree| &tree.id == id)
                    .ok_or_else(|| ServiceError::not_found(format!("找不到任务计划 {id}")))?,
            ),
            None => view.active_tree(),
        };
        let readable = tree.map(readable_tree);
        if request.status.is_some() || request.limit.is_some() {
            if request.task.is_some() {
                return Err(ServiceError::invalid_input("task 与 status 查询不能同时使用"));
            }
            let status = request.status.clone().unwrap_or_else(|| "unfinished".to_owned());
            let status_filter: Option<Option<TaskTimelineStatus>> =
                if status == "unfinished" { None } else { Some(Some(TaskTimelineStatus::parse(&status)?)) };
            let limit = request.limit.unwrap_or(12).clamp(1, 50);
            let mut tasks: Vec<ReadableTask> = readable
                .as_ref()
                .map(|tree| {
                    tree.tasks
                        .iter()
                        .filter(|task| task.kind == "leaf")
                        .filter(|task| match status_filter {
                            None | Some(None) => task.status.is_unfinished(),
                            Some(Some(status)) => task.status == status,
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            tasks.sort_by(|a, b| {
                priority_rank(a.effective_priority)
                    .cmp(&priority_rank(b.effective_priority))
                    .then_with(|| a.id.cmp(&b.id))
            });
            let total = tasks.len();
            let tree_id = tree.map(|tree| tree.id.clone());
            let list: Vec<Value> = tasks
                .into_iter()
                .take(limit)
                .map(|task| {
                    let open_annotations = view
                        .annotations
                        .iter()
                        .filter(|annotation| {
                            annotation.reply.is_none()
                                && matches!(&annotation.target, AnnotationTarget::Task { tree, task: task_id }
                                    if Some(tree.as_str()) == tree_id.as_deref() && task_id == &task.id)
                        })
                        .count();
                    json!({
                        "id": task.id,
                        "parent": task.parent,
                        "title": task.title,
                        "status": task.status,
                        "done": task.done.unwrap_or([0, 1]),
                        "note": task.note,
                        "priority": task.priority,
                        "effectivePriority": task.effective_priority,
                        "openAnnotations": open_annotations,
                    })
                })
                .collect();
            return Ok(TimelineReadOutcome {
                tree: Some(tree_summary_json(tree, readable.as_ref())),
                tasks: Some(list),
                total: Some(total),
                has_more: Some(total > limit),
                error: view.error.clone(),
                ..Default::default()
            });
        }
        if let Some(task_id) = &request.task {
            let task = readable
                .as_ref()
                .and_then(|tree| tree.tasks.iter().find(|task| &task.id == task_id))
                .ok_or_else(|| ServiceError::not_found(format!("找不到任务 {task_id}")))?;
            let tree_id = tree.map(|tree| tree.id.clone());
            let annotations = view
                .annotations
                .iter()
                .filter(|annotation| match &annotation.target {
                    AnnotationTarget::Tree { tree } => Some(tree.as_str()) == tree_id.as_deref(),
                    AnnotationTarget::Task { tree, task } => {
                        Some(tree.as_str()) == tree_id.as_deref() && task == task_id
                    }
                    AnnotationTarget::Report { .. } => false,
                })
                .map(annotation_to_json)
                .collect();
            return Ok(TimelineReadOutcome {
                tree: Some(tree_summary_json(tree, readable.as_ref())),
                task: Some(task.clone()),
                trees: Some(tree_list(&view)),
                reports: Some(reports_summary(&view.reports)),
                annotations: Some(annotations),
                error: view.error.clone(),
                ..Default::default()
            });
        }
        let tree_id = tree.map(|tree| tree.id.clone());
        let annotations = view
            .annotations
            .iter()
            .filter(|annotation| match &annotation.target {
                AnnotationTarget::Report { .. } => false,
                AnnotationTarget::Tree { tree } | AnnotationTarget::Task { tree, .. } => {
                    Some(tree.as_str()) == tree_id.as_deref()
                }
            })
            .map(annotation_to_json)
            .collect();
        Ok(TimelineReadOutcome {
            tree: readable.as_ref().map(|tree| json!(tree)),
            trees: Some(tree_list(&view)),
            reports: Some(reports_summary(&view.reports)),
            annotations: Some(annotations),
            error: view.error,
            ..Default::default()
        })
    }

    /// 普通讨论卡片：添加用户讨论（不附带控制）。
    pub fn add_annotation(
        &self,
        conversation_id: &str,
        target: AnnotationTarget,
        text: &str,
    ) -> ServiceResult<Annotation> {
        let text = validate_annotation_text(text)?;
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let view = self.view(conversation_id)?;
        if view.annotations.len() >= MAX_ANNOTATIONS {
            return Err(ServiceError::conflict(format!("每个会话最多 {MAX_ANNOTATIONS} 条讨论")));
        }
        validate_annotation_target(&view, &target)?;
        let now = self.clock.now_ms();
        let annotation = Annotation {
            id: self.new_annotation_id(),
            conversation_id: conversation_id.to_owned(),
            target: target.clone(),
            text,
            created_at: now,
            reply: None,
            control: None,
        };
        self.store.save_timeline_annotation(&annotation_to_record(&annotation)?)?;
        self.publish(conversation_id, target.tree_id().map(str::to_owned));
        Ok(annotation)
    }

    /// 仅 UI 用户可调用的优先级设置（P0–P3 或 None）；不追加历史修订。
    pub fn set_priority(
        &self,
        conversation_id: &str,
        tree_id: &str,
        task_id: &str,
        priority: Option<TaskPriority>,
    ) -> ServiceResult<TimelineTask> {
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let view = self.view(conversation_id)?;
        let tree = view
            .trees
            .iter()
            .find(|tree| tree.id == tree_id)
            .ok_or_else(|| ServiceError::not_found(format!("找不到任务计划 {tree_id}")))?;
        let mut tasks = tree.tasks.clone();
        let index = tasks
            .iter()
            .position(|task| task.id == task_id && task.status != TaskTimelineStatus::Retired)
            .ok_or_else(|| ServiceError::not_found("找不到可设置优先级的任务"))?;
        if tasks[index].priority == priority {
            return Ok(tasks[index].clone());
        }
        tasks[index].priority = priority;
        let updated = tasks[index].clone();
        let now = self.clock.now_ms();
        let mut record = tree_to_record(tree);
        record.tasks = tasks.iter().map(task_to_record).collect();
        record.updated_at = record.updated_at.max(now);
        self.store.save_timeline_tree(&record)?;
        self.publish(conversation_id, Some(tree_id.to_owned()));
        Ok(updated)
    }

    /// UI 暂停/继续请求：写入带 control 的 annotation，并推导立即结果（answered）。
    pub fn request_control(
        &self,
        conversation_id: &str,
        target: AnnotationTarget,
        action: ControlAction,
        text: &str,
    ) -> ServiceResult<Annotation> {
        let text = validate_annotation_text(text)?;
        if matches!(target, AnnotationTarget::Report { .. }) {
            return Err(ServiceError::invalid_input("暂停/继续请求只能指向任务或任务计划"));
        }
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let view = self.view(conversation_id)?;
        if view.annotations.len() >= MAX_ANNOTATIONS {
            return Err(ServiceError::conflict(format!("每个会话最多 {MAX_ANNOTATIONS} 条讨论")));
        }
        validate_annotation_target(&view, &target)?;
        let now = self.clock.now_ms();
        let mut annotation = Annotation {
            id: self.new_annotation_id(),
            conversation_id: conversation_id.to_owned(),
            target: target.clone(),
            text,
            created_at: now,
            reply: None,
            control: Some(AnnotationControl { action, delivery: ControlDelivery::Sending, outcome: None }),
        };
        let reconciled = reconcile_annotation(&annotation, &view.trees, now);
        let mut superseded: Vec<Annotation> = Vec::new();
        for item in &view.annotations {
            if let Some(control) = &item.control {
                if control
                    .outcome
                    .as_ref()
                    .is_some_and(|outcome| outcome.status != ControlOutcomeStatus::Answered)
                {
                    continue;
                }
                if control_targets_overlap(&item.target, &target, &view.trees) {
                    let mut updated = item.clone();
                    if let Some(control) = &mut updated.control {
                        control.outcome =
                            Some(ControlOutcome { status: ControlOutcomeStatus::Superseded, at: now });
                    }
                    superseded.push(updated);
                }
            }
        }
        annotation = reconciled;
        for updated in superseded {
            self.store.save_timeline_annotation(&annotation_to_record(&updated)?)?;
        }
        self.store.save_timeline_annotation(&annotation_to_record(&annotation)?)?;
        self.publish(conversation_id, target.tree_id().map(str::to_owned));
        Ok(annotation)
    }

    /// 重新根据当前计划推导控制结果（applied/completed/unavailable/answered 不覆盖）。
    pub fn reconcile_control(&self, conversation_id: &str, annotation_id: &str) -> ServiceResult<Annotation> {
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let view = self.view(conversation_id)?;
        let annotation = view
            .annotations
            .iter()
            .find(|item| item.id == annotation_id)
            .cloned()
            .ok_or_else(|| ServiceError::not_found(format!("找不到讨论 {annotation_id}")))?;
        let now = self.clock.now_ms();
        let updated = reconcile_annotation_with_status(&annotation, &view.trees, now, false);
        if updated != annotation {
            self.store.save_timeline_annotation(&annotation_to_record(&updated)?)?;
            self.publish(conversation_id, annotation.target.tree_id().map(str::to_owned));
        }
        Ok(updated)
    }

    /// 模型回复（或 UI 回复）：保存不可覆盖不同文本的回复；带 control 时返回 interacted 结果。
    pub fn reply(
        &self,
        conversation_id: &str,
        id: &str,
        text: &str,
    ) -> ServiceResult<(Annotation, TimelineReplyOutcome)> {
        let text = validate_annotation_text(text)?;
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let view = self.view(conversation_id)?;
        let mut annotation = view
            .annotations
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .ok_or_else(|| ServiceError::not_found(format!("找不到讨论 {id}")))?;
        let now = self.clock.now_ms();
        let outcome = if let Some(reply) = &annotation.reply {
            if reply.text != text {
                return Err(ServiceError::conflict("讨论回复已保存，不能用不同文本覆盖"));
            }
            reply_outcome(&annotation)
        } else {
            annotation.reply = Some(AnnotationReply { text, created_at: now });
            if let Some(control) = &mut annotation.control {
                if control.outcome.is_none() {
                    control.outcome =
                        Some(ControlOutcome { status: ControlOutcomeStatus::Answered, at: now });
                }
            }
            let updated = reconcile_annotation_with_status(&annotation, &view.trees, now, true);
            let changed = updated != annotation;
            annotation = updated;
            self.store.save_timeline_annotation(&annotation_to_record(&annotation)?)?;
            if changed {
                // 重新读取一次，保证返回带最新 outcome。
                let refreshed = self.view(conversation_id)?;
                if let Some(item) = refreshed.annotations.iter().find(|item| item.id == id) {
                    annotation = item.clone();
                }
            }
            self.publish(conversation_id, annotation.target.tree_id().map(str::to_owned));
            reply_outcome(&annotation)
        };
        Ok((annotation, outcome))
    }

    /// 写入一份报告（成功）并清理 failure notice。
    pub fn add_report(&self, report: TimelineReport) -> ServiceResult<TimelineReport> {
        let conversation_id = report.conversation_id.clone();
        let lock = self.lock_session(&conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = self.clock.now_ms();
        let mut normalized = report;
        if normalized.created_at <= 0 {
            normalized.created_at = now;
        }
        if normalized.id.is_empty() {
            normalized.id = self.new_report_id();
        }
        if normalized.policy.is_empty() {
            normalized.policy = self.scheduler.policy();
        }
        self.store.insert_timeline_report(&report_to_record(&normalized)?)?;
        if let Err(error) = self.store.prune_timeline_reports_with(
            &conversation_id,
            now,
            self.scheduler.retention_ms,
            self.scheduler.max_reports,
        ) {
            // 写入已成功；裁剪失败不回滚报告，但记录到 stderr 便于诊断（下次写入会重试裁剪）。
            eprintln!("[timeline] 裁剪时间线报告失败（{conversation_id}）：{}", error.message());
        }
        if let Err(error) = self.store.clear_timeline_report_failure(&conversation_id) {
            eprintln!("[timeline] 清除报告失败提示失败（{conversation_id}）：{}", error.message());
        }
        if let Err(error) = self.store.clear_timeline_report_notice(&conversation_id) {
            eprintln!("[timeline] 清除报告跳过提示失败（{conversation_id}）：{}", error.message());
        }
        self.publish(&conversation_id, Some(normalized.tree_id.clone()));
        Ok(normalized)
    }

    /// 列出某对话的报告（升序）。
    pub fn list_reports(&self, conversation_id: &str) -> ServiceResult<Vec<TimelineReport>> {
        self.store.list_timeline_reports(conversation_id)?.into_iter().map(record_to_report).collect()
    }

    /// 导出当前树为 DSH 兼容检查点（≤2 MiB）；包含普通讨论（不含报告/控制请求）。
    pub fn export_checkpoint(
        &self,
        conversation_id: &str,
        tree_id: Option<&str>,
    ) -> ServiceResult<CheckpointExport> {
        let view = self.view(conversation_id)?;
        let tree = match tree_id {
            Some(id) => view.trees.iter().find(|tree| tree.id == id),
            None => view.active_tree(),
        }
        .ok_or_else(|| ServiceError::not_found("没有可导出的任务计划"))?;
        let now = self.clock.now_ms();
        let checkpoint = build_checkpoint(tree, &view.annotations, now);
        let mut text = serde_json::to_string_pretty(&checkpoint)
            .map_err(|err| ServiceError::internal(format!("序列化时间线检查点失败：{err}")))?;
        text.push('\n');
        if text.len() > CHECKPOINT_BYTES {
            return Err(ServiceError::invalid_input("时间线检查点超过 2 MiB 上限，无法导出"));
        }
        Ok(CheckpointExport {
            byte_len: text.len(),
            filename: export_filename(&tree.title),
            content: text,
            checkpoint,
        })
    }

    /// 解析检查点文本（≤2 MiB）并返回预览；不写库。
    pub fn preview_import(&self, text: &str) -> ServiceResult<CheckpointPreview> {
        let checkpoint = parse_checkpoint(text)?;
        preview_checkpoint(&checkpoint)
    }

    /// 导入检查点为一棵新的时间线树（或副本）：活动叶子置 paused + note，旧历史保留。
    pub fn import_checkpoint(
        &self,
        conversation_id: &str,
        text: &str,
        options: TimelineImportOptions,
    ) -> ServiceResult<TimelineImportOutcome> {
        let checkpoint = parse_checkpoint(text)?;
        let preview = preview_checkpoint(&checkpoint)?;
        let mut tasks = checkpoint_tasks(&checkpoint)?;
        let lock = self.lock_session(conversation_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_running(conversation_id) {
            return Err(ServiceError::conflict("会话运行中，不能导入任务计划"));
        }
        let trees = self.store.list_timeline_trees(conversation_id)?;
        if trees.len() >= MAX_TREES {
            return Err(ServiceError::conflict(format!(
                "每个会话最多 {MAX_TREES} 个任务计划；请先删除不用的计划"
            )));
        }
        if tasks.len() > MAX_TASKS {
            return Err(ServiceError::invalid_input(format!("单棵任务树最多 {MAX_TASKS} 个任务")));
        }
        let now = self.clock.now_ms();
        let id = self.new_tree_id(conversation_id);
        let active_ids: Vec<String> = leaves(&tasks)
            .into_iter()
            .filter(|task| task.status == TaskTimelineStatus::Active)
            .map(|task| task.id.clone())
            .collect();
        for task in &mut tasks {
            if active_ids.contains(&task.id) {
                task.status = TaskTimelineStatus::Paused;
                if task.note.trim().is_empty() {
                    task.note = "从检查点导入，等待继续执行。".to_owned();
                } else if !task.note.contains("导入") {
                    task.note = format!("{}（从检查点导入，等待继续执行）", task.note.trim());
                }
            }
            task.created_at = now;
            task.updated_at = now;
        }
        let elapsed = checkpoint.elapsed_ms.unwrap_or(0).max(0);
        let tree = TimelineTree {
            id: id.clone(),
            conversation_id: conversation_id.to_owned(),
            title: checkpoint.title.trim().to_owned(),
            description: checkpoint.description.clone().unwrap_or_default(),
            tasks,
            created_at: now.saturating_sub(elapsed),
            updated_at: now,
        };
        let discussions = checkpoint.discussions.clone().unwrap_or_default();
        let mut annotations = Vec::with_capacity(discussions.len());
        let task_ids: HashSet<&str> = tree.tasks.iter().map(|task| task.id.as_str()).collect();
        for discussion in &discussions {
            if let Some(task) = &discussion.task {
                if !task_ids.contains(task.as_str()) {
                    return Err(ServiceError::invalid_input("检查点讨论指向不存在的任务"));
                }
            }
            let text = validate_annotation_text(&discussion.text)?;
            let reply = match &discussion.reply {
                Some(reply) => Some(AnnotationReply {
                    text: validate_annotation_text(&reply.text)?,
                    created_at: reply.created_at.unwrap_or(now),
                }),
                None => None,
            };
            let target = match &discussion.task {
                Some(task) => AnnotationTarget::Task { tree: id.clone(), task: task.clone() },
                None => AnnotationTarget::Tree { tree: id.clone() },
            };
            annotations.push(Annotation {
                id: self.new_annotation_id(),
                conversation_id: conversation_id.to_owned(),
                target,
                text,
                created_at: discussion.created_at.unwrap_or(now),
                reply,
                control: None,
            });
        }
        self.store.save_timeline_tree(&tree_to_record(&tree))?;
        for annotation in &annotations {
            self.store.save_timeline_annotation(&annotation_to_record(annotation)?)?;
        }
        self.store.set_active_timeline_tree(conversation_id, Some(&id))?;
        self.publish(conversation_id, Some(id.clone()));
        let continuation = options.notify_agent.then(|| {
            if active_ids.is_empty() {
                format!(
                    "请继续执行从检查点导入的任务计划「{}」（{}）。导入时没有进行中的叶子任务；请先查看任务计划和讨论，确认下一步。",
                    tree.title, tree.id
                )
            } else {
                format!(
                    "请继续执行从检查点导入的任务计划「{}」（{}）的已保存进度。检查点中处于活动状态的叶子：{}。保留用户主动暂停的任务，并重新核对待处理的阻塞。",
                    tree.title,
                    tree.id,
                    active_ids.join(", ")
                )
            }
        });
        let notified = continuation.is_some();
        Ok(TimelineImportOutcome { tree, preview, resume: active_ids, notified, continuation })
    }

    /// 保存检查点渲染后的内容到给定目录（不覆盖已有文件，自动追加 -1/-2…）。返回最终路径。
    pub fn save_checkpoint_to_dir(
        &self,
        directory: &std::path::Path,
        filename: &str,
        content: &str,
    ) -> ServiceResult<String> {
        use std::io::Write;
        std::fs::create_dir_all(directory).map_err(|err| {
            ServiceError::unavailable(format!("创建下载目录失败（{}）：{err}", directory.display()))
        })?;
        let safe = sanitize_filename(filename);
        let (stem, ext) = match safe.rsplit_once('.') {
            Some((stem, ext)) => (stem.to_owned(), Some(ext.to_owned())),
            None => (safe.clone(), None),
        };
        for attempt in 0..10_000u32 {
            let candidate = if attempt == 0 {
                safe.clone()
            } else {
                match &ext {
                    Some(ext) => format!("{stem}-{attempt}.{ext}"),
                    None => format!("{stem}-{attempt}"),
                }
            };
            let path = directory.join(&candidate);
            if path.exists() {
                continue;
            }
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    if let Err(err) = file.write_all(content.as_bytes()).and_then(|_| file.flush()) {
                        let _ = std::fs::remove_file(&path);
                        return Err(ServiceError::internal(format!("写入时间线检查点失败：{err}")));
                    }
                    return Ok(path.to_string_lossy().into_owned());
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(ServiceError::unavailable(format!(
                        "创建时间线检查点文件失败（{}）：{err}",
                        path.display()
                    )));
                }
            }
        }
        Err(ServiceError::internal("无法生成唯一的时间线检查点文件名"))
    }

    /// 选择报告使用的模型：settings.models.timeline_summary_default → 全局默认；无可用返回 None。
    pub fn resolve_summary_model(&self, workspace_id: Option<&str>) -> Option<String> {
        let settings = &self.settings;
        let preferred = settings.timeline_summary_default_model().ok().flatten();
        if let Some(id) = preferred {
            if let Ok(resolved) = settings.resolve_model(workspace_id, Some(&id)) {
                return Some(resolved.model.id);
            }
        }
        let global = settings.global_default_model().ok().flatten();
        global.and_then(|id| {
            settings.resolve_model(workspace_id, Some(&id)).ok().map(|resolved| resolved.model.id)
        })
    }

    /// 读取上次覆盖水印（工具调用数）与活动输入。
    pub fn note_activity(&self, conversation_id: &str, activity: ActivityInput) {
        self.running_provider
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(conversation_id.to_owned(), activity);
    }

    /// 读取某会话当前观察到的活动。
    pub fn activity(&self, conversation_id: &str) -> ActivityInput {
        self.running_provider
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(conversation_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 读取上次调度结果（per conversation）。
    pub fn last_generation(&self, conversation_id: &str) -> Option<ReportGenerationOutcome> {
        self.reports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .rev()
            .find(|(id, _)| id == conversation_id)
            .map(|(_, outcome)| outcome.clone())
    }

    fn record_failure(&self, conversation_id: &str, now: i64, message: &str) {
        let _ = self.store.set_timeline_report_failure(conversation_id, message, now);
        let _ = self.store.clear_timeline_report_notice(conversation_id);
        self.publish(conversation_id, None);
    }

    fn record_skip_notice(&self, conversation_id: &str, tree_id: Option<&str>, now: i64, message: &str) {
        // 跳过不是失败：只写独立的 report_notice 键，不占用 failure 记录。
        let _ = self.store.clear_timeline_report_failure(conversation_id);
        let _ = self.store.set_timeline_report_notice(conversation_id, message, now);
        self.publish(conversation_id, tree_id.map(str::to_owned));
    }

    /// 生成到期的周期报告（15m/1h/4h 汇总）：活动才调用模型 runner；无活动 no-activity；
    /// 模型解析失败一次重试一次；失败写 failure 记录。返回本次结果（含跳过/失败原因）。
    pub fn generate_due_reports(
        &self,
        conversation_id: &str,
        now: i64,
        runner: Option<&dyn SummaryModelRunner>,
        workspace_id: Option<&str>,
        transcript: Option<&dyn TranscriptProvider>,
    ) -> ReportGenerationOutcome {
        let mut outcome = ReportGenerationOutcome {
            conversation_id: conversation_id.to_owned(),
            reports: Vec::new(),
            skipped: None,
            failure: None,
        };
        if !self.scheduler.enabled {
            outcome.skipped = Some(ReportSkip::Disabled);
            return outcome;
        }
        let view = match self.view(conversation_id) {
            Ok(view) => view,
            Err(error) => {
                outcome.failure = Some(error.message().to_owned());
                return outcome;
            }
        };
        let Some(tree) = view.active_tree().cloned() else {
            outcome.skipped = Some(ReportSkip::NotDue);
            return outcome;
        };
        let activity = self.activity(conversation_id);
        let periods = self.scheduler.periods();
        let policy = self.scheduler.policy();
        let base_period = periods[0];
        // 基础层：上次报告（任意层）结束时间作为起点；从未报告则从活动起点开始。
        let start = view.reports.iter().map(|report| report.end_ms).max().unwrap_or_else(|| {
            activity
                .ranges
                .iter()
                .map(|range| range[0])
                .min()
                .filter(|start| *start > 0 && *start <= now)
                .unwrap_or_else(|| now - base_period)
        });
        let due = now - start >= base_period;
        if !due {
            outcome.skipped = Some(ReportSkip::NotDue);
            return outcome;
        }
        // 活动水位：累计 tool_count 只把超过上次报告 covered 的增量算作新活动；ranges 只取
        // 与 (start, now] 有正交集的部分；本树任务 updated_at/history.at 落在窗口内同样算活动。
        let previous_covered = view.reports.iter().map(|report| report.covered).max().unwrap_or(0);
        let watermark = activity.tool_count.max(previous_covered);
        let tool_delta = activity.tool_count.saturating_sub(previous_covered);
        let tree_json = serde_json::to_string(&tree).unwrap_or_default();
        let ranges: Vec<[i64; 2]> = activity
            .ranges
            .iter()
            .map(|[from, to]| [(*from).max(start), (*to).min(now)])
            .filter(|[from, to]| to > from)
            .collect();
        let work_ms: i64 = ranges.iter().map(|[from, to]| (to - from).max(0)).sum();
        let task_updated = tasks_updated_between(&tree, start, now);
        let has_activity = tool_delta > 0 || activity.open || !ranges.is_empty() || task_updated;
        if !has_activity {
            let report = TimelineReport {
                id: self.new_report_id(),
                conversation_id: conversation_id.to_owned(),
                tree_id: tree.id.clone(),
                level: 0,
                start_ms: start,
                end_ms: now,
                created_at: now,
                policy: policy.clone(),
                children: Vec::new(),
                source: ReportSource::NoActivity,
                tool_count: 0,
                covered: watermark,
                context_seq: 0,
                work_ms: Some(0),
                ranges: Some(Vec::new()),
                summary: ReportSummary {
                    progress: vec!["本周期没有活动。".to_owned()],
                    uncertainties: Vec::new(),
                    user_actions: Vec::new(),
                },
            };
            match self.add_report(report.clone()) {
                Ok(saved) => outcome.reports.push(saved),
                Err(error) => {
                    outcome.failure = Some(error.message().to_owned());
                    self.record_failure(conversation_id, now, error.message());
                }
            }
        } else {
            let gate = gate_report_model(self, workspace_id, runner);
            let (model, runner) = match gate {
                ReportModelGate::Ready { model, runner } => (model, runner),
                ReportModelGate::SkipNoModel(message) => {
                    outcome.skipped = Some(ReportSkip::NoModel);
                    self.record_skip_notice(conversation_id, Some(&tree.id), now, message);
                    return outcome;
                }
                ReportModelGate::Failed(message) => {
                    outcome.failure = Some(message.clone());
                    self.record_failure(conversation_id, now, &message);
                    return outcome;
                }
            };
            let Some(provider) = transcript else {
                let message = "未接入主会话片段提供者，无法生成周期报告";
                outcome.failure = Some(message.to_owned());
                self.record_failure(conversation_id, now, message);
                return outcome;
            };
            let transcript_prefix = match provider.transcript_prefix(conversation_id, start, now) {
                Ok(text) if !text.trim().is_empty() => text,
                Ok(_) => {
                    let message = "主会话片段为空，无法生成周期报告";
                    outcome.failure = Some(message.to_owned());
                    self.record_failure(conversation_id, now, message);
                    return outcome;
                }
                Err(error) => {
                    let message = format!("捕获主会话片段失败：{error}");
                    outcome.failure = Some(message.clone());
                    self.record_failure(conversation_id, now, &message);
                    return outcome;
                }
            };
            let input = SummaryInput {
                conversation_id: conversation_id.to_owned(),
                tree_id: tree.id.clone(),
                model,
                level: 0,
                start_ms: start,
                end_ms: now,
                source: ReportSource::Model,
                transcript_prefix,
                tree_summary: tree_json.clone(),
                child_reports: Vec::new(),
                tool_count: tool_delta,
                ranges: ranges.clone(),
                work_ms: Some(work_ms),
            };
            match run_report_summary(runner, &input) {
                Ok(summary) => {
                    let report = TimelineReport {
                        id: self.new_report_id(),
                        conversation_id: conversation_id.to_owned(),
                        tree_id: tree.id.clone(),
                        level: 0,
                        start_ms: start,
                        end_ms: now,
                        created_at: now,
                        policy: policy.clone(),
                        children: Vec::new(),
                        source: ReportSource::Model,
                        tool_count: tool_delta,
                        covered: watermark,
                        context_seq: 0,
                        work_ms: Some(work_ms),
                        ranges: Some(ranges),
                        summary,
                    };
                    match self.add_report(report.clone()) {
                        Ok(saved) => outcome.reports.push(saved),
                        Err(error) => {
                            outcome.failure = Some(error.message().to_owned());
                            self.record_failure(conversation_id, now, error.message());
                        }
                    }
                }
                Err(message) => {
                    outcome.failure = Some(message.clone());
                    self.record_failure(conversation_id, now, &message);
                }
            }
        }
        // 汇总层：把已达到周期阈值的子报告汇总为更高层报告。
        for level in 1..periods.len() {
            let period = periods[level];
            let child_period = periods[level - 1];
            let reports = match self.list_reports(conversation_id) {
                Ok(reports) => reports,
                Err(error) => {
                    outcome.failure = Some(error.message().to_owned());
                    break;
                }
            };
            let used: HashSet<&str> = reports
                .iter()
                .filter(|report| report.level as usize == level && report.policy == policy)
                .flat_map(|report| report.children.iter().map(String::as_str))
                .collect();
            let parents_exist =
                reports.iter().any(|report| report.level as usize == level && report.policy == policy);
            let batch_start = reports
                .iter()
                .filter(|report| report.level as usize == level - 1 && report.policy == policy)
                .map(|report| report.end_ms.max(report.created_at))
                .max();
            let start_at = if parents_exist {
                reports
                    .iter()
                    .filter(|report| report.level as usize == level && report.policy == policy)
                    .map(|report| report.end_ms.max(report.created_at))
                    .max()
                    .or(batch_start)
                    .unwrap_or(now)
            } else {
                reports
                    .iter()
                    .filter(|report| report.level as usize == level - 1 && report.policy == policy)
                    .min_by_key(|report| report.end_ms)
                    .map(|report| report.start_ms)
                    .unwrap_or(now)
            };
            if now - start_at < period {
                continue;
            }
            let mut children: Vec<TimelineReport> = reports
                .iter()
                .filter(|report| {
                    report.level as usize == level - 1
                        && report.policy == policy
                        && report.end_ms.max(report.created_at) <= now
                        && !used.contains(report.id.as_str())
                })
                .cloned()
                .collect();
            children.sort_by_key(|report| report.end_ms);
            if children.is_empty() {
                continue;
            }
            let any_model = children.iter().any(|child| child.source == ReportSource::Model);
            let (first, last) = (children.first().unwrap(), children.last().unwrap());
            let source = if any_model { ReportSource::Model } else { ReportSource::NoActivity };
            let mut combined_ranges: Vec<[i64; 2]> = children
                .iter()
                .filter_map(|child| child.ranges.clone())
                .flatten()
                .map(|[from, to]| [from.max(first.start_ms), to.min(last.end_ms)])
                .filter(|[from, to]| to > from)
                .collect();
            combined_ranges.sort_by_key(|[from, _]| *from);
            let mut merged: Vec<[i64; 2]> = Vec::new();
            for range in combined_ranges {
                if let Some(prev) = merged.last_mut() {
                    if range[0] <= prev[1] {
                        prev[1] = prev[1].max(range[1]);
                        continue;
                    }
                }
                merged.push(range);
            }
            let work_sum: i64 = children
                .iter()
                .map(|child| child.work_ms.unwrap_or(child_period))
                .fold(0i64, i64::saturating_add);
            let child_reports: Vec<Value> = children
                .iter()
                .map(|child| json!({ "id": child.id, "start": child.start_ms, "end": child.end_ms, "summary": child.summary }))
                .collect();
            let draft = TimelineReport {
                id: self.new_report_id(),
                conversation_id: conversation_id.to_owned(),
                tree_id: last.tree_id.clone(),
                level: level as u32,
                start_ms: first.start_ms,
                end_ms: last.end_ms,
                created_at: now,
                policy: policy.clone(),
                children: children.iter().map(|child| child.id.clone()).collect(),
                source,
                tool_count: children.iter().map(|child| child.tool_count).sum(),
                covered: last.covered,
                context_seq: last.context_seq,
                work_ms: Some(work_sum),
                ranges: Some(merged.clone()),
                summary: ReportSummary::default(),
            };
            if !any_model {
                let mut report = draft;
                let work_min = ((work_sum as f64) / (MINUTE_MS as f64)).round() as i64;
                report.summary = ReportSummary {
                    progress: vec![format!(
                        "汇总了 {} 份周期报告，本周期没有新的活动（有效工作约 {work_min} 分钟）。",
                        children.len()
                    )],
                    uncertainties: Vec::new(),
                    user_actions: Vec::new(),
                };
                match self.add_report(report.clone()) {
                    Ok(saved) => outcome.reports.push(saved),
                    Err(error) => {
                        outcome.failure = Some(error.message().to_owned());
                        self.record_failure(conversation_id, now, error.message());
                    }
                }
                continue;
            }
            let gate = gate_report_model(self, workspace_id, runner);
            let (model, runner) = match gate {
                ReportModelGate::Ready { model, runner } => (model, runner),
                ReportModelGate::SkipNoModel(message) => {
                    outcome.skipped = Some(ReportSkip::NoModel);
                    self.record_skip_notice(conversation_id, Some(&last.tree_id), now, message);
                    break;
                }
                ReportModelGate::Failed(message) => {
                    outcome.failure = Some(message.clone());
                    self.record_failure(conversation_id, now, &message);
                    break;
                }
            };
            let Some(provider) = transcript else {
                let message = "未接入主会话片段提供者，无法生成周期报告";
                outcome.failure = Some(message.to_owned());
                self.record_failure(conversation_id, now, message);
                break;
            };
            let transcript_prefix =
                match provider.transcript_prefix(conversation_id, first.start_ms, last.end_ms) {
                    Ok(text) if !text.trim().is_empty() => text,
                    Ok(_) => {
                        let message = "主会话片段为空，无法生成周期报告";
                        outcome.failure = Some(message.to_owned());
                        self.record_failure(conversation_id, now, message);
                        break;
                    }
                    Err(error) => {
                        let message = format!("捕获主会话片段失败：{error}");
                        outcome.failure = Some(message.clone());
                        self.record_failure(conversation_id, now, &message);
                        break;
                    }
                };
            let input = SummaryInput {
                conversation_id: conversation_id.to_owned(),
                tree_id: last.tree_id.clone(),
                model,
                level: level as u32,
                start_ms: first.start_ms,
                end_ms: last.end_ms,
                source,
                transcript_prefix,
                tree_summary: tree_json.clone(),
                child_reports: child_reports.clone(),
                tool_count: draft.tool_count,
                ranges: merged.clone(),
                work_ms: Some(work_sum),
            };
            match run_report_summary(runner, &input) {
                Ok(summary) => {
                    let mut report = draft;
                    report.summary = summary;
                    match self.add_report(report.clone()) {
                        Ok(saved) => outcome.reports.push(saved),
                        Err(error) => {
                            outcome.failure = Some(error.message().to_owned());
                            self.record_failure(conversation_id, now, error.message());
                        }
                    }
                }
                Err(message) => {
                    outcome.failure = Some(message.clone());
                    self.record_failure(conversation_id, now, &message);
                }
            }
        }
        self.reports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((conversation_id.to_owned(), outcome.clone()));
        outcome
    }
}

/// 调用 runner 解析摘要：JSON 解析/校验失败时重试一次（格式修复），仍失败则返回错误。
pub fn run_report_summary(
    runner: &dyn SummaryModelRunner,
    input: &SummaryInput,
) -> Result<ReportSummary, String> {
    let first = runner.run(input)?;
    match parse_report_summary(&first) {
        Ok(summary) => Ok(summary),
        Err(first_error) => {
            // 重试一次：由 runner 修复格式；输入保持不变，runner 可将上一次错误包含在提示中。
            let retry_input = input.clone();
            let second = runner.run(&retry_input).map_err(|err| format!("重试失败：{err}"))?;
            parse_report_summary(&second)
                .map_err(|err| format!("报告摘要格式无效（首次：{first_error}；重试仍失败：{err}）"))
        }
    }
}

/// 处理 5 个 timeline_* 模型工具（契约 §5.1 签名）。
///
/// 工具名：timeline_tree / timeline_tasks / timeline_pull / timeline_read / timeline_reply。
/// 子代理会话一律拒绝（not_allowed）。返回 JSON 与设计 §8.2 一致。
pub fn handle_timeline_tool(
    service: &TaskTimelineService,
    ctx: &TimelineToolContext,
    name: &str,
    params: &Value,
) -> Result<Value, TimelineToolError> {
    if ctx.is_subagent {
        return Err(TimelineToolError::new(
            "not_allowed",
            "子代理不能使用任务时间线工具；请由父代理维护共享任务树",
        ));
    }
    if !matches!(
        name,
        "timeline_tree" | "timeline_tasks" | "timeline_pull" | "timeline_read" | "timeline_reply"
    ) {
        return Err(TimelineToolError::new("invalid_input", format!("未知的任务时间线工具：{name}")));
    }
    let params =
        params.as_object().ok_or_else(|| TimelineToolError::new("invalid_input", "参数必须是 JSON 对象"))?;
    let conversation_id = ctx.conversation_id.as_str();
    if conversation_id.trim().is_empty() {
        return Err(TimelineToolError::new("invalid_input", "缺少当前会话 id"));
    }
    match name {
        "timeline_tree" => tool_tree(service, conversation_id, params),
        "timeline_tasks" => tool_tasks(service, conversation_id, params),
        "timeline_pull" => tool_pull(service, conversation_id, params),
        "timeline_read" => tool_read(service, conversation_id, params),
        "timeline_reply" => tool_reply(service, conversation_id, params),
        _ => unreachable!(),
    }
}

fn reject_unknown_fields(params: &Map<String, Value>, allowed: &[&str]) -> Result<(), TimelineToolError> {
    for key in params.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(TimelineToolError::new("invalid_input", format!("不支持的参数：{key}")));
        }
    }
    Ok(())
}

fn tool_tree(
    service: &TaskTimelineService,
    conversation_id: &str,
    params: &Map<String, Value>,
) -> Result<Value, TimelineToolError> {
    reject_unknown_fields(params, &["action", "title", "description", "id"])?;
    let action = params
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| TimelineToolError::new("invalid_input", "缺少 action（start 或 select）"))?;
    match action {
        "start" => {
            if params.get("id").and_then(Value::as_str).is_some_and(|id| !id.trim().is_empty()) {
                return Err(TimelineToolError::new(
                    "invalid_input",
                    "新任务计划的 id 由宿主分配，不应传入 id",
                ));
            }
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| TimelineToolError::new("invalid_input", "title 必填（1–120 个字符）"))?;
            let description = params.get("description").and_then(Value::as_str);
            let view = service
                .start_tree(conversation_id, title, description)
                .map_err(TimelineToolError::from_service)?;
            Ok(json!({
                "activeTree": view.active_tree_id,
                "trees": view.trees.iter().map(|tree| json!({ "id": tree.id, "title": tree.title })).collect::<Vec<_>>(),
            }))
        }
        "select" => {
            if params.get("title").is_some() || params.get("description").is_some() {
                return Err(TimelineToolError::new("invalid_input", "select 只接受 id"));
            }
            let id = params
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| TimelineToolError::new("invalid_input", "select 需要 id"))?;
            let view = service.select_tree(conversation_id, id).map_err(TimelineToolError::from_service)?;
            Ok(json!({
                "activeTree": view.active_tree_id,
                "trees": view.trees.iter().map(|tree| json!({ "id": tree.id, "title": tree.title })).collect::<Vec<_>>(),
            }))
        }
        other => Err(TimelineToolError::new(
            "invalid_input",
            format!("action 只能是 start 或 select，实际：{other}"),
        )),
    }
}

fn tool_tasks(
    service: &TaskTimelineService,
    conversation_id: &str,
    params: &Map<String, Value>,
) -> Result<Value, TimelineToolError> {
    reject_unknown_fields(params, &["tree", "tasks"])?;
    let tree = params.get("tree").and_then(Value::as_str).map(str::to_owned);
    let tasks = params
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| TimelineToolError::new("invalid_input", "tasks 必须是非空数组"))?;
    if tasks.is_empty() {
        return Err(TimelineToolError::new("invalid_input", "tasks 不能为空"));
    }
    let mut create = Vec::new();
    let mut patches = Vec::new();
    for item in tasks {
        let object = item
            .as_object()
            .ok_or_else(|| TimelineToolError::new("invalid_input", "tasks 的每一项必须是对象"))?;
        reject_unknown_fields(
            object,
            &[
                "id",
                "parent",
                "title",
                "description",
                "status",
                "done",
                "weight",
                "note",
                "details",
                "subtree",
            ],
        )?;
        if !object.contains_key("id") {
            return Err(TimelineToolError::new("invalid_input", "任务缺少 id"));
        }
        let is_new = {
            let view = service.view(conversation_id).map_err(TimelineToolError::from_service)?;
            let tree_id = tree.clone().or_else(|| view.active_tree_id.clone());
            tree_id.and_then(|id| view.trees.iter().find(|tree| tree.id == id).cloned()).is_some_and(|tree| {
                object
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !tree.tasks.iter().any(|task| task.id == id))
            })
        };
        let parse_status = |value: Option<&Value>| -> Result<Option<TaskTimelineStatus>, TimelineToolError> {
            match value {
                None => Ok(None),
                Some(Value::String(raw)) => TaskTimelineStatus::parse(raw)
                    .map(Some)
                    .map_err(|err| TimelineToolError::new("invalid_input", format!("status 无效：{err}"))),
                Some(_) => Err(TimelineToolError::new("invalid_input", "status 必须是字符串")),
            }
        };
        let parse_done = |value: Option<&Value>| -> Result<Option<[u32; 2]>, TimelineToolError> {
            match value {
                None => Ok(None),
                Some(Value::Array(items)) if items.len() == 2 => {
                    let completed = items[0].as_u64();
                    let total = items[1].as_u64();
                    match (completed, total) {
                        (Some(completed), Some(total)) => Ok(Some([
                            u32::try_from(completed).unwrap_or(u32::MAX),
                            u32::try_from(total).unwrap_or(u32::MAX),
                        ])),
                        _ => Err(TimelineToolError::new(
                            "invalid_input",
                            "done 必须是 [completed,total] 非负整数数组",
                        )),
                    }
                }
                Some(_) => {
                    Err(TimelineToolError::new("invalid_input", "done 必须是 [completed,total] 两个整数"))
                }
            }
        };
        let parse_parent = |value: Option<&Value>| -> Result<Option<Option<String>>, TimelineToolError> {
            match value {
                None => Ok(None),
                Some(Value::Null) => Ok(Some(None)),
                Some(Value::String(parent)) => Ok(Some(Some(parent.clone()))),
                Some(_) => Err(TimelineToolError::new("invalid_input", "parent 必须是字符串或 null")),
            }
        };
        let parse_weight = |value: Option<&Value>| -> Result<Option<f64>, TimelineToolError> {
            match value {
                None => Ok(None),
                Some(Value::Number(number)) => number
                    .as_f64()
                    .filter(|weight| weight.is_finite() && *weight > 0.0)
                    .map(Some)
                    .ok_or_else(|| TimelineToolError::new("invalid_input", "weight 必须是大于 0 的数字")),
                Some(_) => Err(TimelineToolError::new("invalid_input", "weight 必须是数字")),
            }
        };
        let parse_text = |key: &str| -> Result<Option<String>, TimelineToolError> {
            match object.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(_) => Err(TimelineToolError::new("invalid_input", format!("{key} 必须是字符串"))),
            }
        };
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| TimelineToolError::new("invalid_input", "id 必须是字符串"))?
            .to_owned();
        let status = parse_status(object.get("status"))?;
        let done = parse_done(object.get("done"))?;
        let parent = parse_parent(object.get("parent"))?;
        let weight = parse_weight(object.get("weight"))?;
        let title = parse_text("title")?;
        let description = parse_text("description")?;
        let note = parse_text("note")?;
        let details = parse_text("details")?;
        let subtree = match object.get("subtree") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(flag)) => Some(*flag),
            Some(_) => return Err(TimelineToolError::new("invalid_input", "subtree 必须是布尔值")),
        };
        if !is_new {
            patches.push(TimelineTaskPatch {
                id: id.trim().to_owned(),
                parent,
                title,
                description,
                status,
                done,
                weight,
                note,
                details,
                subtree,
            });
        } else {
            if subtree.is_some() {
                return Err(TimelineToolError::new(
                    "invalid_input",
                    format!("新建任务 {id} 不能设置 subtree"),
                ));
            }
            let title = title
                .filter(|title| !title.trim().is_empty())
                .ok_or_else(|| TimelineToolError::new("invalid_input", "新任务需要 title（1–120 个字符）"))?;
            create.push(NewTimelineTask {
                id: id.trim().to_owned(),
                parent: parent.flatten(),
                title,
                description,
                status,
                done,
                weight,
                note: note.unwrap_or_default(),
                details: details.unwrap_or_default(),
                priority: None,
                history: Vec::new(),
            });
        }
    }
    let outcome = service
        .patch_tasks(
            conversation_id,
            TimelinePatchInput { tree, create, patches, source_from_checkpoint: false },
        )
        .map_err(TimelineToolError::from_service)?;
    let view = service.view(conversation_id).map_err(TimelineToolError::from_service)?;
    let priorities = prioritized_work(&view.trees, 12);
    Ok(json!({
        "tree": outcome.tree,
        "progress": { "progress": outcome.progress.progress, "status": outcome.progress.status },
        "priorities": priorities,
        "receipt": outcome.receipt,
    }))
}

fn validate_task_id(field: &str, raw: &str) -> ServiceResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::invalid_input(format!("{field} 不能为空")));
    }
    if trimmed.chars().count() > 80 {
        return Err(ServiceError::invalid_input(format!("{field} 不能超过 80 个字符")));
    }
    Ok(trimmed.to_owned())
}
fn validate_title(title: &str) -> ServiceResult<()> {
    let count = title.trim().chars().count();
    if count == 0 {
        return Err(ServiceError::invalid_input("title 不能为空（1–120 个字符）"));
    }
    if count > 120 {
        return Err(ServiceError::invalid_input("title 不能超过 120 个字符"));
    }
    Ok(())
}

fn validate_description(description: &str) -> ServiceResult<()> {
    if description.chars().count() > 320 {
        return Err(ServiceError::invalid_input("description 不能超过 320 个字符"));
    }
    Ok(())
}

fn validate_annotation_text(text: &str) -> ServiceResult<String> {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count == 0 {
        return Err(ServiceError::invalid_input("讨论正文不能为空"));
    }
    if count > 4000 {
        return Err(ServiceError::invalid_input("讨论正文不能超过 4000 个字符"));
    }
    Ok(trimmed.to_owned())
}

fn validate_annotation_target(view: &TimelineView, target: &AnnotationTarget) -> ServiceResult<()> {
    match target {
        AnnotationTarget::Tree { tree } => {
            if view.trees.iter().any(|item| &item.id == tree) {
                Ok(())
            } else {
                Err(ServiceError::not_found(format!("找不到任务计划 {tree}")))
            }
        }
        AnnotationTarget::Task { tree, task } => {
            let Some(tree) = view.trees.iter().find(|item| &item.id == tree) else {
                return Err(ServiceError::not_found(format!("找不到任务计划 {tree}")));
            };
            if tree.tasks.iter().any(|item| &item.id == task && item.status != TaskTimelineStatus::Retired) {
                Ok(())
            } else {
                Err(ServiceError::not_found(format!("找不到可用任务 {task}")))
            }
        }
        AnnotationTarget::Report { report } => {
            if view.reports.iter().any(|item| &item.id == report) {
                Ok(())
            } else {
                Err(ServiceError::not_found(format!("找不到时间线报告 {report}")))
            }
        }
    }
}

fn priority_rank(priority: Option<TaskPriority>) -> u8 {
    match priority {
        Some(TaskPriority::P0) => 0,
        Some(TaskPriority::P1) => 1,
        Some(TaskPriority::P2) => 2,
        Some(TaskPriority::P3) => 3,
        None => 4,
    }
}

fn prioritized_work(trees: &[TimelineTree], limit: usize) -> Vec<PrioritizedWork> {
    let mut out = Vec::new();
    for tree in trees {
        let priorities = effective_priority(&tree.tasks);
        let leaf_ids: HashSet<&str> = leaves(&tree.tasks).iter().map(|task| task.id.as_str()).collect();
        for task in &tree.tasks {
            if !leaf_ids.contains(task.id.as_str()) {
                continue;
            }
            if !matches!(task.status, TaskTimelineStatus::Active | TaskTimelineStatus::Pending) {
                continue;
            }
            let Some(priority) = priorities.get(&task.id).copied().flatten() else {
                continue;
            };
            out.push(PrioritizedWork {
                tree: tree.id.clone(),
                task: task.id.clone(),
                title: task.title.clone(),
                priority,
                status: task.status,
            });
        }
    }
    out.sort_by(|a, b| {
        priority_rank(Some(a.priority))
            .cmp(&priority_rank(Some(b.priority)))
            .then_with(|| {
                (b.status == TaskTimelineStatus::Active).cmp(&(a.status == TaskTimelineStatus::Active))
            })
            .then_with(|| a.tree.cmp(&b.tree))
            .then_with(|| a.task.cmp(&b.task))
    });
    out.truncate(limit);
    out
}

fn readable_tree(tree: &TimelineTree) -> ReadableTree {
    let measures = measure_tasks(&tree.tasks);
    let priorities = effective_priority(&tree.tasks);
    let leaf_ids: HashSet<&str> = leaves(&tree.tasks).iter().map(|task| task.id.as_str()).collect();
    let tasks = tree
        .tasks
        .iter()
        .map(|task| {
            let group = !leaf_ids.contains(task.id.as_str());
            let measure = measures.get(&Some(task.id.clone()));
            let fallback = if task.status == TaskTimelineStatus::Done {
                1.0
            } else {
                let done = task.done_units();
                (f64::from(done[0]) / f64::from(done[1].max(1))).clamp(0.0, 1.0)
            };
            ReadableTask {
                id: task.id.clone(),
                parent: task.parent.clone(),
                title: task.title.clone(),
                description: task.description.clone(),
                note: task.note.clone(),
                details: task.details.clone(),
                weight: task.weight,
                priority: task.priority,
                effective_priority: priorities.get(&task.id).copied().flatten(),
                kind: if group { "group".to_owned() } else { "leaf".to_owned() },
                status: measure.map(|m| m.status).unwrap_or(task.status),
                progress: measure.map(|m| m.progress).unwrap_or(fallback),
                done: if group { None } else { Some(task.done_units()) },
            }
        })
        .collect();
    ReadableTree {
        id: tree.id.clone(),
        title: tree.title.clone(),
        description: tree.description.clone(),
        progress: measures.get(&None).map(MeasureSummary::from),
        tasks,
    }
}

fn tree_list(view: &TimelineView) -> Vec<TreeListEntry> {
    view.trees.iter().map(|tree| TreeListEntry { id: tree.id.clone(), title: tree.title.clone() }).collect()
}

fn report_to_json(report: &TimelineReport) -> Value {
    let mut value = serde_json::to_value(report).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("conversationId");
    }
    value
}

fn annotation_to_json(annotation: &Annotation) -> Value {
    let mut value = serde_json::to_value(annotation).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("conversationId");
    }
    value
}

fn reports_summary(reports: &[TimelineReport]) -> Value {
    let recent: Vec<Value> =
        reports.iter().rev().take(3).collect::<Vec<_>>().into_iter().rev().map(report_to_json).collect();
    json!({ "total": reports.len(), "recent": recent })
}

fn tree_summary_json(tree: Option<&TimelineTree>, readable: Option<&ReadableTree>) -> Value {
    match (tree, readable) {
        (Some(tree), Some(readable)) => json!({
            "id": tree.id,
            "title": tree.title,
            "progress": readable.progress,
        }),
        _ => Value::Null,
    }
}

fn record_to_tree(record: TimelineTreeRecord) -> TimelineTree {
    let parent_ids: HashSet<String> = record
        .tasks
        .iter()
        .filter(|task| task.status != "retired")
        .filter_map(|task| task.parent_id.clone())
        .collect();
    let tasks = record
        .tasks
        .into_iter()
        .map(|task| {
            let group = parent_ids.contains(&task.id);
            let history: Vec<TaskRevision> = serde_json::from_str(&task.history_json).unwrap_or_default();
            TimelineTask {
                id: task.id,
                parent: task.parent_id,
                title: task.title,
                description: task.description,
                status: TaskTimelineStatus::parse(&task.status).unwrap_or(TaskTimelineStatus::Pending),
                done: if group { None } else { Some([task.done_completed, task.done_total.max(1)]) },
                weight: if task.weight.is_finite() && task.weight > 0.0 { task.weight } else { 1.0 },
                remaining_ms: task.remaining_ms,
                mode: TimelineMode::parse(&task.mode).unwrap_or_default(),
                note: task.note,
                details: task.details,
                priority: task.priority.as_deref().and_then(|raw| TaskPriority::parse(raw).ok()),
                history,
                created_at: task.created_at,
                updated_at: task.updated_at,
            }
        })
        .collect();
    TimelineTree {
        id: record.id,
        conversation_id: record.conversation_id,
        title: record.title,
        description: record.description,
        tasks,
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

trait RecordTreeExt {
    fn tasks_into_none(self) -> Vec<TimelineTask>;
}

impl RecordTreeExt for TimelineTreeRecord {
    fn tasks_into_none(self) -> Vec<TimelineTask> {
        record_to_tree(self).tasks
    }
}

fn task_to_record(task: &TimelineTask) -> TimelineTaskRecord {
    let done = task.done_units();
    TimelineTaskRecord {
        tree_id: String::new(),
        id: task.id.clone(),
        parent_id: task.parent.clone(),
        title: task.title.clone(),
        description: task.description.clone(),
        status: task.status.as_str().to_owned(),
        done_completed: done[0],
        done_total: done[1].max(1),
        weight: task.weight,
        remaining_ms: task.remaining_ms,
        mode: task.mode.as_str().to_owned(),
        note: task.note.clone(),
        details: task.details.clone(),
        priority: task.priority.map(|p| p.as_str().to_owned()),
        history_json: serde_json::to_string(&task.history).unwrap_or_else(|_| "[]".to_owned()),
        created_at: task.created_at,
        updated_at: task.updated_at,
    }
}

fn tree_to_record(tree: &TimelineTree) -> TimelineTreeRecord {
    TimelineTreeRecord {
        id: tree.id.clone(),
        conversation_id: tree.conversation_id.clone(),
        title: tree.title.clone(),
        description: tree.description.clone(),
        created_at: tree.created_at,
        updated_at: tree.updated_at,
        tasks: tree
            .tasks
            .iter()
            .map(|task| {
                let mut record = task_to_record(task);
                record.tree_id = tree.id.clone();
                record
            })
            .collect(),
    }
}

fn record_to_annotation(record: TimelineAnnotationRecord) -> ServiceResult<Annotation> {
    let target = match record.target_kind.as_str() {
        "tree" => AnnotationTarget::Tree { tree: record.target_tree_id.unwrap_or_default() },
        "task" => AnnotationTarget::Task {
            tree: record.target_tree_id.unwrap_or_default(),
            task: record.target_task_id.unwrap_or_default(),
        },
        "report" => AnnotationTarget::Report { report: record.target_report_id.unwrap_or_default() },
        other => return Err(ServiceError::internal(format!("未知时间线讨论目标：{other}"))),
    };
    let control = record
        .control_action
        .as_deref()
        .map(|action| -> ServiceResult<AnnotationControl> {
            let outcome = record
                .control_outcome_json
                .as_deref()
                .map(serde_json::from_str::<ControlOutcome>)
                .transpose()
                .map_err(|err| ServiceError::internal(format!("时间线控制结果记录损坏：{err}")))?;
            Ok(AnnotationControl {
                action: ControlAction::parse(action)?,
                delivery: ControlDelivery::parse(record.control_delivery.as_deref().unwrap_or("unknown"))?,
                outcome,
            })
        })
        .transpose()?;
    Ok(Annotation {
        id: record.id,
        conversation_id: record.conversation_id,
        target,
        text: record.text,
        created_at: record.created_at,
        reply: record.reply_text.map(|text| AnnotationReply {
            text,
            created_at: record.reply_created_at.unwrap_or(record.created_at),
        }),
        control,
    })
}

fn annotation_to_record(annotation: &Annotation) -> ServiceResult<TimelineAnnotationRecord> {
    let (target_kind, target_tree_id, target_task_id, target_report_id) = match &annotation.target {
        AnnotationTarget::Tree { tree } => ("tree", Some(tree.clone()), None, None),
        AnnotationTarget::Task { tree, task } => ("task", Some(tree.clone()), Some(task.clone()), None),
        AnnotationTarget::Report { report } => ("report", None, None, Some(report.clone())),
    };
    Ok(TimelineAnnotationRecord {
        id: annotation.id.clone(),
        conversation_id: annotation.conversation_id.clone(),
        target_kind: target_kind.to_owned(),
        target_tree_id,
        target_task_id,
        target_report_id,
        text: annotation.text.clone(),
        created_at: annotation.created_at,
        reply_text: annotation.reply.as_ref().map(|reply| reply.text.clone()),
        reply_created_at: annotation.reply.as_ref().map(|reply| reply.created_at),
        control_action: annotation.control.as_ref().map(|control| control.action.as_str().to_owned()),
        control_delivery: annotation.control.as_ref().map(|control| control.delivery.as_str().to_owned()),
        control_outcome_json: annotation
            .control
            .as_ref()
            .and_then(|control| control.outcome.as_ref())
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| ServiceError::internal(format!("序列化控制结果失败：{err}")))?,
    })
}

fn record_to_report(record: TimelineReportRecord) -> ServiceResult<TimelineReport> {
    let children: Vec<String> = serde_json::from_str(&record.children_json).unwrap_or_default();
    let ranges: Vec<[i64; 2]> = serde_json::from_str(&record.ranges_json).unwrap_or_default();
    let summary: ReportSummary = serde_json::from_str(&record.summary_json)
        .map_err(|err| ServiceError::internal(format!("时间线报告摘要记录损坏：{err}")))?;
    Ok(TimelineReport {
        id: record.id,
        conversation_id: record.conversation_id,
        tree_id: record.tree_id,
        level: u32::try_from(record.level.max(0)).unwrap_or(0),
        start_ms: record.start_ms,
        end_ms: record.end_ms,
        created_at: record.created_at,
        policy: record.policy,
        children,
        source: ReportSource::parse(&record.source)?,
        tool_count: u64::try_from(record.tool_count.max(0)).unwrap_or(0),
        covered: u64::try_from(record.covered.max(0)).unwrap_or(0),
        context_seq: u64::try_from(record.context_seq.unwrap_or(0).max(0)).unwrap_or(0),
        work_ms: record.work_ms,
        ranges: (!ranges.is_empty()).then_some(ranges),
        summary,
    })
}

fn report_to_record(report: &TimelineReport) -> ServiceResult<TimelineReportRecord> {
    Ok(TimelineReportRecord {
        id: report.id.clone(),
        conversation_id: report.conversation_id.clone(),
        tree_id: report.tree_id.clone(),
        level: i64::from(report.level),
        start_ms: report.start_ms,
        end_ms: report.end_ms,
        created_at: report.created_at,
        policy: report.policy.clone(),
        children_json: serde_json::to_string(&report.children)
            .map_err(|err| ServiceError::internal(format!("序列化报告子项失败：{err}")))?,
        source: report.source.as_str().to_owned(),
        tool_count: i64::try_from(report.tool_count).unwrap_or(i64::MAX),
        covered: i64::try_from(report.covered).unwrap_or(i64::MAX),
        context_seq: Some(i64::try_from(report.context_seq).unwrap_or(i64::MAX)),
        work_ms: report.work_ms,
        ranges_json: serde_json::to_string(&report.ranges.clone().unwrap_or_default())
            .map_err(|err| ServiceError::internal(format!("序列化报告活动区间失败：{err}")))?,
        summary_json: serde_json::to_string(&report.summary)
            .map_err(|err| ServiceError::internal(format!("序列化报告摘要失败：{err}")))?,
    })
}

fn validate_patch_note(note: &Option<String>, required: bool, id: &str) -> ServiceResult<()> {
    let text = note.as_deref().unwrap_or("");
    if required && text.trim().is_empty() {
        return Err(ServiceError::invalid_input(format!(
            "任务 {id} 修改状态/计数/父级/权重需要非空 note 说明变化"
        )));
    }
    if text.chars().count() > 400 {
        return Err(ServiceError::invalid_input(format!("任务 {id} 的 note 不能超过 400 个字符")));
    }
    Ok(())
}

/// 应用一批创建/更新并做 DSH 规则校验；所有改动只发生在内存副本中，失败时调用方不写库。
fn apply_patch_batch(
    _tree: &mut TimelineTree,
    tasks: &mut Vec<TimelineTask>,
    input: &TimelinePatchInput,
    now: i64,
) -> ServiceResult<()> {
    let max_batch = MAX_TASKS;
    if input.create.len() + input.patches.len() > max_batch {
        return Err(ServiceError::invalid_input(format!("单次任务批次数不能超过 {max_batch}")));
    }
    let mut group_field_touched: HashSet<String> = HashSet::new();
    let mut touched: HashSet<String> = HashSet::new();
    // 创建新任务。
    for draft in &input.create {
        let id = validate_task_id("任务 id", &draft.id)?;
        if tasks.iter().any(|task| task.id == id) {
            return Err(ServiceError::conflict(format!("任务 {id} 已存在；请使用更新而不是重复创建")));
        }
        validate_title(&draft.title)?;
        validate_description(draft.description.as_deref().unwrap_or(""))?;
        if draft.note.chars().count() > 400 {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 note 不能超过 400 个字符")));
        }
        if draft.details.chars().count() > 4000 {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 details 不能超过 4000 个字符")));
        }
        let weight = draft.weight.unwrap_or(1.0);
        if !weight.is_finite() || weight <= 0.0 {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 weight 必须大于 0")));
        }
        let mut done = draft.done.unwrap_or([0, 1]);
        if done[1] == 0 {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 total 必须大于 0")));
        }
        if done[0] > done[1] {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 completed 不能超过 total")));
        }
        let status = draft.status.unwrap_or_else(|| {
            if draft.done.is_some() {
                if done[0] == done[1] {
                    TaskTimelineStatus::Done
                } else if done[0] > 0 {
                    TaskTimelineStatus::Active
                } else {
                    TaskTimelineStatus::Pending
                }
            } else {
                TaskTimelineStatus::Pending
            }
        });
        if status == TaskTimelineStatus::Done {
            done = [done[1], done[1]];
        }
        if status == TaskTimelineStatus::Pending && done[0] != 0 {
            return Err(ServiceError::invalid_input(format!("待开始的任务 {id} 不能有已完成计数")));
        }
        if matches!(
            status,
            TaskTimelineStatus::Blocked | TaskTimelineStatus::Paused | TaskTimelineStatus::Retired
        ) && draft.note.trim().is_empty()
        {
            return Err(ServiceError::invalid_input(format!(
                "任务 {id} 进入 {} 需要理由（note）",
                status.as_str()
            )));
        }
        if draft.status.is_some() || draft.done.is_some() {
            group_field_touched.insert(id.clone());
        }
        let parent =
            draft.parent.as_deref().map(str::trim).filter(|parent| !parent.is_empty()).map(str::to_owned);
        tasks.push(TimelineTask {
            id: id.clone(),
            parent,
            title: draft.title.trim().to_owned(),
            description: draft.description.clone().unwrap_or_default(),
            status,
            done: Some(done),
            weight,
            remaining_ms: None,
            mode: TimelineMode::Serial,
            note: draft.note.clone(),
            details: draft.details.clone(),
            priority: draft.priority,
            history: draft.history.clone(),
            created_at: now,
            updated_at: now,
        });
        touched.insert(id);
    }
    // 更新现有任务。
    for patch in &input.patches {
        let id = validate_task_id("任务 id", &patch.id)?;
        if !touched.insert(id.clone()) {
            return Err(ServiceError::invalid_input(format!("任务 {id} 在批次中重复出现")));
        }
        let Some(index) = tasks.iter().position(|task| task.id == id) else {
            return Err(ServiceError::invalid_input(format!(
                "未知任务 {id}；新任务请在同一批中提供 title（以及可选字段）创建"
            )));
        };
        let before = tasks[index].clone();
        let changes_state = patch.status.is_some()
            || patch.done.is_some()
            || patch.parent.is_some()
            || patch.weight.is_some();
        validate_patch_note(&patch.note, changes_state, &id)?;
        if let Some(title) = &patch.title {
            validate_title(title)?;
        }
        if let Some(description) = &patch.description {
            validate_description(description)?;
        }
        if let Some(details) = &patch.details {
            if details.chars().count() > 4000 {
                return Err(ServiceError::invalid_input(format!(
                    "任务 {id} 的 details 不能超过 4000 个字符"
                )));
            }
        }
        if let Some(weight) = patch.weight {
            if !weight.is_finite() || weight <= 0.0 {
                return Err(ServiceError::invalid_input(format!("任务 {id} 的 weight 必须大于 0")));
            }
        }
        if before.status == TaskTimelineStatus::Retired && patch.status.is_none() {
            return Err(ServiceError::invalid_input(format!("恢复已移除的任务 {id} 需要显式 status")));
        }
        if patch.subtree == Some(true)
            && (patch.status != Some(TaskTimelineStatus::Retired)
                || patch.note.as_deref().unwrap_or("").trim().is_empty())
        {
            return Err(ServiceError::invalid_input(
                "subtree:true 仅能与 status:\"retired\" 及非空 note 一起使用",
            ));
        }
        let mut next = before.clone();
        if let Some(parent) = &patch.parent {
            next.parent = parent.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned);
            if patch
                .parent
                .as_ref()
                .is_some_and(|parent| parent.as_deref().is_some_and(|p| p.trim().is_empty()))
            {
                // null/空字符串在 DSH 中只允许 null 或非空 id；空字符串按错误处理。
                return Err(ServiceError::invalid_input(format!("任务 {id} 的 parent 不能是空字符串")));
            }
        }
        if let Some(title) = &patch.title {
            next.title = title.trim().to_owned();
        }
        if let Some(description) = &patch.description {
            next.description = description.clone();
        }
        if let Some(note) = &patch.note {
            next.note = note.clone();
        }
        if let Some(details) = &patch.details {
            next.details = details.clone();
        }
        if let Some(weight) = patch.weight {
            next.weight = weight;
        }
        let mut done = patch.done.unwrap_or_else(|| before.done_units());
        if done[1] == 0 {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 total 必须大于 0")));
        }
        if done[0] > done[1] {
            return Err(ServiceError::invalid_input(format!("任务 {id} 的 completed 不能超过 total")));
        }
        let status = match patch.status {
            Some(status) => status,
            None => {
                if patch.done.is_some() {
                    if done[0] == done[1] {
                        TaskTimelineStatus::Done
                    } else if done[0] > 0 {
                        TaskTimelineStatus::Active
                    } else {
                        TaskTimelineStatus::Pending
                    }
                } else {
                    before.status
                }
            }
        };
        if status == TaskTimelineStatus::Done {
            done = [done[1], done[1]];
        }
        if status == TaskTimelineStatus::Pending && done[0] != 0 {
            return Err(ServiceError::invalid_input(format!("待开始的任务 {id} 不能有已完成计数")));
        }
        if before.status != status
            && matches!(
                status,
                TaskTimelineStatus::Blocked | TaskTimelineStatus::Paused | TaskTimelineStatus::Retired
            )
            && patch.note.as_deref().unwrap_or("").trim().is_empty()
        {
            return Err(ServiceError::invalid_input(format!(
                "任务 {id} 进入 {} 需要理由（note）",
                status.as_str()
            )));
        }
        next.status = status;
        next.done = Some(done);
        next.updated_at = now;
        if patch.status.is_some() || patch.done.is_some() {
            group_field_touched.insert(id.clone());
        }
        tasks[index] = next;
    }
    if tasks.len() > MAX_TASKS {
        return Err(ServiceError::invalid_input(format!("单棵任务树最多 {MAX_TASKS} 个任务")));
    }
    let index_by_id: HashMap<String, usize> =
        tasks.iter().enumerate().map(|(idx, task)| (task.id.clone(), idx)).collect();
    for task in tasks.iter() {
        let mut seen = HashSet::new();
        let mut cursor = task.parent.as_deref();
        while let Some(parent) = cursor {
            if parent == task.id {
                return Err(ServiceError::invalid_input("任务父子关系不能成环"));
            }
            if !seen.insert(parent) {
                return Err(ServiceError::invalid_input("任务父子关系不能成环"));
            }
            let Some(&idx) = index_by_id.get(parent) else {
                return Err(ServiceError::invalid_input(format!(
                    "任务 {} 的父任务 {parent} 不存在",
                    task.id
                )));
            };
            cursor = tasks[idx].parent.as_deref();
        }
    }
    // subtree 退休：先计算后代集合，再统一写回。
    let mut retire_ids: HashSet<String> = HashSet::new();
    for patch in &input.patches {
        if patch.subtree == Some(true) && patch.status == Some(TaskTimelineStatus::Retired) {
            let root = patch.id.trim().to_owned();
            for task in tasks.iter() {
                if task.id == root || task.status == TaskTimelineStatus::Retired {
                    continue;
                }
                let mut cursor = task.parent.as_deref();
                let mut guard = HashSet::new();
                while let Some(parent) = cursor {
                    if parent == root {
                        retire_ids.insert(task.id.clone());
                        break;
                    }
                    if !guard.insert(parent) {
                        break;
                    }
                    cursor = index_by_id.get(parent).map(|idx| tasks[*idx].parent.as_deref()).unwrap_or(None);
                }
            }
        }
    }
    for task in tasks.iter_mut() {
        if retire_ids.contains(&task.id) {
            task.status = TaskTimelineStatus::Retired;
            task.updated_at = now;
        }
    }
    for idx in 0..tasks.len() {
        if tasks[idx].status == TaskTimelineStatus::Retired {
            continue;
        }
        let id = tasks[idx].id.clone();
        if let Some(parent) = tasks[idx].parent.clone() {
            if let Some(&parent_idx) = index_by_id.get(&parent) {
                if tasks[parent_idx].status == TaskTimelineStatus::Retired {
                    return Err(ServiceError::invalid_input(format!(
                        "任务 {id} 的父任务 {parent} 已移除；请同时退休整个子树或先移动子任务"
                    )));
                }
            } else {
                return Err(ServiceError::invalid_input(format!("任务 {id} 的父任务 {parent} 不存在")));
            }
        }
        let has_children = tasks.iter().any(|child| {
            child.status != TaskTimelineStatus::Retired && child.parent.as_deref() == Some(id.as_str())
        });
        if has_children {
            if group_field_touched.contains(&id) {
                return Err(ServiceError::invalid_input(format!(
                    "组 {id} 的状态与计数由子任务推导；请更新它的叶子任务"
                )));
            }
            tasks[idx].done = None;
            tasks[idx].remaining_ms = None;
        }
    }
    // 组状态由派生结果回填。
    let measures = measure_tasks(tasks);
    let group_ids: HashSet<String> = tasks
        .iter()
        .filter(|task| task.status != TaskTimelineStatus::Retired && is_group(tasks, &task.id))
        .map(|task| task.id.clone())
        .collect();
    for task in tasks.iter_mut() {
        if group_ids.contains(&task.id) {
            if let Some(measure) = measures.get(&Some(task.id.clone())) {
                task.status = measure.status;
            }
        }
    }
    Ok(())
}

fn revision_snapshot(task: &TimelineTask, measure: Option<&Measure>) -> TaskRevision {
    let fallback = if task.status == TaskTimelineStatus::Done {
        1.0
    } else {
        let done = task.done_units();
        (f64::from(done[0]) / f64::from(done[1].max(1))).clamp(0.0, 1.0)
    };
    TaskRevision {
        parent: task.parent.clone(),
        title: task.title.clone(),
        description: task.description.clone(),
        status: if task.status == TaskTimelineStatus::Retired {
            TaskTimelineStatus::Retired
        } else {
            measure.map(|m| m.status).unwrap_or(task.status)
        },
        done: task.done_units(),
        weight: task.weight,
        note: task.note.clone(),
        details: String::new(),
        priority: task.priority,
        at: task.updated_at,
        progress: measure.map(|m| m.progress).unwrap_or(fallback),
        previous_progress: None,
    }
}

fn same_revision_fields(a: &TaskRevision, b: &TaskRevision) -> bool {
    a.parent == b.parent
        && a.title == b.title
        && a.description == b.description
        && a.status == b.status
        && a.done == b.done
        && a.weight == b.weight
        && a.note == b.note
        && a.priority == b.priority
        && (a.progress - b.progress).abs() < 1e-12
}

fn record_task_history(
    previous: &[TimelineTask],
    tasks: &mut [TimelineTask],
    old_measures: &MeasureMap,
    measures: &MeasureMap,
    now: i64,
) {
    let old_by_id: HashMap<&str, &TimelineTask> =
        previous.iter().map(|task| (task.id.as_str(), task)).collect();
    for task in tasks.iter_mut() {
        let old = old_by_id.get(task.id.as_str()).copied();
        let old_measure = old_measures.get(&Some(task.id.clone()));
        let new_measure = measures.get(&Some(task.id.clone()));
        let current = revision_snapshot(task, new_measure);
        let prior = old.map(|item| revision_snapshot(item, old_measures.get(&Some(item.id.clone()))));
        let details_changed = old.is_none_or(|item| item.details != task.details);
        let semantic_changed = prior.as_ref().is_none_or(|prior| !same_revision_fields(&current, prior));
        if details_changed || semantic_changed {
            let mut revision = current;
            revision.at = now;
            revision.previous_progress = old_measure.map(|measure| measure.progress);
            revision.details = if details_changed && old.is_some() {
                task.details.chars().take(400).collect()
            } else {
                String::new()
            };
            task.history.push(revision);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_receipt(
    previous: &TimelineTree,
    tree: &TimelineTree,
    tasks: &[TimelineTask],
    old_measures: &MeasureMap,
    measures: &MeasureMap,
    input: &TimelinePatchInput,
    overall: &Measure,
    old_root: f64,
    now: i64,
) -> TimelineTaskReceipt {
    let previous_by_id: HashMap<&str, &TimelineTask> =
        previous.tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let touched: HashSet<&str> = input
        .create
        .iter()
        .map(|task| task.id.as_str())
        .chain(input.patches.iter().map(|patch| patch.id.as_str()))
        .collect();
    let mut changes: Vec<&TimelineTask> = Vec::new();
    for task in tasks {
        let before = previous_by_id.get(task.id.as_str()).copied();
        let was_retired = before.is_none_or(|item| item.status == TaskTimelineStatus::Retired);
        let changed_by_retire = task.status == TaskTimelineStatus::Retired
            && was_retired != (task.status == TaskTimelineStatus::Retired);
        if !touched.contains(task.id.as_str()) && !changed_by_retire {
            continue;
        }
        let changed = match before {
            None => true,
            Some(old) => {
                old.parent != task.parent
                    || old.title != task.title
                    || old.description != task.description
                    || old.status != task.status
                    || old.done_units() != task.done_units()
                    || old.weight != task.weight
                    || old.note != task.note
                    || old.details != task.details
            }
        };
        if changed {
            changes.push(task);
        }
    }
    let parent = changes.first().and_then(|task| task.parent.clone());
    let branch = parent.as_deref().and_then(|parent| {
        if changes.iter().all(|task| task.parent.as_deref() == Some(parent)) {
            tasks.iter().find(|task| task.id == parent).map(|task| task.title.clone())
        } else {
            None
        }
    });
    let receipt_tasks = changes
        .iter()
        .take(6)
        .map(|task| TimelineReceiptTask {
            id: task.id.clone(),
            title: task.title.clone(),
            note: if task.note.is_empty() { task.description.clone() } else { task.note.clone() },
            status: if task.status == TaskTimelineStatus::Retired {
                TaskTimelineStatus::Retired
            } else {
                measures.get(&Some(task.id.clone())).map(|measure| measure.status).unwrap_or(task.status)
            },
            before: old_measures.get(&Some(task.id.clone())).map(|m| m.progress).unwrap_or(0.0),
            after: measures.get(&Some(task.id.clone())).map(|m| m.progress).unwrap_or_else(|| {
                if task.status == TaskTimelineStatus::Done {
                    1.0
                } else {
                    let done = task.done_units();
                    (f64::from(done[0]) / f64::from(done[1].max(1))).clamp(0.0, 1.0)
                }
            }),
        })
        .collect();
    TimelineTaskReceipt {
        version: 1,
        tree: tree.id.clone(),
        title: tree.title.clone(),
        branch,
        at: now,
        previous_at: Some(previous.updated_at),
        before: old_root,
        after: overall.progress,
        total: changes.len(),
        tasks: receipt_tasks,
    }
}

fn reply_outcome(annotation: &Annotation) -> TimelineReplyOutcome {
    match &annotation.control {
        None => TimelineReplyOutcome {
            annotation: annotation.id.clone(),
            resolved: Some(true),
            replied: None,
            plan_state: None,
        },
        Some(control) => TimelineReplyOutcome {
            annotation: annotation.id.clone(),
            resolved: None,
            replied: Some(true),
            plan_state: Some(
                control
                    .outcome
                    .as_ref()
                    .map(|o| o.status.as_str().to_owned())
                    .unwrap_or_else(|| "unconfirmed".to_owned()),
            ),
        },
    }
}

fn control_targets_overlap(
    left: &AnnotationTarget,
    right: &AnnotationTarget,
    trees: &[TimelineTree],
) -> bool {
    let (AnnotationTarget::Tree { tree: lt } | AnnotationTarget::Task { tree: lt, .. }) = left else {
        return false;
    };
    let (AnnotationTarget::Tree { tree: rt } | AnnotationTarget::Task { tree: rt, .. }) = right else {
        return false;
    };
    if lt != rt {
        return false;
    }
    if matches!(left, AnnotationTarget::Tree { .. }) || matches!(right, AnnotationTarget::Tree { .. }) {
        return true;
    }
    let (AnnotationTarget::Task { task: ltask, .. }, AnnotationTarget::Task { task: rtask, .. }) =
        (left, right)
    else {
        return false;
    };
    let Some(tree) = trees.iter().find(|tree| &tree.id == lt) else {
        return false;
    };
    fn contains(parent: &str, child: &str, tree: &TimelineTree) -> bool {
        let mut seen = HashSet::new();
        let mut cursor = Some(child.to_owned());
        while let Some(id) = cursor {
            if id == parent {
                return true;
            }
            if !seen.insert(id.clone()) {
                return false;
            }
            cursor = tree.tasks.iter().find(|task| task.id == id).and_then(|task| task.parent.clone());
        }
        false
    }
    contains(ltask, rtask, tree) || contains(rtask, ltask, tree)
}

fn scoped_leaf_ids(tree: &TimelineTree, target: &AnnotationTarget) -> Option<Vec<String>> {
    let target_tree = match target {
        AnnotationTarget::Task { tree, .. } | AnnotationTarget::Tree { tree } => tree,
        AnnotationTarget::Report { .. } => return None,
    };
    if target_tree != &tree.id {
        return None;
    }
    let mut ids = HashSet::new();
    if let AnnotationTarget::Task { task, .. } = target {
        if !tree.tasks.iter().any(|item| &item.id == task && item.status != TaskTimelineStatus::Retired) {
            return None;
        }
        ids.insert(task.clone());
        loop {
            let before = ids.len();
            for item in &tree.tasks {
                if let Some(parent) = &item.parent {
                    if ids.contains(parent) {
                        ids.insert(item.id.clone());
                    }
                }
            }
            if ids.len() == before {
                break;
            }
        }
    }
    let parents: HashSet<&str> = tree
        .tasks
        .iter()
        .filter(|item| item.status != TaskTimelineStatus::Retired && item.parent.is_some())
        .filter_map(|item| item.parent.as_deref())
        .collect();
    Some(
        tree.tasks
            .iter()
            .filter(|item| {
                item.status != TaskTimelineStatus::Retired
                    && !parents.contains(item.id.as_str())
                    && (matches!(target, AnnotationTarget::Tree { .. }) || ids.contains(&item.id))
            })
            .map(|item| item.id.clone())
            .collect(),
    )
}

fn reconcile_annotation_with_status(
    annotation: &Annotation,
    trees: &[TimelineTree],
    at: i64,
    allow_new_only: bool,
) -> Annotation {
    let Some(control) = &annotation.control else {
        return annotation.clone();
    };
    if matches!(annotation.target, AnnotationTarget::Report { .. }) {
        return annotation.clone();
    }
    let _ = allow_new_only;
    if control.outcome.as_ref().is_some_and(|outcome| outcome.status != ControlOutcomeStatus::Answered) {
        return annotation.clone();
    }
    let tree_id = annotation.target.tree_id();
    let Some(tree) = tree_id.and_then(|id| trees.iter().find(|tree| tree.id == id)) else {
        return annotation.clone();
    };
    let Some(leaf_ids) = scoped_leaf_ids(tree, &annotation.target) else {
        let mut updated = annotation.clone();
        if let Some(control) = &mut updated.control {
            control.outcome = Some(ControlOutcome { status: ControlOutcomeStatus::Unavailable, at });
        }
        return updated;
    };
    if leaf_ids.is_empty() {
        let mut updated = annotation.clone();
        if let Some(control) = &mut updated.control {
            control.outcome = Some(ControlOutcome { status: ControlOutcomeStatus::Unavailable, at });
        }
        return updated;
    }
    let leaves: Vec<&TimelineTask> = tree.tasks.iter().filter(|task| leaf_ids.contains(&task.id)).collect();
    let unfinished: Vec<&&TimelineTask> =
        leaves.iter().filter(|task| task.status != TaskTimelineStatus::Done).collect();
    let status = if unfinished.is_empty() {
        Some(ControlOutcomeStatus::Completed)
    } else {
        match control.action {
            ControlAction::Pause => {
                if unfinished.iter().all(|task| {
                    matches!(task.status, TaskTimelineStatus::Paused | TaskTimelineStatus::Blocked)
                }) {
                    Some(ControlOutcomeStatus::Applied)
                } else {
                    None
                }
            }
            ControlAction::Resume => {
                if unfinished.iter().any(|task| task.status == TaskTimelineStatus::Active) {
                    Some(ControlOutcomeStatus::Applied)
                } else {
                    None
                }
            }
        }
    };
    let Some(status) = status else {
        return annotation.clone();
    };
    let mut updated = annotation.clone();
    if let Some(control) = &mut updated.control {
        control.outcome = Some(ControlOutcome { status, at: at.max(annotation.created_at) });
    }
    updated
}

fn reconcile_annotation(annotation: &Annotation, trees: &[TimelineTree], at: i64) -> Annotation {
    reconcile_annotation_with_status(annotation, trees, at, true)
}

fn tool_pull(
    service: &TaskTimelineService,
    conversation_id: &str,
    params: &Map<String, Value>,
) -> Result<Value, TimelineToolError> {
    reject_unknown_fields(params, &["tree", "limit"])?;
    let tree = match params.get("tree") {
        None | Some(Value::Null) => None,
        Some(Value::String(tree)) => Some(tree.clone()),
        Some(_) => return Err(TimelineToolError::new("invalid_input", "tree 必须是字符串")),
    };
    let limit = match params.get("limit") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| TimelineToolError::new("invalid_input", "limit 必须是 1–500 的整数"))?;
            if number == 0 || number > MAX_TASKS as u64 {
                return Err(TimelineToolError::new("invalid_input", "limit 必须在 1–500 之间"));
            }
            Some(number as usize)
        }
    };
    let pull =
        service.pull(conversation_id, tree.as_deref(), limit).map_err(TimelineToolError::from_service)?;
    let candidate_priorities: Vec<Value> =
        pull.tasks.iter().map(|task| json!(task.priority.map(|p| p.as_str()))).collect();
    let _ = candidate_priorities;
    let tasks: Vec<Value> = pull
        .tasks
        .iter()
        .map(|task| {
            json!({
                "id": task.id,
                "parent": task.parent,
                "title": task.title,
                "status": task.status,
                "done": task.done,
                "note": task.note,
                "priority": task.priority,
            })
        })
        .collect();
    let tree_json = pull.tree.as_ref().map(|tree| {
        json!({ "id": tree.id, "title": tree.title, "progress": { "progress": tree.progress.progress, "status": tree.progress.status } })
    });
    let mut value = json!({
        "tree": tree_json,
        "next": pull.next,
        "counts": {
            "active": pull.counts.active,
            "pending": pull.counts.pending,
            "blocked": pull.counts.blocked,
            "paused": pull.counts.paused,
            "done": pull.counts.done,
        },
        "tasks": tasks,
        "total": pull.total,
        "hasMore": pull.has_more,
    });
    if let Some(error) = pull.error {
        value.as_object_mut().unwrap().insert("error".to_owned(), Value::String(error));
    }
    Ok(value)
}

fn tool_read(
    service: &TaskTimelineService,
    conversation_id: &str,
    params: &Map<String, Value>,
) -> Result<Value, TimelineToolError> {
    reject_unknown_fields(params, &["tree", "task", "report", "annotation", "status", "limit"])?;
    let string_arg = |key: &str| -> Result<Option<String>, TimelineToolError> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(TimelineToolError::new("invalid_input", format!("{key} 必须是字符串"))),
        }
    };
    let limit = match params.get("limit") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| TimelineToolError::new("invalid_input", "limit 必须是 1–50 的整数"))?;
            if number == 0 || number > 50 {
                return Err(TimelineToolError::new("invalid_input", "limit 必须在 1–50 之间"));
            }
            Some(number as usize)
        }
    };
    let request = TimelineReadRequest {
        tree: string_arg("tree")?,
        task: string_arg("task")?,
        report: string_arg("report")?,
        annotation: string_arg("annotation")?,
        status: string_arg("status")?,
        limit,
    };
    if let Some(status) = &request.status {
        if status != "unfinished" && TaskTimelineStatus::parse(status).is_err() {
            return Err(TimelineToolError::new("invalid_input", "status 必须是 unfinished 或六态之一"));
        }
    }
    let outcome = service.read(conversation_id, &request).map_err(TimelineToolError::from_service)?;
    let mut value =
        serde_json::to_value(&outcome).map_err(|err| TimelineToolError::new("internal", err.to_string()))?;
    // 工具输出统一 camelCase；ReadableTask 自定义序列化字段已由 serde rename 处理。
    if let Some(object) = value.as_object_mut() {
        if let Some(tree) = object.get_mut("tree") {
            if let Some(tree_obj) = tree.as_object_mut() {
                if let Some(tasks) = tree_obj.get_mut("tasks") {
                    if let Some(array) = tasks.as_array_mut() {
                        for task in array {
                            if let Some(task_obj) = task.as_object_mut() {
                                if let Some(effective) = task_obj.remove("effective_priority") {
                                    task_obj.insert("effectivePriority".to_owned(), effective);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(value)
}

fn tool_reply(
    service: &TaskTimelineService,
    conversation_id: &str,
    params: &Map<String, Value>,
) -> Result<Value, TimelineToolError> {
    reject_unknown_fields(params, &["id", "text"])?;
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| TimelineToolError::new("invalid_input", "缺少 id"))?;
    let text = params
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| TimelineToolError::new("invalid_input", "缺少 text"))?;
    let (_, outcome) = service.reply(conversation_id, id, text).map_err(TimelineToolError::from_service)?;
    serde_json::to_value(&outcome).map_err(|err| TimelineToolError::new("internal", err.to_string()))
}

#[cfg(test)]
mod service_tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicI64;

    use just_contracts::ProviderApi;
    use just_settings::{ModelInput, ProviderInput};

    struct FixedClock(AtomicI64);
    impl FixedClock {
        fn new(value: i64) -> Self {
            Self(AtomicI64::new(value))
        }
        fn set(&self, value: i64) {
            self.0.store(value, Ordering::SeqCst);
        }
    }
    impl Clock for FixedClock {
        fn now_ms(&self) -> Timestamp {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Default)]
    struct FakeSink(Mutex<Vec<TimelineChanged>>);
    impl FakeSink {
        fn events(&self) -> Vec<TimelineChanged> {
            self.0.lock().unwrap().clone()
        }
    }
    impl TimelineEventSink for FakeSink {
        fn publish(&self, event: TimelineChanged) {
            self.0.lock().unwrap().push(event);
        }
    }

    struct FakeRunner {
        responses: Mutex<VecDeque<Result<String, String>>>,
        calls: Mutex<usize>,
        model_id: Option<String>,
        inputs: Mutex<Vec<SummaryInput>>,
    }
    impl FakeRunner {
        fn new(responses: Vec<Result<String, String>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                calls: Mutex::new(0),
                model_id: None,
                inputs: Mutex::new(Vec::new()),
            }
        }
        fn with_model_id(mut self, model_id: impl Into<String>) -> Self {
            self.model_id = Some(model_id.into());
            self
        }
        fn calls(&self) -> usize {
            *self.calls.lock().unwrap()
        }
        fn inputs(&self) -> Vec<SummaryInput> {
            self.inputs.lock().unwrap().clone()
        }
    }
    impl SummaryModelRunner for FakeRunner {
        fn model_id(&self) -> Option<String> {
            self.model_id.clone()
        }
        fn run(&self, input: &SummaryInput) -> Result<String, String> {
            *self.calls.lock().unwrap() += 1;
            self.inputs.lock().unwrap().push(input.clone());
            self.responses.lock().unwrap().pop_front().unwrap_or_else(|| Err("没有更多 Fake 响应".to_owned()))
        }
    }

    struct StaticTranscriptProvider {
        text: String,
        calls: Mutex<Vec<(String, i64, i64)>>,
    }
    impl StaticTranscriptProvider {
        fn new(text: &str) -> Self {
            Self { text: text.to_owned(), calls: Mutex::new(Vec::new()) }
        }
        fn calls(&self) -> Vec<(String, i64, i64)> {
            self.calls.lock().unwrap().clone()
        }
    }
    impl TranscriptProvider for StaticTranscriptProvider {
        fn transcript_prefix(
            &self,
            conversation_id: &str,
            start_ms: i64,
            end_ms: i64,
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push((conversation_id.to_owned(), start_ms, end_ms));
            Ok(self.text.clone())
        }
    }

    fn empty_transcript_provider() -> StaticTranscriptProvider {
        StaticTranscriptProvider::new("")
    }

    fn configure_summary_model(settings: &SettingsService) -> String {
        let provider = settings
            .create_provider(ProviderInput::new(
                "本地测试",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .unwrap();
        let model = settings
            .create_model(&provider.id, ModelInput::new("时间线测试", "m-test", 128_000, 4096))
            .unwrap();
        settings.set_timeline_summary_default_model(Some(&model.id)).unwrap();
        model.id
    }

    fn setup()
    -> (SqliteStore, String, TaskTimelineService, Arc<FixedClock>, Arc<FakeSink>, Arc<SettingsService>) {
        let store = SqliteStore::open(":memory:").unwrap();
        let conversation = store.new_conversation(None, "测试会话", Default::default()).unwrap();
        let clock = Arc::new(FixedClock::new(3_600_000));
        let sink = Arc::new(FakeSink::default());
        let settings = Arc::new(SettingsService::new(store.clone()));
        let service = TaskTimelineService::with_parts(
            store.clone(),
            Arc::clone(&settings),
            clock.clone(),
            sink.clone(),
        );
        (store, conversation.id, service, clock, sink, settings)
    }

    fn new_task(id: &str, parent: Option<&str>, title: &str) -> NewTimelineTask {
        NewTimelineTask {
            id: id.to_owned(),
            parent: parent.map(str::to_owned),
            title: title.to_owned(),
            description: None,
            status: None,
            done: None,
            weight: None,
            note: String::new(),
            details: String::new(),
            priority: None,
            history: Vec::new(),
        }
    }

    fn patch(id: &str) -> TimelineTaskPatch {
        TimelineTaskPatch { id: id.to_owned(), ..Default::default() }
    }

    #[test]
    fn tree_lifecycle_events_and_limits() {
        let (_store, conv, service, _clock, sink, _settings) = setup();
        let view = service.start_tree(&conv, "发布计划", Some("目标")).unwrap();
        assert_eq!(view.trees.len(), 1);
        assert_eq!(view.active_tree_id, Some(view.trees[0].id.clone()));
        assert_eq!(sink.events().len(), 1);
        assert_eq!(sink.events()[0].conversation_id, conv);
        let second = service.start_tree(&conv, "第二棵", None).unwrap();
        assert_eq!(second.trees.len(), 2);
        assert_eq!(second.trees[0].title, "发布计划");
        let selected = service.select_tree(&conv, &second.trees[0].id).unwrap();
        assert_eq!(selected.active_tree_id, Some(second.trees[0].id.clone()));
        let deleted = service.delete_tree(&conv, &second.trees[0].id).unwrap();
        assert_eq!(deleted.trees.len(), 1);
        assert_eq!(deleted.active_tree_id, Some(deleted.trees[0].id.clone()));
        // 每会话 30 棵树上限。
        while service.list_trees(&conv).unwrap().len() < MAX_TREES {
            service.start_tree(&conv, "填满", None).unwrap();
        }
        let error = service.start_tree(&conv, "第 31 棵", None).unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(service.start_tree(&conv, "  ", None).is_err());
        assert!(service.start_tree(&conv, &"长".repeat(121), None).is_err());
    }

    #[test]
    fn patch_validation_atomic_rollback_history_and_groups() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        service.start_tree(&conv, "计划", None).unwrap();
        let mut group = new_task("g", None, "阶段一");
        group.weight = Some(2.0);
        let mut a = new_task("a", Some("g"), "写实现");
        a.done = Some([1, 2]);
        a.note = "开始".into();
        let b = new_task("b", Some("g"), "验收");
        let outcome = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![group.clone(), a.clone(), b.clone()],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        assert_eq!(outcome.tree, service.active_tree(&conv).unwrap().unwrap().id);
        assert_eq!(outcome.receipt.total, 3);
        assert!((outcome.progress.progress - 0.25).abs() < 1e-9);
        let tree = service.active_tree(&conv).unwrap().unwrap();
        let created = tree.tasks.iter().find(|task| task.id == "a").unwrap();
        assert_eq!(created.history.len(), 1);
        assert_eq!(created.history[0].previous_progress, None);
        // 更新无需修改字段也可以只改 note，不要求理由。
        let mut only_note = patch("a");
        only_note.note = Some("更新说明".into());
        let outcome = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![only_note],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        assert!(outcome.receipt.total >= 1);
        // 修改状态但缺 note：失败且不落库。
        let mut bad = patch("a");
        bad.status = Some(TaskTimelineStatus::Blocked);
        let error = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![bad.clone()],
                    source_from_checkpoint: false,
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        let tree = service.active_tree(&conv).unwrap().unwrap();
        assert_eq!(tree.tasks.iter().find(|task| task.id == "a").unwrap().status, TaskTimelineStatus::Active);
        // 原子批：一个合法新任务 + 一个非法更新 → 都不落库。
        let mut bad_done = patch("a");
        bad_done.done = Some([3, 2]);
        bad_done.note = Some("不可能".into());
        let error = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![new_task("c", None, "不应出现")],
                    patches: vec![bad_done],
                    source_from_checkpoint: false,
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        assert_eq!(service.active_tree(&conv).unwrap().unwrap().tasks.len(), 3);
        // 组不能直接改状态/计数。
        let mut group_patch = patch("g");
        group_patch.status = Some(TaskTimelineStatus::Blocked);
        group_patch.note = Some("尝试阻塞组".into());
        let error = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![group_patch],
                    source_from_checkpoint: false,
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        // done 强制 [total,total]；状态省略时根据 done 推导。
        let mut finish = patch("b");
        finish.done = Some([3, 5]);
        finish.note = Some("完成三项".into());
        let outcome = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![finish],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        assert_eq!(outcome.progress.status, TaskTimelineStatus::Active);
        let tree = service.active_tree(&conv).unwrap().unwrap();
        let b = tree.tasks.iter().find(|task| task.id == "b").unwrap();
        assert_eq!(b.status, TaskTimelineStatus::Active);
        assert_eq!(b.done, Some([3, 5]));
        let mut finish_done = patch("b");
        finish_done.status = Some(TaskTimelineStatus::Done);
        finish_done.done = Some([1, 5]);
        finish_done.note = Some("强制完成全部计数".into());
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![finish_done],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let tree = service.active_tree(&conv).unwrap().unwrap();
        let b = tree.tasks.iter().find(|task| task.id == "b").unwrap();
        assert_eq!(b.status, TaskTimelineStatus::Done);
        assert_eq!(b.done, Some([5, 5]));
        // retired/subtree：缺 subtree 不能留下非 retired 子任务。
        let mut retire = patch("g");
        retire.status = Some(TaskTimelineStatus::Retired);
        retire.note = Some("移除阶段".into());
        assert!(
            service
                .patch_tasks(
                    &conv,
                    TimelinePatchInput {
                        tree: None,
                        create: vec![],
                        patches: vec![retire.clone()],
                        source_from_checkpoint: false
                    }
                )
                .is_err()
        );
        retire.subtree = Some(true);
        let outcome = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![retire.clone()],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        assert_eq!(outcome.progress.status, TaskTimelineStatus::Pending);
        let tree = service.active_tree(&conv).unwrap().unwrap();
        assert!(tree.tasks.iter().all(|task| task.status == TaskTimelineStatus::Retired));
        // subtree:true 只能配合 retired。
        let mut wrong_subtree = patch("a");
        wrong_subtree.subtree = Some(true);
        wrong_subtree.status = Some(TaskTimelineStatus::Active);
        wrong_subtree.note = Some("非法".into());
        assert!(
            service
                .patch_tasks(
                    &conv,
                    TimelinePatchInput {
                        tree: None,
                        create: vec![],
                        patches: vec![wrong_subtree],
                        source_from_checkpoint: false
                    }
                )
                .is_err()
        );
        // 恢复 retired 必须显式 status。
        let mut restore = patch("a");
        restore.title = Some("想直接改名".into());
        assert!(
            service
                .patch_tasks(
                    &conv,
                    TimelinePatchInput {
                        tree: None,
                        create: vec![],
                        patches: vec![restore.clone()],
                        source_from_checkpoint: false
                    }
                )
                .is_err()
        );
        restore.status = Some(TaskTimelineStatus::Active);
        restore.parent = Some(None);
        restore.note = Some("恢复".into());
        let outcome = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![],
                    patches: vec![restore],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        assert!(outcome.progress.progress >= 0.0);
    }

    #[test]
    fn patch_task_limit_and_priority_only_ui() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        service.start_tree(&conv, "上限", None).unwrap();
        let creates: Vec<NewTimelineTask> =
            (0..MAX_TASKS).map(|i| new_task(&format!("t{i}"), None, &format!("任务{i}"))).collect();
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: creates,
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let error = service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![new_task("overflow", None, "溢出")],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        // 优先级只能通过 UI setter 设置，且不追加历史。
        let before_history = service.active_tree(&conv).unwrap().unwrap().tasks[0].history.len();
        service
            .set_priority(
                &conv,
                &service.active_tree(&conv).unwrap().unwrap().id,
                "t0",
                Some(TaskPriority::P1),
            )
            .unwrap();
        let tree = service.active_tree(&conv).unwrap().unwrap();
        let task = tree.tasks.iter().find(|task| task.id == "t0").unwrap();
        assert_eq!(task.priority, Some(TaskPriority::P1));
        assert_eq!(task.history.len(), before_history);
        let ctx = TimelineToolContext { conversation_id: conv.clone(), is_subagent: false };
        let error = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tasks",
            &json!({"tasks":[{"id":"t0","priority":"P0","note":"模型越权"}]}),
        )
        .unwrap_err();
        assert_eq!(error.code, "invalid_input");
        let error = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tasks",
            &json!({"tasks":[{"id":"t0","progress":0.5,"note":"模型越权"}]}),
        )
        .unwrap_err();
        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn pull_read_annotation_reply_and_controls() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        service.start_tree(&conv, "计划", None).unwrap();
        let mut a = new_task("a", None, "任务A");
        a.note = "开始".into();
        a.status = Some(TaskTimelineStatus::Active);
        a.done = Some([1, 2]);
        let b = new_task("b", None, "任务B");
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![a, b],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let tree_id = service.active_tree(&conv).unwrap().unwrap().id;
        service.set_priority(&conv, &tree_id, "b", Some(TaskPriority::P0)).unwrap();
        let pull = service.pull(&conv, None, None).unwrap();
        assert_eq!(pull.next, "work");
        assert_eq!(pull.counts.active, 1);
        assert_eq!(pull.counts.pending, 1);
        assert_eq!(pull.tasks[0].id, "b");
        assert_eq!(pull.tasks[1].id, "a");
        // pull 不选树；显式未知树报错。
        service.start_tree(&conv, "第二", None).unwrap();
        assert_eq!(service.active_tree(&conv).unwrap().unwrap().title, "第二");
        assert!(service.pull(&conv, Some("missing"), None).is_err());
        // read：任务与状态查询。
        let read = service
            .read(
                &conv,
                &TimelineReadRequest {
                    tree: Some(tree_id.clone()),
                    status: Some("unfinished".into()),
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(read.total, Some(2));
        assert_eq!(read.has_more, Some(true));
        assert_eq!(read.tasks.as_ref().unwrap()[0]["id"], "b");
        let read = service
            .read(
                &conv,
                &TimelineReadRequest {
                    tree: Some(tree_id.clone()),
                    task: Some("a".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(read.task.as_ref().unwrap().id, "a");
        // 普通讨论 + 回复不可覆盖。
        let annotation = service
            .add_annotation(
                &conv,
                AnnotationTarget::Task { tree: tree_id.clone(), task: "a".into() },
                "需要补充证据",
            )
            .unwrap();
        let (replied, outcome) = service.reply(&conv, &annotation.id, "已补充").unwrap();
        assert_eq!(outcome.resolved, Some(true));
        assert_eq!(replied.reply.as_ref().unwrap().text, "已补充");
        let (_, again) = service.reply(&conv, &annotation.id, "已补充").unwrap();
        assert_eq!(again.resolved, Some(true));
        let error = service.reply(&conv, &annotation.id, "不同文本").unwrap_err();
        assert_eq!(error.code(), "conflict");
        // 控制：暂停→模型更新叶子→reply 推导 applied。
        let control = service
            .request_control(
                &conv,
                AnnotationTarget::Tree { tree: tree_id.clone() },
                ControlAction::Pause,
                "请暂停",
            )
            .unwrap();
        assert!(control.control.as_ref().unwrap().outcome.is_none());
        let mut pause = patch("a");
        pause.status = Some(TaskTimelineStatus::Paused);
        pause.note = Some("按请求暂停".into());
        let mut pause_b = patch("b");
        pause_b.status = Some(TaskTimelineStatus::Paused);
        pause_b.note = Some("按请求暂停".into());
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: Some(tree_id.clone()),
                    create: vec![],
                    patches: vec![pause, pause_b],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let (_, outcome) = service.reply(&conv, &control.id, "已暂停全部未完成任务").unwrap();
        assert_eq!(outcome.replied, Some(true));
        assert_eq!(outcome.plan_state.as_deref(), Some("applied"));
        let control2 = service
            .request_control(
                &conv,
                AnnotationTarget::Task { tree: tree_id.clone(), task: "a".into() },
                ControlAction::Resume,
                "继续 A",
            )
            .unwrap();
        assert!(service.reconcile_control(&conv, &control2.id).is_ok());
        let read = service
            .read(&conv, &TimelineReadRequest { annotation: Some(control.id.clone()), ..Default::default() })
            .unwrap();
        assert!(read.annotation.is_some());
        assert!(read.context.is_some());
    }

    #[test]
    fn tools_five_names_and_errors() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        let ctx = TimelineToolContext { conversation_id: conv.clone(), is_subagent: false };
        let tree = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tree",
            &json!({"action":"start","title":"实现功能","description":"目标"}),
        )
        .unwrap();
        assert!(tree["activeTree"].as_str().is_some());
        assert_eq!(tree["trees"].as_array().unwrap().len(), 1);
        let tree_id = tree["activeTree"].as_str().unwrap().to_owned();
        let updated = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tasks",
            &json!({"tree":tree_id,"tasks":[
                {"id":"g","title":"阶段一","weight":3},
                {"id":"a","parent":"g","title":"写代码","status":"active","done":[1,2],"note":"开始","weight":2},
                {"id":"b","parent":"g","title":"验收"}
            ]}),
        )
        .unwrap();
        assert_eq!(updated["tree"], json!(tree_id));
        assert_eq!(updated["progress"]["status"], "active");
        assert!(updated["receipt"]["tasks"].as_array().unwrap().len() >= 2);
        assert!(updated["priorities"].is_array());
        let updated = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tasks",
            &json!({"tasks":[{"id":"b","done":[2,2],"note":"验收完成"}]}),
        )
        .unwrap();
        assert!((updated["progress"]["progress"].as_f64().unwrap() - 2.0 / 3.0).abs() < 1e-9);
        let pulled = handle_timeline_tool(&service, &ctx, "timeline_pull", &json!({"limit":5})).unwrap();
        assert_eq!(pulled["next"], "work");
        assert_eq!(pulled["counts"]["pending"], 0);
        assert_eq!(pulled["tasks"].as_array().unwrap().len(), 1);
        let read = handle_timeline_tool(&service, &ctx, "timeline_read", &json!({"tree":tree_id})).unwrap();
        assert_eq!(read["trees"].as_array().unwrap().len(), 1);
        assert_eq!(read["reports"]["total"], 0);
        let bad_field = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_tasks",
            &json!({"tasks":[{"id":"a","note":"x","remaining":123}]}),
        )
        .unwrap_err();
        assert_eq!(bad_field.code, "invalid_input");
        let subagent = TimelineToolContext { conversation_id: conv.clone(), is_subagent: true };
        let denied = handle_timeline_tool(&service, &subagent, "timeline_pull", &json!({})).unwrap_err();
        assert_eq!(denied.code, "not_allowed");
        let annotation = service
            .add_annotation(&conv, AnnotationTarget::Tree { tree: tree_id.clone() }, "请说明")
            .unwrap();
        let reply = handle_timeline_tool(
            &service,
            &ctx,
            "timeline_reply",
            &json!({"id":annotation.id,"text":"说明如下"}),
        )
        .unwrap();
        assert_eq!(reply["resolved"], true);
        let unknown = handle_timeline_tool(&service, &ctx, "timeline_missing", &json!({})).unwrap_err();
        assert_eq!(unknown.code, "invalid_input");
        let read_annotation =
            handle_timeline_tool(&service, &ctx, "timeline_read", &json!({"annotation":annotation.id}))
                .unwrap();
        assert_eq!(read_annotation["annotation"]["id"], json!(annotation.id));
    }

    #[test]
    fn import_export_roundtrip_and_file_conflicts() {
        let (_store, conv, service, clock, _sink, _settings) = setup();
        let view = service.start_tree(&conv, "发布/计划", Some("说明")).unwrap();
        let tree_id = view.active_tree_id.unwrap();
        let mut a = new_task("g", None, "阶段");
        a.weight = Some(3.0);
        let mut b = new_task("a", Some("g"), "活动叶子");
        b.status = Some(TaskTimelineStatus::Active);
        b.done = Some([1, 2]);
        b.note = "原始备注".into();
        let c = new_task("b", Some("g"), "完成项");
        let mut c = c;
        c.status = Some(TaskTimelineStatus::Done);
        c.done = Some([1, 1]);
        c.note = "准备完成".into();
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![a, b, c],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let note = service
            .add_annotation(&conv, AnnotationTarget::Tree { tree: tree_id.clone() }, "普通讨论")
            .unwrap();
        let export = service.export_checkpoint(&conv, None).unwrap();
        assert!(export.filename.ends_with(".timeline.json"));
        assert!(export.content.contains("dsh-timeline-tree"));
        let parsed = parse_checkpoint(&export.content).unwrap();
        assert_eq!(parsed.tasks.len(), 3);
        // 新副本生成新树 id；活动叶子 paused + note；讨论导入。
        clock.set(5_000_000);
        let imported = service
            .import_checkpoint(&conv, &export.content, TimelineImportOptions { notify_agent: true })
            .unwrap();
        assert_ne!(imported.tree.id, tree_id);
        assert_eq!(imported.resume, vec!["a".to_owned()]);
        let leaf = imported.tree.tasks.iter().find(|task| task.id == "a").unwrap();
        assert_eq!(leaf.status, TaskTimelineStatus::Paused);
        assert!(leaf.note.contains("导入"));
        assert_eq!(imported.tree.tasks.len(), 3);
        assert!(imported.notified);
        assert!(imported.continuation.unwrap().contains(&imported.tree.id));
        assert!(service.view(&conv).unwrap().annotations.len() >= 2);
        let _ = note;
        // 导出命名冲突不覆盖。
        let dir = tempfile::tempdir().unwrap();
        let path1 = service.save_checkpoint_to_dir(dir.path(), "计划.timeline.json", "one").unwrap();
        let path2 = service.save_checkpoint_to_dir(dir.path(), "计划.timeline.json", "two").unwrap();
        assert_ne!(path1, path2);
        assert_eq!(std::fs::read_to_string(&path1).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&path2).unwrap(), "two");
        // 超过 2 MiB 拒绝预览。
        let huge = "x".repeat(CHECKPOINT_BYTES + 1);
        assert!(service.preview_import(&huge).is_err());
        // DSH 格式错误。
        assert!(
            service
                .preview_import("{\"format\":\"other\",\"version\":1,\"title\":\"x\",\"tasks\":[]}")
                .is_err()
        );
    }

    #[test]
    fn delete_tree_checks_owner_and_running_and_keeps_other_tree_annotations() {
        let (store, conv_a, service, _clock, _sink, _settings) = setup();
        let conv_b = store.new_conversation(None, "另一个会话", Default::default()).unwrap().id;
        let tree_a1 = service.start_tree(&conv_a, "A 计划1", None).unwrap().active_tree_id.unwrap();
        service
            .patch_tasks(
                &conv_a,
                TimelinePatchInput {
                    tree: Some(tree_a1.clone()),
                    create: vec![new_task("a", None, "共享 id 任务")],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let note_a1 = service
            .add_annotation(
                &conv_a,
                AnnotationTarget::Task { tree: tree_a1.clone(), task: "a".to_owned() },
                "A1 的讨论",
            )
            .unwrap();
        let tree_a2 = service.start_tree(&conv_a, "A 计划2", None).unwrap().active_tree_id.unwrap();
        service
            .patch_tasks(
                &conv_a,
                TimelinePatchInput {
                    tree: Some(tree_a2.clone()),
                    create: vec![new_task("a", None, "另一棵树同 id 任务")],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let note_a2 = service
            .add_annotation(
                &conv_a,
                AnnotationTarget::Task { tree: tree_a2.clone(), task: "a".to_owned() },
                "A2 的讨论",
            )
            .unwrap();
        let tree_b = service.start_tree(&conv_b, "B 计划", None).unwrap().active_tree_id.unwrap();
        service
            .patch_tasks(
                &conv_b,
                TimelinePatchInput {
                    tree: Some(tree_b.clone()),
                    create: vec![new_task("a", None, "B 的同 id 任务")],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let note_b = service
            .add_annotation(
                &conv_b,
                AnnotationTarget::Task { tree: tree_b.clone(), task: "a".to_owned() },
                "B 的讨论",
            )
            .unwrap();

        // 会话 A 删 B 的树：失败且不产生任何删除（树/任务/讨论/当前树完整）。
        let error = service.delete_tree(&conv_a, &tree_b).unwrap_err();
        assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
        let view_b = service.view(&conv_b).unwrap();
        assert_eq!(view_b.trees.len(), 1);
        assert_eq!(view_b.trees[0].tasks.len(), 1);
        assert_eq!(view_b.annotations.len(), 1);
        assert_eq!(view_b.annotations[0].id, note_b.id);
        assert_eq!(view_b.active_tree_id.as_deref(), Some(tree_b.as_str()));

        // 删除 A1：A2 中同 id 任务 a 的讨论必须保留；A1 自己的树/任务讨论被清理。
        let after = service.delete_tree(&conv_a, &tree_a1).unwrap();
        assert_eq!(after.trees.len(), 1);
        assert_eq!(after.trees[0].id, tree_a2);
        assert_eq!(after.annotations.len(), 1);
        assert_eq!(after.annotations[0].id, note_a2.id);
        assert!(!after.annotations.iter().any(|item| item.id == note_a1.id));
        assert_eq!(service.view(&conv_b).unwrap().annotations.len(), 1);

        // 运行中由服务拒绝导入/删除，且不改变数据。
        let export = service.export_checkpoint(&conv_a, None).unwrap();
        service.set_running(&conv_a, true);
        let error = service.delete_tree(&conv_a, &tree_a2).unwrap_err();
        assert!(error.message().contains("运行中"), "{}", error.message());
        let error = service
            .import_checkpoint(&conv_a, &export.content, TimelineImportOptions { notify_agent: false })
            .unwrap_err();
        assert!(error.message().contains("运行中"), "{}", error.message());
        assert_eq!(service.view(&conv_a).unwrap().trees.len(), 1);
        service.set_running(&conv_a, false);
        let imported = service
            .import_checkpoint(&conv_a, &export.content, TimelineImportOptions { notify_agent: false })
            .unwrap();
        assert_ne!(imported.tree.id, tree_a2);
    }

    #[test]
    fn reports_schedule_fake_runner_retry_failure_pending_and_no_activity() {
        let (store, conv, service, clock, _sink, settings) = setup();
        let model_id = configure_summary_model(&settings);
        let transcript_provider = StaticTranscriptProvider::new("用户：完成报告\n助手：正在实现");
        let scheduler = ReportScheduler::default();
        assert_eq!(scheduler.periods(), vec![15 * MINUTE_MS, 60 * MINUTE_MS, 240 * MINUTE_MS]);
        let now0 = clock.now_ms();
        let view = service.start_tree(&conv, "报告计划", None).unwrap();
        let tree_id = view.active_tree_id.unwrap();
        let mut a = new_task("a", None, "工作");
        a.status = Some(TaskTimelineStatus::Active);
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![a],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let t1 = now0 + 16 * MINUTE_MS;
        clock.set(t1);
        service.note_activity(
            &conv,
            ActivityInput { running: true, tool_count: 1, ranges: vec![[now0, t1]], open: false },
        );
        let runner = FakeRunner::new(vec![
            Ok("not-json".into()),
            Ok(r#"{"progress":["实现了功能"],"uncertainties":[],"userActions":["请确认验收范围"]}"#.into()),
        ])
        .with_model_id(model_id.clone());
        let outcome =
            service.generate_due_reports(&conv, t1, Some(&runner), None, Some(&transcript_provider));
        assert_eq!(runner.calls(), 2, "解析失败应重试一次");
        assert_eq!(outcome.reports.len(), 1);
        assert!(outcome.failure.is_none());
        let report = &outcome.reports[0];
        assert_eq!(report.source, ReportSource::Model);
        assert_eq!(report.level, 0);
        assert_eq!(report.tool_count, 1);
        assert_eq!(report.covered, 1);
        assert_eq!(report.summary.user_actions, vec!["请确认验收范围"]);
        let inputs = runner.inputs();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].model, model_id);
        assert_eq!(inputs[0].transcript_prefix, "用户：完成报告\n助手：正在实现");
        assert_eq!(inputs[0].tree_id, tree_id);
        assert!(inputs[0].tree_summary.contains("报告计划"));
        assert!(inputs[0].child_reports.is_empty());
        assert_eq!(inputs[0].tool_count, 1);
        assert_eq!(inputs[0].ranges, vec![[now0, t1]]);
        assert!(inputs[0].work_ms.unwrap_or(0) > 0);
        let reports = service.list_reports(&conv).unwrap();
        assert_eq!(pending_action(&reports), Some((report.id.clone(), "请确认验收范围".to_owned())));
        // 全部失败：写 failure 记录并提示。
        let t2 = t1 + 16 * MINUTE_MS;
        clock.set(t2);
        service.note_activity(
            &conv,
            ActivityInput { running: true, tool_count: 2, ranges: vec![[t1, t2]], open: false },
        );
        let failing =
            FakeRunner::new(vec![Ok("bad".into()), Ok("still bad".into())]).with_model_id(model_id.clone());
        let outcome =
            service.generate_due_reports(&conv, t2, Some(&failing), None, Some(&transcript_provider));
        assert_eq!(failing.calls(), 2);
        assert!(outcome.failure.as_deref().unwrap().contains("格式无效"));
        let view = service.view(&conv).unwrap();
        assert!(view.error.as_deref().unwrap().starts_with("最近一次报告生成失败："));
        // 无模型跳过并 notice（使用一个新的无模型服务 + 新对话）。
        let (_store2, conv2, service2, clock2, _sink2, _settings2) = setup();
        let n0 = clock2.now_ms();
        service2.start_tree(&conv2, "无模型", None).unwrap();
        let n1 = n0 + 16 * MINUTE_MS;
        clock2.set(n1);
        service2.note_activity(
            &conv2,
            ActivityInput { running: true, tool_count: 1, ranges: vec![[n0, n1]], open: false },
        );
        let outcome = service2.generate_due_reports(&conv2, n1, None, None, None);
        assert_eq!(outcome.skipped, Some(ReportSkip::NoModel));
        assert!(service2.view(&conv2).unwrap().error.unwrap().contains("模型"));
        // 无活动生成 no-activity，且不参与待操作。
        let (_store3, conv3, service3, clock3, _sink3, settings3) = setup();
        let m0 = clock3.now_ms();
        service3.start_tree(&conv3, "空闲", None).unwrap();
        let m1 = m0 + 16 * MINUTE_MS;
        clock3.set(m1);
        let outcome = service3.generate_due_reports(&conv3, m1, None, None, None);
        assert_eq!(outcome.reports.len(), 1);
        assert_eq!(outcome.reports[0].source, ReportSource::NoActivity);
        assert!(outcome.reports[0].summary.user_actions.is_empty());
        assert_eq!(pending_action(&service3.list_reports(&conv3).unwrap()), None);
        // 事务写入成功会清理旧失败记录。
        assert!(service3.view(&conv3).unwrap().error.is_none());
        // 1h 汇总：两个 15m 报告后生成 level 1。
        clock3.set(m1 + 45 * MINUTE_MS);
        service3.note_activity(
            &conv3,
            ActivityInput {
                running: true,
                tool_count: 1,
                ranges: vec![[m1 + 10 * MINUTE_MS, m1 + 30 * MINUTE_MS]],
                open: false,
            },
        );
        let model3 = configure_summary_model(&settings3);
        let transcript3 = StaticTranscriptProvider::new("用户：继续周期报告\n助手：汇总进展");
        let roll_runner = FakeRunner::new(vec![
            Ok(r#"{"progress":["周期进展一"],"uncertainties":[],"userActions":[]}"#.into()),
            Ok(r#"{"progress":["汇总进展"],"uncertainties":["还有不确定"],"userActions":[]}"#.into()),
        ])
        .with_model_id(model3.clone());
        let outcome = service3.generate_due_reports(
            &conv3,
            m1 + 45 * MINUTE_MS,
            Some(&roll_runner),
            None,
            Some(&transcript3),
        );
        assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
        assert!(outcome.reports.iter().any(|report| report.level == 1));
        let reports = service3.list_reports(&conv3).unwrap();
        let rollup = reports.iter().find(|report| report.level == 1).unwrap();
        assert!(!rollup.children.is_empty());
        let roll_inputs = roll_runner.inputs();
        assert_eq!(roll_inputs.len(), 2);
        let roll_input = roll_inputs.iter().find(|input| input.level == 1).unwrap();
        assert_eq!(roll_input.model, model3);
        assert!(roll_input.transcript_prefix.contains("继续周期报告"));
        assert!(roll_input.tree_summary.contains("空闲"));
        assert!(!roll_input.child_reports.is_empty());
        assert!(roll_input.child_reports.iter().any(|child| child["summary"]["progress"].is_array()));
        assert!(!transcript3.calls().is_empty());
        let _ = (store, settings, tree_id);
    }

    #[test]
    fn reports_gate_on_resolved_model_and_require_transcript_provider() {
        let (store, conv, service, clock, _sink, settings) = setup();
        let t0 = clock.now_ms();
        let tree_id = service.start_tree(&conv, "模型门禁", None).unwrap().active_tree_id.unwrap();
        let t1 = t0 + 16 * MINUTE_MS;
        clock.set(t1);
        service.note_activity(
            &conv,
            ActivityInput { running: true, tool_count: 1, ranges: vec![[t0, t1]], open: false },
        );
        let valid = r#"{"progress":["完成"],"uncertainties":[],"userActions":[]}"#;
        let transcript = StaticTranscriptProvider::new("主会话：请完成任务");

        // settings 无模型 + Some(runner)：不调用 runner、不写报告，skip NoModel 并提示模型。
        let runner = FakeRunner::new(vec![Ok(valid.into())]).with_model_id("fake-model");
        let outcome = service.generate_due_reports(&conv, t1, Some(&runner), None, Some(&transcript));
        assert_eq!(outcome.skipped, Some(ReportSkip::NoModel));
        assert!(outcome.failure.is_none());
        assert_eq!(runner.calls(), 0);
        assert_eq!(transcript.calls().len(), 0);
        assert!(outcome.reports.is_empty());
        assert!(service.list_reports(&conv).unwrap().is_empty());
        let error = service.view(&conv).unwrap().error.unwrap();
        assert!(error.contains("模型"), "{error}");

        // 配置模型后：runner 声明的模型与解析结果不一致 -> 记录 failure，不调用 runner。
        let model_id = configure_summary_model(&settings);
        let mismatch = FakeRunner::new(vec![Ok(valid.into())]).with_model_id("other-model");
        let outcome = service.generate_due_reports(&conv, t1, Some(&mismatch), None, Some(&transcript));
        assert_eq!(mismatch.calls(), 0);
        assert!(outcome.failure.as_deref().unwrap_or_default().contains("不一致"));
        assert!(outcome.reports.is_empty());
        assert!(service.view(&conv).unwrap().error.unwrap_or_default().contains("不一致"));

        // 有模型 + 匹配 runner + 主会话片段：输入带 model/transcript/tree_summary。
        let runner = FakeRunner::new(vec![Ok(valid.into())]).with_model_id(model_id.clone());
        let outcome = service.generate_due_reports(&conv, t1, Some(&runner), None, Some(&transcript));
        assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
        assert_eq!(runner.calls(), 1);
        assert_eq!(outcome.reports.len(), 1);
        let input = &runner.inputs()[0];
        assert_eq!(input.model, model_id);
        assert_eq!(input.tree_id, tree_id);
        assert_eq!(input.transcript_prefix, "主会话：请完成任务");
        assert!(input.tree_summary.contains("模型门禁"));
        assert!(input.child_reports.is_empty());
        assert_eq!(transcript.calls().len(), 1);
        assert!(service.view(&conv).unwrap().error.is_none());

        // 有模型但 runner 缺失：skip NoModel 提示运行器，不写报告。
        let (_s4, conv4, service4, clock4, _sink4, settings4) = setup();
        let m0 = clock4.now_ms();
        configure_summary_model(&settings4);
        service4.start_tree(&conv4, "无运行器", None).unwrap();
        let m1 = m0 + 16 * MINUTE_MS;
        clock4.set(m1);
        service4.note_activity(
            &conv4,
            ActivityInput { running: true, tool_count: 1, ranges: vec![[m0, m1]], open: false },
        );
        let outcome = service4.generate_due_reports(
            &conv4,
            m1,
            None,
            None,
            Some(&StaticTranscriptProvider::new("片段")),
        );
        assert_eq!(outcome.skipped, Some(ReportSkip::NoModel));
        assert!(outcome.reports.is_empty());
        assert!(service4.view(&conv4).unwrap().error.unwrap_or_default().contains("运行器"));

        // 有模型但未接主会话片段提供者 / 片段为空：失败提示，不调用 runner。
        for (index, provider) in [None, Some(empty_transcript_provider())].into_iter().enumerate() {
            let (_s, conv_missing, service_missing, clock_missing, _sink_m, settings_m) = setup();
            let start = clock_missing.now_ms();
            configure_summary_model(&settings_m);
            service_missing.start_tree(&conv_missing, "缺少片段", None).unwrap();
            let end = start + 16 * MINUTE_MS;
            clock_missing.set(end);
            service_missing.note_activity(
                &conv_missing,
                ActivityInput { running: true, tool_count: 1, ranges: vec![[start, end]], open: false },
            );
            let runner = FakeRunner::new(vec![Ok(valid.into())]);
            let provider_ref: Option<&dyn TranscriptProvider> =
                provider.as_ref().map(|provider| provider as &dyn TranscriptProvider);
            let outcome =
                service_missing.generate_due_reports(&conv_missing, end, Some(&runner), None, provider_ref);
            assert_eq!(runner.calls(), 0, "case {index}");
            assert!(outcome.reports.is_empty(), "case {index}");
            assert!(outcome.failure.as_deref().unwrap_or_default().contains("主会话片段"), "case {index}");
            assert!(
                service_missing.view(&conv_missing).unwrap().error.unwrap_or_default().contains("主会话片段"),
                "case {index}"
            );
        }
        let _ = store;
    }

    #[test]
    fn reports_activity_watermark_goes_idle_and_counts_task_updates() {
        let (_store, conv, service, clock, _sink, settings) = setup();
        let model_id = configure_summary_model(&settings);
        let transcript = StaticTranscriptProvider::new("用户：实现时间线\n助手：开始执行");
        let m0 = clock.now_ms();
        let view = service.start_tree(&conv, "活动水位", None).unwrap();
        let tree_id = view.active_tree_id.unwrap();
        let mut a = new_task("a", None, "持续任务");
        a.status = Some(TaskTimelineStatus::Active);
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: Some(tree_id.clone()),
                    create: vec![a],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        let t1 = m0 + 16 * MINUTE_MS;
        clock.set(t1);
        let active = ActivityInput { running: true, tool_count: 1, ranges: vec![[m0, t1]], open: false };
        service.note_activity(&conv, active.clone());
        let first = FakeRunner::new(vec![Ok(
            r#"{"progress":["已开始"],"uncertainties":[],"userActions":["请确认方向"]}"#.into(),
        )])
        .with_model_id(model_id.clone());
        let out1 = service.generate_due_reports(&conv, t1, Some(&first), None, Some(&transcript));
        assert!(out1.failure.is_none(), "{:?}", out1.failure);
        assert_eq!(first.calls(), 1);
        assert_eq!(out1.reports.len(), 1);
        assert_eq!(out1.reports[0].source, ReportSource::Model);
        assert_eq!(out1.reports[0].tool_count, 1);
        assert_eq!(out1.reports[0].covered, 1);

        // 下一周期：tool_count 不变、ranges 不重叠（仍是旧窗口）、无任务更新 -> no-activity，runner 不调用。
        let t2 = t1 + 16 * MINUTE_MS;
        clock.set(t2);
        service.note_activity(&conv, active.clone());
        let second = FakeRunner::new(vec![Ok("不应被调用".into())]).with_model_id(model_id.clone());
        let out2 = service.generate_due_reports(&conv, t2, Some(&second), None, Some(&transcript));
        assert!(out2.failure.is_none(), "{:?}", out2.failure);
        assert_eq!(second.calls(), 0, "无新活动不得调用模型");
        assert_eq!(out2.reports.len(), 1);
        assert_eq!(out2.reports[0].source, ReportSource::NoActivity);
        assert_eq!(out2.reports[0].tool_count, 0);
        assert_eq!(out2.reports[0].covered, 1);
        let reports = service.list_reports(&conv).unwrap();
        assert_eq!(pending_action(&reports), Some((out1.reports[0].id.clone(), "请确认方向".to_owned())));

        // 仅 patch 任务（无新工具调用、无新 range）：任务更新构成活动并调用模型。
        let t3 = t2 + 16 * MINUTE_MS;
        clock.set(t3);
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: Some(tree_id.clone()),
                    create: vec![],
                    patches: vec![TimelineTaskPatch {
                        id: "a".to_owned(),
                        done: Some([1, 2]),
                        note: Some("仅任务更新，没有新的工具调用".to_owned()),
                        ..Default::default()
                    }],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        service.note_activity(&conv, active.clone());
        let third = FakeRunner::new(vec![Ok(
            r#"{"progress":["任务被推进"],"uncertainties":[],"userActions":[]}"#.into(),
        )])
        .with_model_id(model_id.clone());
        let out3 = service.generate_due_reports(&conv, t3, Some(&third), None, Some(&transcript));
        assert!(out3.failure.is_none(), "{:?}", out3.failure);
        assert_eq!(third.calls(), 1, "仅任务更新应视为活动");
        assert_eq!(out3.reports.len(), 1);
        assert_eq!(out3.reports[0].source, ReportSource::Model);
        assert_eq!(out3.reports[0].tool_count, 0);
        assert_eq!(out3.reports[0].covered, 1);
        let third_input = &third.inputs()[0];
        assert_eq!(third_input.tool_count, 0);
        assert!(third_input.ranges.is_empty(), "旧活动区间不得重叠计入");
        assert_eq!(third_input.work_ms, Some(0));
    }

    #[test]
    fn add_report_prunes_with_scheduler_limits() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        let scheduler = ReportScheduler { max_reports: 2, ..Default::default() };
        let service = service.with_scheduler(scheduler);
        let tree_id = service.start_tree(&conv, "裁剪计划", None).unwrap().active_tree_id.unwrap();
        let now = service.now_ms();
        let day = 24 * 60 * 60 * 1000i64;
        let make = |id: &str, end: i64| TimelineReport {
            id: id.to_owned(),
            conversation_id: conv.clone(),
            tree_id: tree_id.clone(),
            level: 0,
            start_ms: end - MINUTE_MS,
            end_ms: end,
            created_at: end,
            policy: String::new(),
            children: Vec::new(),
            source: ReportSource::Model,
            tool_count: 1,
            covered: 1,
            context_seq: 1,
            work_ms: Some(MINUTE_MS),
            ranges: Some(vec![[end - MINUTE_MS, end]]),
            summary: ReportSummary { progress: vec!["进展".to_owned()], ..Default::default() },
        };
        service.add_report(make("r-old", now - 8 * day)).unwrap();
        service.add_report(make("r1", now - 3_000)).unwrap();
        service.add_report(make("r2", now - 2_000)).unwrap();
        service.add_report(make("r3", now - 1_000)).unwrap();
        let reports = service.list_reports(&conv).unwrap();
        let ids: Vec<&str> = reports.iter().map(|report| report.id.as_str()).collect();
        assert_eq!(ids, vec!["r2", "r3"], "add_report 应按调度器 max_reports/retention 裁剪");
    }

    #[test]
    fn rollup_without_model_skips_with_notice_and_does_not_call_runner() {
        let (_store, conv, service, clock, _sink, settings) = setup();
        let model_id = configure_summary_model(&settings);
        let transcript = StaticTranscriptProvider::new("用户：请汇总本轮工作");
        let m0 = clock.now_ms();
        service.start_tree(&conv, "汇总门禁", None).unwrap();
        let t1 = m0 + 16 * MINUTE_MS;
        clock.set(t1);
        let active = ActivityInput { running: true, tool_count: 1, ranges: vec![[m0, t1]], open: false };
        service.note_activity(&conv, active.clone());
        let first = FakeRunner::new(vec![Ok(
            r#"{"progress":["第一周期"],"uncertainties":[],"userActions":[]}"#.into(),
        )])
        .with_model_id(model_id);
        let outcome = service.generate_due_reports(&conv, t1, Some(&first), None, Some(&transcript));
        assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
        assert_eq!(outcome.reports.len(), 1);
        assert_eq!(outcome.reports[0].source, ReportSource::Model);
        // 模型设置被清除；后续空闲周期产生 no-activity 基础报告，60 分钟汇总到期时需要模型。
        settings.set_timeline_summary_default_model(None).unwrap();
        let mut rollup_outcome = None;
        for step in 1..=3 {
            let t = t1 + step * 16 * MINUTE_MS;
            clock.set(t);
            service.note_activity(&conv, active.clone());
            let runner = FakeRunner::new(vec![Ok(
                r#"{"progress":["不应调用"],"uncertainties":[],"userActions":[]}"#.into(),
            )]);
            let outcome = service.generate_due_reports(&conv, t, Some(&runner), None, Some(&transcript));
            assert_eq!(runner.calls(), 0, "无模型不得调用 runner（step {step}）");
            assert!(outcome.failure.is_none(), "无模型是跳过不是失败：{:?}", outcome.failure);
            if step == 3 {
                assert_eq!(outcome.skipped, Some(ReportSkip::NoModel));
                assert!(outcome.reports.iter().all(|report| report.level == 0));
                assert!(outcome.reports.iter().any(|report| report.source == ReportSource::NoActivity));
                rollup_outcome = Some(outcome);
            } else {
                assert!(outcome.skipped.is_none(), "step {step} 不应到汇总周期");
            }
        }
        assert!(rollup_outcome.is_some());
        let reports = service.list_reports(&conv).unwrap();
        assert!(reports.iter().all(|report| report.level == 0), "无模型时不得生成汇总报告");
        assert!(service.view(&conv).unwrap().error.unwrap_or_default().contains("模型"));
    }

    #[test]
    fn model_resolution_falls_back_to_global_default() {
        let (_store, _conv, service, _clock, _sink, settings) = setup();
        assert_eq!(service.resolve_summary_model(None), None);
        let provider = settings
            .create_provider(ProviderInput::new(
                "本地测试",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .unwrap();
        let model1 =
            settings.create_model(&provider.id, ModelInput::new("全局", "m1", 128_000, 4096)).unwrap();
        settings.set_global_default_model(Some(&model1.id)).unwrap();
        assert_eq!(service.resolve_summary_model(None), Some(model1.id.clone()));
        let model2 =
            settings.create_model(&provider.id, ModelInput::new("时间线", "m2", 128_000, 4096)).unwrap();
        settings.set_timeline_summary_default_model(Some(&model2.id)).unwrap();
        assert_eq!(service.resolve_summary_model(None), Some(model2.id.clone()));
        // 清除时间线专用模型后回退全局默认。
        settings.set_timeline_summary_default_model(None).unwrap();
        assert_eq!(service.resolve_summary_model(None), Some(model1.id.clone()));
    }

    #[test]
    fn guidance_state_reports_unfinished_top_level_priorities_and_open_annotations() {
        let (_store, conv, service, _clock, _sink, _settings) = setup();
        assert_eq!(guidance_state(&TimelineView::default()), "");
        assert_eq!(guidance_state_for(&service, &conv).unwrap(), "");

        let view = service.start_tree(&conv, "发布计划", Some("交付 1.0")).unwrap();
        let tree_id = view.active_tree_id.unwrap();
        let mut group = new_task("g", None, "发布");
        group.description = Some("一组交付".to_owned());
        let mut a = new_task("a", Some("g"), "写文档");
        a.status = Some(TaskTimelineStatus::Active);
        let mut b = new_task("b", Some("g"), "验收");
        b.status = Some(TaskTimelineStatus::Pending);
        let mut d = new_task("d", Some("g"), "准备");
        d.status = Some(TaskTimelineStatus::Done);
        d.done = Some([1, 1]);
        let mut c = new_task("c", None, "收尾");
        c.status = Some(TaskTimelineStatus::Pending);
        service
            .patch_tasks(
                &conv,
                TimelinePatchInput {
                    tree: None,
                    create: vec![group, a, b, d, c],
                    patches: vec![],
                    source_from_checkpoint: false,
                },
            )
            .unwrap();
        service.set_priority(&conv, &tree_id, "g", Some(TaskPriority::P1)).unwrap();
        service.set_priority(&conv, &tree_id, "b", Some(TaskPriority::P0)).unwrap();
        service.set_priority(&conv, &tree_id, "c", Some(TaskPriority::P2)).unwrap();

        let tree_annotation = service
            .add_annotation(&conv, AnnotationTarget::Tree { tree: tree_id.clone() }, "请检查发布范围")
            .unwrap();
        let control = service
            .request_control(
                &conv,
                AnnotationTarget::Task { tree: tree_id.clone(), task: "a".to_owned() },
                ControlAction::Pause,
                "先暂停写文档，等我确认",
            )
            .unwrap();
        service.reply(&conv, &tree_annotation.id, "已核对发布范围").unwrap();

        let text = guidance_state_for(&service, &conv).unwrap();
        assert!(text.starts_with("当前任务时间线计划（回合开始状态，不是新请求）："));
        assert!(text.ends_with(GUIDANCE_STATE_OPEN_DISCUSSIONS));
        let json_start = text.find('{').unwrap();
        let json_end = text.rfind('}').unwrap();
        let payload: Value = serde_json::from_str(&text[json_start..=json_end]).unwrap();
        assert_eq!(payload["selectedTree"], json!(tree_id));
        let tree = &payload["trees"][0];
        assert_eq!(tree["id"], json!(tree_id));
        assert_eq!(tree["status"], json!("active"));
        assert_eq!(tree["unfinished"], json!(3));
        // 祖先组 g 单独列出；未完成叶子按有效优先级排序（b P0、a 继承 P1、c P2），已完成叶子 d 不列出。
        let groups = tree["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["id"], json!("g"));
        let tasks = tree["tasks"].as_array().unwrap();
        let ids: Vec<&str> = tasks.iter().map(|task| task["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["b", "a", "c"]);
        assert_eq!(tasks[0]["parent"], json!("g"));
        assert_eq!(tasks[0]["priority"], json!("P0"));
        assert_eq!(tasks[1]["priority"], json!("P1"));
        assert_eq!(tasks[2]["priority"], json!("P2"));
        // 有效优先级队列：b 的 P0 覆盖组的 P1；a 继承 g 的 P1。
        let priorities = payload["priorities"].as_array().unwrap();
        let order: Vec<&str> = priorities.iter().map(|item| item["task"].as_str().unwrap()).collect();
        assert_eq!(order, vec!["b", "a", "c"]);
        assert_eq!(priorities[0]["priority"], json!("P0"));
        assert_eq!(priorities[1]["priority"], json!("P1"));
        assert_eq!(priorities[2]["priority"], json!("P2"));
        // 已回复的普通讨论关闭；尚未落实的暂停请求仍开放。
        let open = payload["openAnnotations"].as_array().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["id"], json!(control.id));
        assert_eq!(open[0]["requestedAction"], json!("pause"));
        assert_eq!(open[0]["target"]["kind"], json!("task"));
        assert_eq!(open[0]["target"]["task"], json!("a"));
    }

    #[test]
    fn maintenance_tracker_reminds_after_24_stale_iterations_and_resets_on_success() {
        let mut tracker = TimelineMaintenanceTracker::default();
        assert_eq!(tracker.threshold(), 24);
        assert_eq!(tracker.stale_iterations(), 0);
        assert!(tracker.reminder().is_none());
        for step in 0..23 {
            assert!(tracker.record_iteration(1, step));
        }
        assert_eq!(tracker.stale_iterations(), 23);
        assert!(!tracker.should_remind());
        // 同一迭代重复通知不重复计数。
        assert!(!tracker.record_iteration(1, 22));
        assert_eq!(tracker.stale_iterations(), 23);
        assert!(tracker.record_iteration(1, 23));
        assert_eq!(tracker.stale_iterations(), 24);
        assert!(tracker.should_remind());
        assert_eq!(tracker.reminder(), Some(GUIDANCE_MAINTENANCE));
        // 失败的工具调用与其它工具不清零。
        tracker.record_tool_result("timeline_tasks", true);
        tracker.record_tool_result("timeline_read", false);
        assert_eq!(tracker.stale_iterations(), 24);
        // 成功的 timeline_tasks 清零。
        tracker.record_tool_result("timeline_tasks", false);
        assert_eq!(tracker.stale_iterations(), 0);
        assert!(tracker.reminder().is_none());
        // 新一轮从 0 重新计数。
        for step in 0..24 {
            tracker.record_iteration(2, step);
        }
        assert!(tracker.should_remind());
        assert!(tracker.record_iteration(3, 0));
        assert_eq!(tracker.stale_iterations(), 1);
        tracker.reset();
        assert_eq!(tracker.stale_iterations(), 0);
        let mut custom = TimelineMaintenanceTracker::new(2);
        assert_eq!(custom.threshold(), 2);
        custom.record_iteration(7, 0);
        assert!(custom.reminder().is_none());
        custom.record_iteration(7, 1);
        assert_eq!(custom.reminder(), Some(GUIDANCE_MAINTENANCE));
        assert_eq!(TimelineMaintenanceTracker::new(0).threshold(), 1);
    }
}
