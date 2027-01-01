//! 任务时间线（JA-32，对齐 DSH timeline/todo）：数据模型与纯派生度量。
//!
//! 本模块不访问数据库；持久化与服务在 task_timeline 中。所有时间戳均为 UTC 毫秒。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};
use just_contracts::{ServiceError, ServiceResult};
use serde::{Deserialize, Serialize};

/// 1 分钟毫秒数。
pub const MINUTE_MS: i64 = 60_000;
/// 1 小时毫秒数。
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
/// 每个会话最多的时间线树数量。
pub const MAX_TREES: usize = 30;
/// 单棵树最多的任务数量。
pub const MAX_TASKS: usize = 500;
/// 导入检查点最大 UTF-8 字节数（2 MiB）。
pub const CHECKPOINT_BYTES: usize = 2 * 1024 * 1024;
/// 时间线报告默认基础周期（15 分钟）。
pub const DEFAULT_REPORT_INTERVAL_MS: i64 = 15 * MINUTE_MS;
/// 时间线报告默认汇总因子（15m → 1h → 4h）。
pub const DEFAULT_ROLLUP_FACTORS: [i64; 2] = [4, 4];
/// 报告保留时长（7 天）。
pub const REPORT_RETENTION_MS: i64 = 7 * 24 * HOUR_MS;
/// 单会话最多保留报告数量。
pub const MAX_REPORTS: usize = 50_400;

/// 任务六态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskTimelineStatus {
    /// 尚未开始。
    Pending,
    /// 进行中。
    Active,
    /// 已暂停。
    Paused,
    /// 被依赖阻塞。
    Blocked,
    /// 已完成。
    Done,
    /// 已移出计划。
    Retired,
}

impl TaskTimelineStatus {
    /// 稳定的数据库/JSON 字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Retired => "retired",
        }
    }

    /// 从数据库字符串解析。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "pending" => Ok(Self::Pending),
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "blocked" => Ok(Self::Blocked),
            "done" => Ok(Self::Done),
            "retired" => Ok(Self::Retired),
            other => Err(ServiceError::internal(format!("未知任务状态：{other}"))),
        }
    }

    /// 中文状态名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Pending => "待开始",
            Self::Active => "进行中",
            Self::Paused => "已暂停",
            Self::Blocked => "已阻塞",
            Self::Done => "已完成",
            Self::Retired => "已移除",
        }
    }

    /// 是否未完成。
    pub const fn is_unfinished(self) -> bool {
        matches!(self, Self::Pending | Self::Active | Self::Paused | Self::Blocked)
    }
}

/// 用户指定的优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TaskPriority {
    /// 最高。
    P0,
    /// 高。
    P1,
    /// 普通偏上。
    P2,
    /// 低。
    P3,
}

impl TaskPriority {
    /// 全部优先级（从高到低）。
    pub const ALL: [Self; 4] = [Self::P0, Self::P1, Self::P2, Self::P3];

    /// 字符串形式。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::P0 => "P0",
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
        }
    }

    /// 解析优先级。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "P0" => Ok(Self::P0),
            "P1" => Ok(Self::P1),
            "P2" => Ok(Self::P2),
            "P3" => Ok(Self::P3),
            other => Err(ServiceError::internal(format!("未知优先级：{other}"))),
        }
    }
}

/// 任务组的排序/剩余时间模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimelineMode {
    /// 串行：剩余时间相加。
    #[default]
    Serial,
    /// 并行：剩余时间取最大。
    Parallel,
}

impl TimelineMode {
    /// 字符串形式。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Serial => "serial",
            Self::Parallel => "parallel",
        }
    }

    /// 解析模式。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "serial" => Ok(Self::Serial),
            "parallel" => Ok(Self::Parallel),
            other => Err(ServiceError::internal(format!("未知任务模式：{other}"))),
        }
    }
}

/// 一次历史修订。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRevision {
    /// 当时父任务。
    pub parent: Option<String>,
    /// 当时标题。
    pub title: String,
    /// 当时范围说明。
    #[serde(default)]
    pub description: String,
    /// 当时派生状态。
    pub status: TaskTimelineStatus,
    /// 当时计数。
    pub done: [u32; 2],
    /// 当时重量。
    pub weight: f64,
    /// 当时 note。
    #[serde(default)]
    pub note: String,
    /// 变更后的 details 预览。
    #[serde(default)]
    pub details: String,
    /// 当时优先级。
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    /// 修订时间。
    pub at: i64,
    /// 修订后的派生进度 0..1。
    pub progress: f64,
    /// 修订前派生进度。
    #[serde(default)]
    pub previous_progress: Option<f64>,
}

/// 时间线任务（叶子或组）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineTask {
    /// 树内稳定 id。
    pub id: String,
    /// 父任务 id。
    pub parent: Option<String>,
    /// 标题。
    pub title: String,
    /// 范围说明。
    #[serde(default)]
    pub description: String,
    /// 状态（组状态由叶子派生）。
    pub status: TaskTimelineStatus,
    /// 叶子计数；组通常为 None。
    #[serde(default)]
    pub done: Option<[u32; 2]>,
    /// 相对权重。
    #[serde(default = "default_weight")]
    pub weight: f64,
    /// 显式剩余毫秒。
    #[serde(default)]
    pub remaining_ms: Option<i64>,
    /// serial / parallel。
    #[serde(default)]
    pub mode: TimelineMode,
    /// 简短结果/理由。
    #[serde(default)]
    pub note: String,
    /// 详细说明。
    #[serde(default)]
    pub details: String,
    /// 用户优先级。
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    /// 修订历史。
    #[serde(default)]
    pub history: Vec<TaskRevision>,
    /// 创建时间。
    pub created_at: i64,
    /// 更新时间。
    pub updated_at: i64,
}

fn default_weight() -> f64 {
    1.0
}

impl TimelineTask {
    /// 叶子计数；组或缺省数据为 0/1。
    pub fn done_units(&self) -> [u32; 2] {
        self.done.unwrap_or([0, 1])
    }
}

/// 一棵时间线树。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineTree {
    /// 树 id。
    pub id: String,
    /// 所属对话。
    pub conversation_id: String,
    /// 标题。
    pub title: String,
    /// 说明。
    #[serde(default)]
    pub description: String,
    /// 任务。
    #[serde(default)]
    pub tasks: Vec<TimelineTask>,
    /// 创建时间。
    pub created_at: i64,
    /// 更新时间。
    pub updated_at: i64,
}

/// 讨论、暂停/继续请求所指向的目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AnnotationTarget {
    /// 整棵树。
    Tree {
        /// 树 id。
        tree: String,
    },
    /// 单个任务。
    Task {
        /// 树 id。
        tree: String,
        /// 任务 id。
        task: String,
    },
    /// 一份报告。
    Report {
        /// 报告 id。
        report: String,
    },
}

impl AnnotationTarget {
    /// 目标所属树（报告为 None）。
    pub fn tree_id(&self) -> Option<&str> {
        match self {
            Self::Tree { tree } | Self::Task { tree, .. } => Some(tree),
            Self::Report { .. } => None,
        }
    }
}

/// 暂停/继续动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlAction {
    /// 请求暂停。
    Pause,
    /// 请求继续。
    Resume,
}

impl ControlAction {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }

    /// 解析控制动作。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "pause" => Ok(Self::Pause),
            "resume" => Ok(Self::Resume),
            other => Err(ServiceError::internal(format!("未知控制动作：{other}"))),
        }
    }
}

/// 控制请求的投递状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlDelivery {
    /// 待发送。
    Sending,
    /// 已被接受。
    Accepted,
    /// 状态未知。
    Unknown,
}

impl ControlDelivery {
    /// 字符串形式。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sending => "sending",
            Self::Accepted => "accepted",
            Self::Unknown => "unknown",
        }
    }

    /// 解析投递状态。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "sending" => Ok(Self::Sending),
            "accepted" => Ok(Self::Accepted),
            "unknown" => Ok(Self::Unknown),
            other => Err(ServiceError::internal(format!("未知投递状态：{other}"))),
        }
    }
}

/// 控制请求的最终结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlOutcomeStatus {
    /// 已被模型落实。
    Applied,
    /// 计划已完成。
    Completed,
    /// 目标不可用。
    Unavailable,
    /// 模型已回复但尚未反映到计划。
    Answered,
    /// 被新请求取代。
    Superseded,
}

impl ControlOutcomeStatus {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Completed => "completed",
            Self::Unavailable => "unavailable",
            Self::Answered => "answered",
            Self::Superseded => "superseded",
        }
    }

    /// 解析结果状态。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "applied" => Ok(Self::Applied),
            "completed" => Ok(Self::Completed),
            "unavailable" => Ok(Self::Unavailable),
            "answered" => Ok(Self::Answered),
            "superseded" => Ok(Self::Superseded),
            other => Err(ServiceError::internal(format!("未知控制结果：{other}"))),
        }
    }

    /// 中文结果标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Applied => "已生效",
            Self::Completed => "已完成",
            Self::Unavailable => "不可用",
            Self::Answered => "已回复",
            Self::Superseded => "已被取代",
        }
    }
}

/// 控制结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlOutcome {
    /// 状态。
    pub status: ControlOutcomeStatus,
    /// 发生时间。
    pub at: i64,
}

/// 讨论附带的暂停/继续控制请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationControl {
    /// 请求动作。
    pub action: ControlAction,
    /// 投递状态。
    pub delivery: ControlDelivery,
    /// 最终结果。
    #[serde(default)]
    pub outcome: Option<ControlOutcome>,
}

/// 模型对讨论的回复。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationReply {
    /// 回复正文。
    pub text: String,
    /// 回复时间。
    pub created_at: i64,
}

/// 一条讨论或控制请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    /// 注释 id。
    pub id: String,
    /// 所属对话。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conversation_id: String,
    /// 目标。
    pub target: AnnotationTarget,
    /// 正文。
    pub text: String,
    /// 创建时间。
    pub created_at: i64,
    /// 回复。
    #[serde(default)]
    pub reply: Option<AnnotationReply>,
    /// 控制请求。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<AnnotationControl>,
}

/// 报告摘要来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportSource {
    /// 模型生成。
    Model,
    /// 本周期无活动。
    NoActivity,
}

impl ReportSource {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::NoActivity => "no-activity",
        }
    }

    /// 解析来源。
    pub fn parse(raw: &str) -> ServiceResult<Self> {
        match raw {
            "model" => Ok(Self::Model),
            "no-activity" => Ok(Self::NoActivity),
            other => Err(ServiceError::internal(format!("未知报告来源：{other}"))),
        }
    }
}

/// 报告结构化摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    /// 进度要点（1–4 条）。
    pub progress: Vec<String>,
    /// 不确定项（≤2 条）。
    #[serde(default)]
    pub uncertainties: Vec<String>,
    /// 待用户操作事项（≤2 条）。
    #[serde(default)]
    pub user_actions: Vec<String>,
}

/// 一条周期报告。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineReport {
    /// 报告 id。
    pub id: String,
    /// 所属对话。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conversation_id: String,
    /// 关联树 id。
    pub tree_id: String,
    /// 层级（0=15m，1=1h，2=4h）。
    pub level: u32,
    /// 覆盖起点。
    #[serde(rename = "start")]
    pub start_ms: i64,
    /// 覆盖终点。
    #[serde(rename = "end")]
    pub end_ms: i64,
    /// 生成时间。
    pub created_at: i64,
    /// 周期策略。
    pub policy: String,
    /// 子报告 id。
    #[serde(default)]
    pub children: Vec<String>,
    /// 来源。
    pub source: ReportSource,
    /// 覆盖的工具调用次数。
    pub tool_count: u64,
    /// 已覆盖水印。
    pub covered: u64,
    /// 上下文序号。
    #[serde(default)]
    pub context_seq: u64,
    /// 有效工作时长。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ms: Option<i64>,
    /// 活动区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranges: Option<Vec<[i64; 2]>>,
    /// 摘要。
    pub summary: ReportSummary,
}

/// 会话时间线的完整只读视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimelineView {
    /// 当前选中的树 id。
    pub active_tree_id: Option<String>,
    /// 全部树。
    pub trees: Vec<TimelineTree>,
    /// 全部讨论。
    pub annotations: Vec<Annotation>,
    /// 全部报告（升序）。
    pub reports: Vec<TimelineReport>,
    /// 最近一次报告失败等错误提示。
    pub error: Option<String>,
}

impl TimelineView {
    /// 当前选中的树。
    pub fn active_tree(&self) -> Option<&TimelineTree> {
        self.active_tree_id.as_deref().and_then(|id| self.trees.iter().find(|tree| tree.id == id))
    }
}

/// 分段进度中单个状态的部分。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProgressPart {
    /// 加权占比。
    pub fraction: f64,
    /// 叶子数量。
    pub leaves: u32,
    /// 叶子标题（最多 6 个）。
    pub titles: Vec<String>,
}

/// 四段进度拆分（done/active/pending/blocked；paused 并入 pending）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProgressParts {
    /// 已完成。
    pub done: ProgressPart,
    /// 进行中。
    pub active: ProgressPart,
    /// 待开始（含暂停）。
    pub pending: ProgressPart,
    /// 已阻塞。
    pub blocked: ProgressPart,
}

/// 派生度量。
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    /// 0..1 进度。
    pub progress: f64,
    /// 剩余毫秒；任一子项未知则 None。
    pub remaining_ms: Option<i64>,
    /// 派生状态。
    pub status: TaskTimelineStatus,
    /// 进度分段。
    pub parts: ProgressParts,
}

/// 度量映射的键：None 为虚拟根，Some(id) 为任务 id。
pub type MeasureMap = HashMap<Option<String>, Measure>;

fn empty_parts() -> ProgressParts {
    ProgressParts::default()
}

/// 计算每个任务与虚拟根的派生状态、权重进度、剩余时间与分段占比。
pub fn measure_tasks(tasks: &[TimelineTask]) -> MeasureMap {
    let mut children: HashMap<Option<&str>, Vec<&TimelineTask>> = HashMap::new();
    for task in tasks.iter().filter(|task| task.status != TaskTimelineStatus::Retired) {
        children.entry(task.parent.as_deref()).or_default().push(task);
    }
    let mut result = MeasureMap::new();

    fn visit(
        id: Option<&str>,
        mode: TimelineMode,
        children: &HashMap<Option<&str>, Vec<&TimelineTask>>,
        result: &mut MeasureMap,
        visiting: &mut HashSet<String>,
    ) -> Option<Measure> {
        let rows = children.get(&id)?;
        if let Some(key) = id {
            if !visiting.insert(key.to_owned()) {
                return None;
            }
        }
        let mut values: Vec<(&TimelineTask, Measure)> = Vec::with_capacity(rows.len());
        for task in rows {
            let value = match visit(Some(task.id.as_str()), task.mode, children, result, visiting) {
                Some(child_measure) => child_measure,
                None => {
                    let done = task.done_units();
                    let total = done[1].max(1);
                    let progress = if task.status == TaskTimelineStatus::Done {
                        1.0
                    } else {
                        (f64::from(done[0]) / f64::from(total)).clamp(0.0, 1.0)
                    };
                    let mut parts = empty_parts();
                    parts.done.fraction = progress;
                    if task.status == TaskTimelineStatus::Done {
                        parts.done.leaves = 1;
                        parts.done.titles.push(task.title.clone());
                    } else {
                        let remainder = 1.0 - progress;
                        match task.status {
                            TaskTimelineStatus::Active => {
                                parts.active.fraction = remainder;
                                parts.active.leaves = 1;
                                parts.active.titles.push(task.title.clone());
                            }
                            TaskTimelineStatus::Blocked => {
                                parts.blocked.fraction = remainder;
                                parts.blocked.leaves = 1;
                                parts.blocked.titles.push(task.title.clone());
                            }
                            _ => {
                                parts.pending.fraction = remainder;
                                parts.pending.leaves = 1;
                                parts.pending.titles.push(task.title.clone());
                            }
                        }
                    }
                    Measure {
                        progress,
                        remaining_ms: if task.status == TaskTimelineStatus::Done {
                            Some(0)
                        } else {
                            task.remaining_ms
                        },
                        status: task.status,
                        parts,
                    }
                }
            };
            result.insert(Some(task.id.clone()), value.clone());
            values.push((task, value));
        }
        if let Some(key) = id {
            visiting.remove(key);
        }
        let weights: Vec<f64> = values.iter().map(|(task, _)| task.weight.max(0.000_001)).collect();
        let total_weight: f64 = weights.iter().sum();
        let states: Vec<TaskTimelineStatus> = values.iter().map(|(_, value)| value.status).collect();
        let all_done = states.iter().all(|status| *status == TaskTimelineStatus::Done);
        let has = |status: TaskTimelineStatus| states.contains(&status);
        let status = if all_done {
            TaskTimelineStatus::Done
        } else if has(TaskTimelineStatus::Active) {
            TaskTimelineStatus::Active
        } else if has(TaskTimelineStatus::Blocked) {
            TaskTimelineStatus::Blocked
        } else if has(TaskTimelineStatus::Paused) {
            TaskTimelineStatus::Paused
        } else {
            TaskTimelineStatus::Pending
        };
        let progress = if status == TaskTimelineStatus::Done {
            1.0
        } else {
            let weighted: f64 =
                values.iter().zip(weights.iter()).map(|((_, value), weight)| weight * value.progress).sum();
            if total_weight > 0.0 { (weighted / total_weight).min(0.9999) } else { 0.0 }
        };
        let remaining_ms = if values.iter().any(|(_, value)| value.remaining_ms.is_none()) {
            None
        } else {
            let durations: Vec<i64> = values.iter().filter_map(|(_, value)| value.remaining_ms).collect();
            if mode == TimelineMode::Parallel {
                durations.into_iter().max()
            } else {
                Some(durations.into_iter().fold(0i64, i64::saturating_add))
            }
        };
        let mut parts = empty_parts();
        for ((_, value), weight) in values.iter().zip(weights.iter()) {
            let share = if total_weight > 0.0 { weight / total_weight } else { 0.0 };
            for (target, source) in [
                (&mut parts.done, &value.parts.done),
                (&mut parts.active, &value.parts.active),
                (&mut parts.pending, &value.parts.pending),
                (&mut parts.blocked, &value.parts.blocked),
            ] {
                target.fraction += share * source.fraction;
                target.leaves = target.leaves.saturating_add(source.leaves);
                for title in &source.titles {
                    if target.titles.len() < 6 {
                        target.titles.push(title.clone());
                    }
                }
            }
        }
        parts.done.fraction = progress;
        let rest = parts.active.fraction + parts.pending.fraction + parts.blocked.fraction;
        if rest > 0.0 {
            let scale = (1.0 - progress) / rest;
            parts.active.fraction *= scale;
            parts.pending.fraction *= scale;
            parts.blocked.fraction *= scale;
        } else {
            match status {
                TaskTimelineStatus::Active => parts.active.fraction = 1.0 - progress,
                TaskTimelineStatus::Blocked => parts.blocked.fraction = 1.0 - progress,
                _ => parts.pending.fraction = 1.0 - progress,
            }
        }
        let measure = Measure { progress, remaining_ms, status, parts };
        result.insert(id.map(str::to_owned), measure.clone());
        Some(measure)
    }

    let mut visiting = HashSet::new();
    let _ = visit(None, TimelineMode::Serial, &children, &mut result, &mut visiting);
    result
}

/// 叶任务：非 retired 且没有未 retired 的子任务（保持输入顺序）。
pub fn leaves(tasks: &[TimelineTask]) -> Vec<&TimelineTask> {
    let parents: HashSet<&str> = tasks
        .iter()
        .filter(|task| task.status != TaskTimelineStatus::Retired)
        .filter_map(|task| task.parent.as_deref())
        .collect();
    tasks
        .iter()
        .filter(|task| task.status != TaskTimelineStatus::Retired && !parents.contains(task.id.as_str()))
        .collect()
}

/// 判断任务在未 retired 的树中是否为组。
pub fn is_group(tasks: &[TimelineTask], task_id: &str) -> bool {
    tasks
        .iter()
        .any(|task| task.status != TaskTimelineStatus::Retired && task.parent.as_deref() == Some(task_id))
}

/// 有效优先级：祖先继承，子显式覆盖。
pub fn effective_priority(tasks: &[TimelineTask]) -> HashMap<String, Option<TaskPriority>> {
    let by_id: HashMap<&str, &TimelineTask> = tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let mut out: HashMap<String, Option<TaskPriority>> = HashMap::new();
    fn visit(
        task: &TimelineTask,
        by_id: &HashMap<&str, &TimelineTask>,
        out: &mut HashMap<String, Option<TaskPriority>>,
        active: &mut HashSet<String>,
    ) -> Option<TaskPriority> {
        if let Some(value) = out.get(&task.id) {
            return *value;
        }
        if !active.insert(task.id.clone()) {
            return None;
        }
        let inherited = task
            .parent
            .as_deref()
            .and_then(|parent| by_id.get(parent))
            .and_then(|parent| visit(parent, by_id, out, active));
        let value = task.priority.or(inherited);
        active.remove(&task.id);
        out.insert(task.id.clone(), value);
        value
    }
    for task in tasks {
        let mut active = HashSet::new();
        let _ = visit(task, &by_id, &mut out, &mut active);
    }
    out
}

/// 两位小数进度文本；未完成封顶 99.99，完成显示 100.00。
pub fn format_progress(value: f64) -> String {
    let clamped = value.clamp(0.0, 1.0);
    let mut percent = clamped * 100.0;
    if value < 1.0 {
        percent = percent.min(100.0 - 0.01);
    } else {
        percent = 100.0;
    }
    format!("{percent:.2}")
}

/// 权重/占比文本，最多两位小数并去掉无意义的尾零。
pub fn format_weight(weight: f64) -> String {
    let rounded = (weight * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < f64::EPSILON {
        format!("{}", rounded.round() as i64)
    } else {
        let text = format!("{rounded:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// 报告有效期窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportWindow {
    /// 起点。
    pub start_ms: i64,
    /// 终点。
    pub end_ms: i64,
    /// 是否为真实活动 burst 窗口。
    pub is_burst: bool,
}

/// 报告的活跃窗口：有 ranges 时取最晚结束区间，否则用 start..end。
pub fn report_effective_window(report: &TimelineReport) -> ReportWindow {
    if let Some(ranges) = &report.ranges {
        if !ranges.is_empty() {
            let mut sorted: Vec<[i64; 2]> = ranges.clone();
            sorted.sort_by_key(|range| range[1]);
            if let Some(latest) = sorted.last() {
                if latest[1] >= latest[0] {
                    return ReportWindow { start_ms: latest[0], end_ms: latest[1], is_burst: true };
                }
            }
        }
    }
    ReportWindow { start_ms: report.start_ms, end_ms: report.end_ms, is_burst: false }
}

fn clustered_span(stamps: &mut [i64]) -> i64 {
    if stamps.len() < 2 {
        return 0;
    }
    stamps.sort_unstable();
    let mut total = 0i64;
    let mut burst_start = stamps[0];
    let mut burst_end = stamps[0];
    for &ts in stamps.iter().skip(1) {
        if ts.saturating_sub(burst_end) <= 20 * MINUTE_MS {
            burst_end = ts;
        } else {
            total = total.saturating_add((burst_end - burst_start).max(0));
            burst_start = ts;
            burst_end = ts;
        }
    }
    total.saturating_add((burst_end - burst_start).max(0))
}

fn report_roots(reports: &[TimelineReport]) -> Vec<&TimelineReport> {
    let ids: HashSet<&str> = reports.iter().map(|report| report.id.as_str()).collect();
    let mut child_ids: HashSet<&str> = HashSet::new();
    for report in reports {
        for child in &report.children {
            if child != &report.id && ids.contains(child.as_str()) {
                child_ids.insert(child.as_str());
            }
        }
    }
    let mut roots: Vec<&TimelineReport> =
        reports.iter().filter(|report| !child_ids.contains(report.id.as_str())).collect();
    roots.sort_by_key(|report| report.end_ms);
    roots
}

/// 计算计划的有效工作时长：报告 workMs/ranges + 20 分钟聚簇后的任务时间戳。
pub fn compute_active_work_ms(
    tree: &TimelineTree,
    reports: &[TimelineReport],
    working: bool,
    now: i64,
) -> Option<i64> {
    let relevant: Vec<TimelineReport> = reports
        .iter()
        .filter(|report| report.tree_id == tree.id)
        .filter(|report| report.source != ReportSource::NoActivity)
        .filter(|report| report_effective_window(report).end_ms >= tree.created_at.saturating_sub(MINUTE_MS))
        .cloned()
        .collect();
    if !relevant.is_empty() {
        let roots = report_roots(&relevant);
        let mut report_work = 0i64;
        let mut latest_report_end = 0i64;
        for report in &roots {
            let window = report_effective_window(report);
            latest_report_end = latest_report_end.max(window.end_ms);
            if let Some(work) = report.work_ms.filter(|work| *work > 0) {
                report_work = report_work.saturating_add(work);
            } else if let Some(ranges) = &report.ranges {
                for [from, to] in ranges {
                    report_work = report_work.saturating_add((to - from).max(0));
                }
            }
        }
        if report_work > 0 {
            let mut post_stamps = Vec::new();
            for task in tree.tasks.iter().filter(|task| task.status != TaskTimelineStatus::Retired) {
                if task.updated_at > latest_report_end {
                    post_stamps.push(task.updated_at);
                }
                for revision in &task.history {
                    if revision.at > latest_report_end {
                        post_stamps.push(revision.at);
                    }
                }
            }
            if working && now > latest_report_end && !post_stamps.is_empty() {
                post_stamps.push(now);
            }
            return Some(report_work.saturating_add(clustered_span(&mut post_stamps)));
        }
    }
    let mut stamps = Vec::new();
    if tree.created_at > 0 {
        stamps.push(tree.created_at);
    }
    for task in tree.tasks.iter().filter(|task| task.status != TaskTimelineStatus::Retired) {
        if task.created_at > 0 {
            stamps.push(task.created_at);
        }
        if task.updated_at > 0 {
            stamps.push(task.updated_at);
        }
        for revision in &task.history {
            if revision.at > 0 {
                stamps.push(revision.at);
            }
        }
    }
    if working && now > 0 {
        stamps.push(now);
    }
    let clustered = clustered_span(&mut stamps);
    (clustered > 0).then_some(clustered)
}

/// 剩余时间估算来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingBasis {
    /// 任务上显式设置。
    Explicit,
    /// 按有效工作时长反推。
    Active,
    /// 按日历耗时反推。
    Elapsed,
    /// 尚不可估算。
    None,
}

/// 计划时间估算。
#[derive(Debug, Clone, PartialEq)]
pub struct TimingEstimate {
    /// 已用日历耗时。
    pub elapsed_ms: i64,
    /// 有效工作时长。
    pub active_work_ms: Option<i64>,
    /// 预计剩余。
    pub remaining_ms: Option<i64>,
    /// 预计完成时间。
    pub estimated_end_at: Option<i64>,
    /// 预计总耗时。
    pub estimated_total_ms: Option<i64>,
    /// 是否正在运行（整体 active 且对话运行中）。
    pub working: bool,
    /// 是否显示估算。
    pub show_estimate: bool,
    /// 估算基数。
    pub estimate_basis: TimingBasis,
}

/// 估算计划时间（已用、显式/反推剩余、activeWork 聚簇、ETA）。
pub fn estimate_timing(
    tree: &TimelineTree,
    overall: Option<&Measure>,
    running: bool,
    now: i64,
    reports: &[TimelineReport],
) -> TimingEstimate {
    let working = overall.is_some_and(|measure| measure.status == TaskTimelineStatus::Active) && running;
    let show_estimate = overall.is_some_and(|measure| measure.status != TaskTimelineStatus::Done);
    let observed_at = if working {
        now
    } else {
        tree.tasks.iter().map(|task| task.updated_at).fold(tree.created_at, i64::max)
    };
    let elapsed_ms = (observed_at - tree.created_at).max(0);
    let active_work_ms = compute_active_work_ms(tree, reports, working, now);
    let mut remaining_ms = None;
    let mut estimate_basis = TimingBasis::None;
    if let Some(measure) = overall {
        if measure.status == TaskTimelineStatus::Done {
            remaining_ms = Some(0);
        } else if let Some(explicit) = measure.remaining_ms.filter(|value| *value > 0) {
            remaining_ms = Some(explicit);
            estimate_basis = TimingBasis::Explicit;
        } else if measure.progress > 0.0 {
            let use_active =
                active_work_ms.is_some_and(|active| active > 0 && elapsed_ms > active.saturating_mul(3));
            let basis = if use_active { active_work_ms.unwrap_or(elapsed_ms) } else { elapsed_ms };
            if basis > 0 {
                remaining_ms =
                    Some(((basis as f64) * (1.0 - measure.progress) / measure.progress).round() as i64);
                estimate_basis = if use_active { TimingBasis::Active } else { TimingBasis::Elapsed };
            }
        }
    }
    let estimated_end_at =
        if working { remaining_ms.map(|remaining| now.saturating_add(remaining)) } else { None };
    let base_for_total =
        if estimate_basis == TimingBasis::Active { active_work_ms.unwrap_or(elapsed_ms) } else { elapsed_ms };
    let estimated_total_ms = remaining_ms.map(|remaining| base_for_total.saturating_add(remaining));
    TimingEstimate {
        elapsed_ms,
        active_work_ms,
        remaining_ms,
        estimated_end_at,
        estimated_total_ms,
        working,
        show_estimate,
        estimate_basis,
    }
}

/// 毫秒时长格式：<1m、54m、1h 7m、2d 3h。
pub fn format_duration_ms(ms: i64) -> String {
    let minutes = ms.max(0) / MINUTE_MS;
    if minutes < 1 {
        return "<1m".to_owned();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        let rem = minutes % 60;
        return if rem > 0 { format!("{hours}h {rem}m") } else { format!("{hours}h") };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours > 0 { format!("{days}d {rem_hours}h") } else { format!("{days}d") }
}

/// 估算时长：四舍五入到最近分钟，带 ≈。
pub fn format_approx_duration(ms: i64) -> String {
    let rounded_minutes = ((ms.max(0) as f64) / (MINUTE_MS as f64)).round() as i64;
    if rounded_minutes < 1 {
        return "≈<1m".to_owned();
    }
    format!("≈{}", format_duration_ms(rounded_minutes * MINUTE_MS))
}

/// 本地时间 HH:mm。
pub fn format_clock(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".to_owned())
}

/// 本地日历日键 YYYY-MM-DD。
pub fn local_day_key(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "0000-00-00".to_owned())
}

/// 本地日标题：今天 / 昨天 / M 月 D 日 周X。
pub fn day_label(ms: i64, now: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ms).single() else {
        return "未知日期".to_owned();
    };
    let Some(now_dt) = Local.timestamp_millis_opt(now).single() else {
        return format!("{}月{}日", dt.month(), dt.day());
    };
    let date = dt.date_naive();
    let today = now_dt.date_naive();
    if date == today {
        "今天".to_owned()
    } else if Some(date) == today.pred_opt() {
        "昨天".to_owned()
    } else {
        let weekday = match dt.weekday().number_from_monday() {
            1 => "一",
            2 => "二",
            3 => "三",
            4 => "四",
            5 => "五",
            6 => "六",
            _ => "日",
        };
        format!("{}月{}日 周{}", dt.month(), dt.day(), weekday)
    }
}

/// 周期报告层级标签。
pub fn report_level_label(level: u32) -> String {
    match level {
        0 => "15 分钟".to_owned(),
        1 => "1 小时".to_owned(),
        2 => "4 小时".to_owned(),
        other => format!("L{other}"),
    }
}

/// 周期报告短徽标。
pub fn report_level_badge(level: u32) -> String {
    match level {
        0 => "15m".to_owned(),
        1 => "1h".to_owned(),
        2 => "4h".to_owned(),
        other => format!("L{other}"),
    }
}

/// 时间脉络筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChronicleFilter {
    /// 全部（报告 + 未覆盖演进 + 讨论）。
    All,
    /// 仅周期报告。
    Reports,
    /// 仅任务演进。
    Milestones,
    /// 仅讨论。
    Discussions,
}

/// 时间脉络各分类计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChronicleCounts {
    /// 当前 show_no_activity 下「全部」条目数。
    pub all: usize,
    /// 报告数。
    pub reports: usize,
    /// 全部任务演进簇数。
    pub milestones: usize,
    /// 讨论数。
    pub discussions: usize,
}

/// 任务演进事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChronicleMilestoneEvent {
    /// 树 id。
    pub tree_id: String,
    /// 树标题。
    pub tree_title: String,
    /// 任务 id。
    pub task_id: String,
    /// 任务标题。
    pub task_title: String,
    /// 当时状态。
    pub status: TaskTimelineStatus,
    /// 前一个进度。
    pub from_progress: Option<f64>,
    /// 当前进度。
    pub to_progress: f64,
    /// note。
    pub note: String,
    /// 时间。
    pub at: i64,
}

/// 报告中在时间窗口内更新的任务事件。
#[derive(Debug, Clone, PartialEq)]
pub struct CorrelatedTask {
    /// 树 id。
    pub tree_id: String,
    /// 树标题。
    pub tree_title: String,
    /// 任务 id。
    pub task_id: String,
    /// 任务标题。
    pub task_title: String,
    /// 当时状态。
    pub status: TaskTimelineStatus,
    /// 进度变化。
    pub from_progress: Option<f64>,
    /// 当前进度。
    pub to_progress: f64,
    /// 时间。
    pub at: i64,
    /// note。
    pub note: String,
}

/// 时间脉络条目。
#[derive(Debug, Clone, PartialEq)]
pub enum ChronicleEntry {
    /// 周期报告。
    Report {
        /// 条目 id。
        id: String,
        /// 时间（窗口终点）。
        at: i64,
        /// 窗口起点。
        window_start: i64,
        /// 窗口终点。
        window_end: i64,
        /// 是否 burst 窗口。
        is_burst_window: bool,
        /// 报告。
        report: TimelineReport,
        /// 直接子报告。
        child_reports: Vec<TimelineReport>,
        /// 关联任务。
        correlated_tasks: Vec<CorrelatedTask>,
        /// 挂在此报告上的讨论数。
        discussion_count: usize,
        /// 与下一条的休止间隔。
        gap_after_ms: i64,
    },
    /// 任务演进簇。
    Milestone {
        /// 条目 id。
        id: String,
        /// 簇结束时间。
        at: i64,
        /// 簇开始时间。
        start_at: i64,
        /// 事件（最新在前，同任务去重）。
        events: Vec<ChronicleMilestoneEvent>,
        /// 与下一条的休止间隔。
        gap_after_ms: i64,
    },
    /// 讨论/控制请求。
    Discussion {
        /// 条目 id。
        id: String,
        /// 时间（优先取回复时间）。
        at: i64,
        /// 讨论。
        annotation: Annotation,
        /// 与下一条的休止间隔。
        gap_after_ms: i64,
    },
}

impl ChronicleEntry {
    /// 条目 id。
    pub fn id(&self) -> String {
        match self {
            Self::Report { id, .. } | Self::Milestone { id, .. } | Self::Discussion { id, .. } => id.clone(),
        }
    }

    /// 条目时间。
    pub fn at(&self) -> i64 {
        match self {
            Self::Report { at, .. } | Self::Milestone { at, .. } | Self::Discussion { at, .. } => *at,
        }
    }

    /// 条目开始时间。
    pub fn start_at(&self) -> i64 {
        match self {
            Self::Report { window_start, .. } => *window_start,
            Self::Milestone { start_at, .. } => *start_at,
            Self::Discussion { at, .. } => *at,
        }
    }

    /// 与下一条的休止间隔。
    pub fn gap_after_ms(&self) -> i64 {
        match self {
            Self::Report { gap_after_ms, .. }
            | Self::Milestone { gap_after_ms, .. }
            | Self::Discussion { gap_after_ms, .. } => *gap_after_ms,
        }
    }
}

/// 时间脉络模型。
#[derive(Debug, Clone, PartialEq)]
pub struct ChronicleModel {
    /// 条目（最新在前）。
    pub entries: Vec<ChronicleEntry>,
    /// 分类计数。
    pub counts: ChronicleCounts,
}

fn collect_milestone_events(trees: &[TimelineTree]) -> Vec<ChronicleMilestoneEvent> {
    let mut events = Vec::new();
    for tree in trees {
        let parents: HashSet<&str> = tree
            .tasks
            .iter()
            .filter(|task| task.status != TaskTimelineStatus::Retired && task.parent.is_some())
            .filter_map(|task| task.parent.as_deref())
            .collect();
        for task in &tree.tasks {
            if task.status == TaskTimelineStatus::Retired || parents.contains(task.id.as_str()) {
                continue;
            }
            if is_group(&tree.tasks, &task.id) {
                continue;
            }
            if !task.history.is_empty() {
                for revision in &task.history {
                    if revision.at <= 0 {
                        continue;
                    }
                    events.push(ChronicleMilestoneEvent {
                        tree_id: tree.id.clone(),
                        tree_title: tree.title.clone(),
                        task_id: task.id.clone(),
                        task_title: if revision.title.is_empty() {
                            task.title.clone()
                        } else {
                            revision.title.clone()
                        },
                        status: revision.status,
                        from_progress: revision.previous_progress,
                        to_progress: revision.progress,
                        note: revision.note.clone(),
                        at: revision.at,
                    });
                }
            } else if task.updated_at > 0
                && matches!(
                    task.status,
                    TaskTimelineStatus::Done
                        | TaskTimelineStatus::Active
                        | TaskTimelineStatus::Blocked
                        | TaskTimelineStatus::Paused
                )
            {
                let done = task.done_units();
                events.push(ChronicleMilestoneEvent {
                    tree_id: tree.id.clone(),
                    tree_title: tree.title.clone(),
                    task_id: task.id.clone(),
                    task_title: task.title.clone(),
                    status: task.status,
                    from_progress: None,
                    to_progress: if task.status == TaskTimelineStatus::Done {
                        1.0
                    } else {
                        (f64::from(done[0]) / f64::from(done[1].max(1))).clamp(0.0, 1.0)
                    },
                    note: task.note.clone(),
                    at: task.updated_at,
                });
            }
        }
    }
    events.sort_by_key(|event| std::cmp::Reverse(event.at));
    events
}

type MilestoneCluster = (String, i64, i64, Vec<ChronicleMilestoneEvent>);

fn cluster_milestones(events: &[ChronicleMilestoneEvent]) -> Vec<MilestoneCluster> {
    if events.is_empty() {
        return Vec::new();
    }
    let mut sorted = events.to_vec();
    sorted.sort_by_key(|event| event.at);
    let mut clusters: Vec<Vec<ChronicleMilestoneEvent>> = Vec::new();
    for event in sorted {
        let fits = clusters
            .last()
            .and_then(|cluster| cluster.last())
            .is_some_and(|last| event.at.saturating_sub(last.at) <= 5 * MINUTE_MS);
        if fits {
            if let Some(cluster) = clusters.last_mut() {
                cluster.push(event);
            }
        } else {
            clusters.push(vec![event]);
        }
    }
    clusters
        .into_iter()
        .enumerate()
        .map(|(index, cluster)| {
            let start_at = cluster.first().map(|event| event.at).unwrap_or(0);
            let at = cluster.last().map(|event| event.at).unwrap_or(0);
            // 保留输入顺序（树顺序 → 任务顺序），同一任务在同一聚簇只保留最后一次修订并继承最早起点。
            let mut merged: Vec<ChronicleMilestoneEvent> = Vec::new();
            for event in cluster {
                if let Some(previous) = merged
                    .iter_mut()
                    .find(|item| item.tree_id == event.tree_id && item.task_id == event.task_id)
                {
                    let from = previous.from_progress.or(event.from_progress);
                    *previous = event;
                    previous.from_progress = from;
                } else {
                    merged.push(event);
                }
            }
            merged.sort_by_key(|event| std::cmp::Reverse(event.at));
            (format!("milestone:{at}:{index}"), at, start_at, merged)
        })
        .collect()
}

fn correlate_tasks(trees: &[TimelineTree], report: &TimelineReport) -> Vec<CorrelatedTask> {
    let collect = |range_start: i64, range_end: i64| -> Vec<CorrelatedTask> {
        let mut out: Vec<CorrelatedTask> = Vec::new();
        for tree in trees {
            for task in &tree.tasks {
                if task.status == TaskTimelineStatus::Retired {
                    continue;
                }
                let mut in_range: Vec<&TaskRevision> =
                    task.history.iter().filter(|rev| rev.at >= range_start && rev.at <= range_end).collect();
                in_range.sort_by_key(|rev| rev.at);
                if let (Some(earliest), Some(latest)) = (in_range.first(), in_range.last()) {
                    out.push(CorrelatedTask {
                        tree_id: tree.id.clone(),
                        tree_title: tree.title.clone(),
                        task_id: task.id.clone(),
                        task_title: task.title.clone(),
                        status: latest.status,
                        from_progress: earliest.previous_progress,
                        to_progress: latest.progress,
                        at: latest.at,
                        note: if latest.note.is_empty() { task.note.clone() } else { latest.note.clone() },
                    });
                } else if task.updated_at >= range_start && task.updated_at <= range_end {
                    let done = task.done_units();
                    out.push(CorrelatedTask {
                        tree_id: tree.id.clone(),
                        tree_title: tree.title.clone(),
                        task_id: task.id.clone(),
                        task_title: task.title.clone(),
                        status: task.status,
                        from_progress: None,
                        to_progress: if task.status == TaskTimelineStatus::Done {
                            1.0
                        } else {
                            (f64::from(done[0]) / f64::from(done[1].max(1))).clamp(0.0, 1.0)
                        },
                        at: task.updated_at,
                        note: task.note.clone(),
                    });
                }
            }
        }
        out.sort_by_key(|event| std::cmp::Reverse(event.at));
        out
    };
    let window = report_effective_window(report);
    if window.is_burst {
        let matches = collect(window.start_ms - 2 * MINUTE_MS, window.end_ms + 2 * MINUTE_MS);
        if !matches.is_empty() {
            return matches;
        }
    }
    collect(report.start_ms, report.end_ms)
}

/// 构建时间脉络：报告、任务演进（5 分钟聚簇）、讨论；全部筛选时报告 ±2 分钟覆盖去重。
pub fn chronicle_model(
    trees: &[TimelineTree],
    annotations: &[Annotation],
    reports: &[TimelineReport],
    filter: ChronicleFilter,
    show_no_activity: bool,
) -> ChronicleModel {
    let mut discussion_counts: HashMap<&str, usize> = HashMap::new();
    for note in annotations {
        if let AnnotationTarget::Report { report } = &note.target {
            *discussion_counts.entry(report.as_str()).or_default() += 1;
        }
    }
    let mut visible_reports: Vec<TimelineReport> = reports
        .iter()
        .filter(|report| show_no_activity || report.source != ReportSource::NoActivity)
        .cloned()
        .collect();
    visible_reports.sort_by(|a, b| b.end_ms.cmp(&a.end_ms).then_with(|| b.created_at.cmp(&a.created_at)));
    let report_ids: HashMap<&str, &TimelineReport> =
        visible_reports.iter().map(|r| (r.id.as_str(), r)).collect();
    let report_items: Vec<ChronicleEntry> = visible_reports
        .iter()
        .map(|report| {
            let window = report_effective_window(report);
            let child_reports = report
                .children
                .iter()
                .filter_map(|id| report_ids.get(id.as_str()).copied().cloned())
                .collect();
            let correlated_tasks = if report.source == ReportSource::NoActivity {
                Vec::new()
            } else {
                correlate_tasks(trees, report)
            };
            ChronicleEntry::Report {
                id: format!("report:{}", report.id),
                at: window.end_ms,
                window_start: window.start_ms,
                window_end: window.end_ms,
                is_burst_window: window.is_burst,
                report: report.clone(),
                child_reports,
                correlated_tasks,
                discussion_count: discussion_counts.get(report.id.as_str()).copied().unwrap_or(0),
                gap_after_ms: 0,
            }
        })
        .collect();
    let all_events = collect_milestone_events(trees);
    let uncovered_events: Vec<ChronicleMilestoneEvent> = all_events
        .iter()
        .filter(|event| {
            !report_items.iter().any(|entry| match entry {
                ChronicleEntry::Report { report, window_start, window_end, .. } => {
                    report.source != ReportSource::NoActivity
                        && event.at >= window_start.saturating_sub(2 * MINUTE_MS)
                        && event.at <= window_end.saturating_add(2 * MINUTE_MS)
                }
                _ => false,
            })
        })
        .cloned()
        .collect();
    let all_clusters = cluster_milestones(&all_events);
    let uncovered_clusters = cluster_milestones(&uncovered_events);
    let to_milestones = |clusters: Vec<MilestoneCluster>| -> Vec<ChronicleEntry> {
        clusters
            .into_iter()
            .map(|(id, at, start_at, events)| ChronicleEntry::Milestone {
                id,
                at,
                start_at,
                events,
                gap_after_ms: 0,
            })
            .collect()
    };
    let all_milestone_entries = to_milestones(all_clusters.clone());
    let uncovered_milestone_entries = to_milestones(uncovered_clusters);
    let mut discussion_entries: Vec<ChronicleEntry> = annotations
        .iter()
        .map(|annotation| {
            let at = annotation.reply.as_ref().map(|reply| reply.created_at).unwrap_or(annotation.created_at);
            ChronicleEntry::Discussion {
                id: format!("discussion:{}", annotation.id),
                at,
                annotation: annotation.clone(),
                gap_after_ms: 0,
            }
        })
        .collect();
    discussion_entries.sort_by(|a, b| b.at().cmp(&a.at()).then_with(|| a.id().cmp(&b.id())));
    let counts = ChronicleCounts {
        reports: report_items.len(),
        milestones: all_clusters.len(),
        discussions: discussion_entries.len(),
        all: report_items.len() + uncovered_milestone_entries.len() + discussion_entries.len(),
    };
    let mut entries = match filter {
        ChronicleFilter::Reports => report_items,
        ChronicleFilter::Milestones => all_milestone_entries,
        ChronicleFilter::Discussions => discussion_entries,
        ChronicleFilter::All => {
            let mut entries = Vec::new();
            entries.extend(report_items);
            entries.extend(uncovered_milestone_entries);
            entries.extend(discussion_entries);
            entries
        }
    };
    entries.sort_by(|a, b| b.at().cmp(&a.at()).then_with(|| a.id().cmp(&b.id())));
    for index in 0..entries.len() {
        let older_at = entries.get(index + 1).map(ChronicleEntry::at);
        let gap = older_at
            .map(|older| (entries[index].start_at() - older).max(0))
            .filter(|gap| *gap >= 30 * MINUTE_MS)
            .unwrap_or(0);
        match &mut entries[index] {
            ChronicleEntry::Report { gap_after_ms, .. }
            | ChronicleEntry::Milestone { gap_after_ms, .. }
            | ChronicleEntry::Discussion { gap_after_ms, .. } => *gap_after_ms = gap,
        }
    }
    ChronicleModel { entries, counts }
}

/// 从检查点导入的任务项（DSH 检查点子集）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointTask {
    /// 任务 id。
    pub id: String,
    /// 父任务；可选或 null。
    #[serde(default)]
    pub parent: Option<String>,
    /// 标题。
    pub title: String,
    /// 说明。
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
    pub note: Option<String>,
    /// details。
    #[serde(default)]
    pub details: Option<String>,
    /// 优先级。
    #[serde(default)]
    pub priority: Option<TaskPriority>,
    /// 历史。
    #[serde(default)]
    pub history: Option<Vec<TaskRevision>>,
}

/// 检查点里的讨论。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointDiscussion {
    /// 目标任务；缺省为整棵树。
    #[serde(default)]
    pub task: Option<String>,
    /// 正文。
    pub text: String,
    /// 创建时间。
    #[serde(default)]
    pub created_at: Option<i64>,
    /// 回复。
    #[serde(default)]
    pub reply: Option<CheckpointReply>,
}

/// 检查点讨论中的回复。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointReply {
    /// 正文。
    pub text: String,
    /// 时间。
    #[serde(default)]
    pub created_at: Option<i64>,
}

/// .timeline.json（DSH 兼容，format=dsh-timeline-tree，version=1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCheckpoint {
    /// 固定 dsh-timeline-tree。
    pub format: String,
    /// 固定 1。
    pub version: u32,
    /// 标题。
    pub title: String,
    /// 说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 已用时长。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<i64>,
    /// 任务。
    pub tasks: Vec<CheckpointTask>,
    /// 讨论。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discussions: Option<Vec<CheckpointDiscussion>>,
    /// 可选元数据。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Map<String, serde_json::Value>>,
}

/// 检查点预览。
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointPreview {
    /// 标题。
    pub title: String,
    /// 说明。
    pub description: String,
    /// 任务数。
    pub task_count: usize,
    /// 进度 0..1。
    pub progress: f64,
    /// 状态。
    pub status: TaskTimelineStatus,
    /// 活跃叶子数量。
    pub active_leaves: usize,
}

/// 导出结果。
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointExport {
    /// 文件内容。
    pub content: String,
    /// UTF-8 字节数。
    pub byte_len: usize,
    /// 建议文件名。
    pub filename: String,
    /// 用于测试的解析结果。
    pub checkpoint: TimelineCheckpoint,
}

fn validate_text_len(field: &str, value: &str, max_chars: usize, required: bool) -> ServiceResult<()> {
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        return Err(ServiceError::invalid_input(format!("{field} 不能为空")));
    }
    if value.chars().count() > max_chars {
        return Err(ServiceError::invalid_input(format!("{field} 不能超过 {max_chars} 个字符")));
    }
    Ok(())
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

/// 校验检查点任务图并返回归一化任务。
pub fn checkpoint_tasks(checkpoint: &TimelineCheckpoint) -> ServiceResult<Vec<TimelineTask>> {
    if checkpoint.format != "dsh-timeline-tree" {
        return Err(ServiceError::invalid_input("不支持的检查点格式（需要 format=dsh-timeline-tree）"));
    }
    if checkpoint.version != 1 {
        return Err(ServiceError::invalid_input(format!(
            "不支持的检查点版本 {}（仅支持 version=1）",
            checkpoint.version
        )));
    }
    validate_text_len("检查点标题", &checkpoint.title, 120, true)?;
    if let Some(desc) = &checkpoint.description {
        validate_text_len("检查点说明", desc, 320, false)?;
    }
    if checkpoint.tasks.len() > MAX_TASKS {
        return Err(ServiceError::invalid_input(format!("单棵任务树最多 {MAX_TASKS} 个任务")));
    }
    let mut ids = HashSet::new();
    for entry in &checkpoint.tasks {
        let id = validate_task_id("任务 id", &entry.id)?;
        if !ids.insert(id) {
            return Err(ServiceError::invalid_input(format!("任务 id 重复：{}", entry.id)));
        }
        validate_text_len("任务标题", &entry.title, 120, true)?;
    }
    let parent_ids: HashSet<&str> =
        checkpoint.tasks.iter().filter_map(|task| task.parent.as_deref()).collect();
    let mut tasks = Vec::with_capacity(checkpoint.tasks.len());
    for entry in &checkpoint.tasks {
        let done = entry.done.unwrap_or([0, 1]);
        if done[1] == 0 || done[0] > done[1] {
            return Err(ServiceError::invalid_input(format!(
                "任务 {} 的计数无效：{}/{}",
                entry.id, done[0], done[1]
            )));
        }
        let weight = entry.weight.unwrap_or(1.0);
        if !weight.is_finite() || weight <= 0.0 {
            return Err(ServiceError::invalid_input(format!("任务 {} 的权重必须大于 0", entry.id)));
        }
        if let Some(desc) = &entry.description {
            validate_text_len("任务说明", desc, 320, false)?;
        }
        if let Some(note) = &entry.note {
            validate_text_len("任务 note", note, 400, false)?;
        }
        if let Some(details) = &entry.details {
            validate_text_len("任务 details", details, 4000, false)?;
        }
        let status = entry.status.unwrap_or(TaskTimelineStatus::Pending);
        if parent_ids.contains(entry.id.as_str()) && (entry.status.is_some() || entry.done.is_some()) {
            return Err(ServiceError::invalid_input(format!(
                "组 {} 的状态与计数由子任务推导，不能在检查点中直接指定",
                entry.id
            )));
        }
        tasks.push(TimelineTask {
            id: entry.id.trim().to_owned(),
            parent: entry.parent.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned),
            title: entry.title.trim().to_owned(),
            description: entry.description.clone().unwrap_or_default(),
            status,
            done: Some(done),
            weight,
            remaining_ms: None,
            mode: TimelineMode::Serial,
            note: entry.note.clone().unwrap_or_default(),
            details: entry.details.clone().unwrap_or_default(),
            priority: entry.priority,
            history: entry.history.clone().unwrap_or_default(),
            created_at: 0,
            updated_at: 0,
        });
    }
    let by_id: HashMap<String, usize> =
        tasks.iter().enumerate().map(|(idx, task)| (task.id.clone(), idx)).collect();
    for task in &tasks {
        if let Some(parent) = &task.parent {
            if parent == &task.id {
                return Err(ServiceError::invalid_input("任务父子关系不能成环"));
            }
            if !by_id.contains_key(parent) {
                return Err(ServiceError::invalid_input(format!(
                    "任务 {} 的父任务 {parent} 不存在",
                    task.id
                )));
            }
        }
    }
    for task in &tasks {
        let mut seen = HashSet::new();
        let mut cursor = task.parent.as_deref();
        while let Some(parent) = cursor {
            if !seen.insert(parent) {
                return Err(ServiceError::invalid_input("任务父子关系不能成环"));
            }
            cursor = by_id.get(parent).map(|idx| tasks[*idx].parent.as_deref()).unwrap_or(None);
        }
    }
    let measures = measure_tasks(&tasks);
    for task in &mut tasks {
        if parent_ids.contains(task.id.as_str()) {
            task.done = None;
            if let Some(measure) = measures.get(&Some(task.id.clone())) {
                task.status = measure.status;
            }
        }
    }
    Ok(tasks)
}

/// 解析并校验 .timeline.json 文本（≤2 MiB、DSH format/version、任务图）。
pub fn parse_checkpoint(text: &str) -> ServiceResult<TimelineCheckpoint> {
    if text.len() > CHECKPOINT_BYTES {
        return Err(ServiceError::invalid_input("时间线检查点超过 2 MiB 上限"));
    }
    let checkpoint: TimelineCheckpoint = serde_json::from_str(text)
        .map_err(|err| ServiceError::invalid_input(format!("时间线检查点不是合法 JSON：{err}")))?;
    let _ = checkpoint_tasks(&checkpoint)?;
    Ok(checkpoint)
}

/// 根据检查点计算预览（标题/任务数/进度/状态/活动叶子）。
pub fn preview_checkpoint(checkpoint: &TimelineCheckpoint) -> ServiceResult<CheckpointPreview> {
    let tasks = checkpoint_tasks(checkpoint)?;
    let measures = measure_tasks(&tasks);
    let overall = measures.get(&None).cloned().unwrap_or(Measure {
        progress: 0.0,
        remaining_ms: None,
        status: TaskTimelineStatus::Pending,
        parts: ProgressParts::default(),
    });
    let active_leaves =
        leaves(&tasks).iter().filter(|task| task.status == TaskTimelineStatus::Active).count();
    Ok(CheckpointPreview {
        title: checkpoint.title.trim().to_owned(),
        description: checkpoint.description.clone().unwrap_or_default(),
        task_count: tasks.len(),
        progress: overall.progress,
        status: overall.status,
        active_leaves,
    })
}

fn clean_export_stem(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control()
                || std::path::is_separator(ch)
                || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let stem = if cleaned.trim().is_empty() { "任务计划".to_owned() } else { cleaned.trim().to_owned() };
    format!("{stem}.timeline.json")
}

/// 清理导出文件名（不覆盖已有文件由保存函数负责）。
pub fn export_filename(title: &str) -> String {
    clean_export_stem(title)
}

/// 清理任意导出文件名，保证没有路径分隔符。
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control()
                || std::path::is_separator(ch)
                || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if cleaned.trim().is_empty() { "timeline.timeline.json".to_owned() } else { cleaned.trim().to_owned() }
}

fn iso_utc(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned())
}

/// 由树与讨论构造可移植检查点。
pub fn build_checkpoint(tree: &TimelineTree, annotations: &[Annotation], now: i64) -> TimelineCheckpoint {
    let parent_ids: HashSet<&str> = tree
        .tasks
        .iter()
        .filter(|task| task.status != TaskTimelineStatus::Retired)
        .filter_map(|task| task.parent.as_deref())
        .collect();
    let is_done = tree
        .tasks
        .iter()
        .all(|task| task.status == TaskTimelineStatus::Done || task.status == TaskTimelineStatus::Retired);
    let latest_task_update = tree.tasks.iter().map(|task| task.updated_at).fold(tree.created_at, i64::max);
    let end = if is_done { latest_task_update } else { now };
    let elapsed_ms = (end - tree.created_at).max(0);
    let tasks = tree
        .tasks
        .iter()
        .map(|task| {
            let group = parent_ids.contains(task.id.as_str());
            let done = task.done_units();
            CheckpointTask {
                id: task.id.clone(),
                parent: task.parent.clone(),
                title: task.title.clone(),
                description: (!task.description.is_empty()).then(|| task.description.clone()),
                status: (!group && task.status != TaskTimelineStatus::Pending).then_some(task.status),
                done: (!group && done != [0, 1]).then_some(done),
                weight: (task.weight != 1.0).then_some(task.weight),
                note: (!task.note.is_empty()).then(|| task.note.clone()),
                details: (!task.details.is_empty()).then(|| task.details.clone()),
                priority: task.priority,
                history: (!task.history.is_empty()).then(|| task.history.clone()),
            }
        })
        .collect();
    let discussions: Vec<CheckpointDiscussion> = annotations
        .iter()
        .filter(|note| note.control.is_none())
        .filter_map(|note| match &note.target {
            AnnotationTarget::Tree { tree: target_tree } if target_tree == &tree.id => {
                Some(CheckpointDiscussion {
                    task: None,
                    text: note.text.clone(),
                    created_at: Some(note.created_at),
                    reply: note.reply.as_ref().map(|reply| CheckpointReply {
                        text: reply.text.clone(),
                        created_at: Some(reply.created_at),
                    }),
                })
            }
            AnnotationTarget::Task { tree: target_tree, task } if target_tree == &tree.id => {
                Some(CheckpointDiscussion {
                    task: Some(task.clone()),
                    text: note.text.clone(),
                    created_at: Some(note.created_at),
                    reply: note.reply.as_ref().map(|reply| CheckpointReply {
                        text: reply.text.clone(),
                        created_at: Some(reply.created_at),
                    }),
                })
            }
            _ => None,
        })
        .collect();
    let mut metadata = serde_json::Map::new();
    metadata.insert("plugin".to_owned(), serde_json::Value::String("just-agent/task-timeline".to_owned()));
    metadata.insert("exportedAt".to_owned(), serde_json::Value::String(iso_utc(now)));
    metadata.insert("sourceSessionId".to_owned(), serde_json::Value::String(tree.conversation_id.clone()));
    metadata.insert("sourceTreeId".to_owned(), serde_json::Value::String(tree.id.clone()));
    metadata.insert("treeCreatedAt".to_owned(), serde_json::Value::String(iso_utc(tree.created_at)));
    metadata.insert("lastTaskUpdatedAt".to_owned(), serde_json::Value::String(iso_utc(latest_task_update)));
    TimelineCheckpoint {
        format: "dsh-timeline-tree".to_owned(),
        version: 1,
        title: tree.title.clone(),
        description: (!tree.description.is_empty()).then(|| tree.description.clone()),
        elapsed_ms: (elapsed_ms > 0).then_some(elapsed_ms),
        tasks,
        discussions: (!discussions.is_empty()).then_some(discussions),
        metadata: Some(metadata),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, parent: Option<&str>, title: &str, status: TaskTimelineStatus) -> TimelineTask {
        TimelineTask {
            id: id.to_owned(),
            parent: parent.map(str::to_owned),
            title: title.to_owned(),
            description: String::new(),
            status,
            done: Some([0, 1]),
            weight: 1.0,
            remaining_ms: None,
            mode: TimelineMode::Serial,
            note: String::new(),
            details: String::new(),
            priority: None,
            history: Vec::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn weighted_group_progress_and_status_priority() {
        let mut a = task("a", Some("g"), "A", TaskTimelineStatus::Active);
        a.weight = 5.0;
        a.done = Some([5, 9]);
        let mut b = task("b", Some("g"), "B", TaskTimelineStatus::Pending);
        b.weight = 4.0;
        let group = task("g", None, "G", TaskTimelineStatus::Pending);
        let tasks = vec![group, a, b];
        let measures = measure_tasks(&tasks);
        let root = measures.get(&None).unwrap();
        let expected = (5.0 * (5.0 / 9.0)) / 9.0;
        assert!((root.progress - expected).abs() < 1e-9);
        assert!((root.progress * 100.0 - 30.8641975).abs() < 1e-4);
        assert_eq!(root.status, TaskTimelineStatus::Active);
        assert_eq!(format_progress(root.progress), "30.86");
        let group_measure = measures.get(&Some("g".to_owned())).unwrap();
        assert_eq!(group_measure.status, TaskTimelineStatus::Active);
        assert_eq!(group_measure.parts.done.leaves, 0);
        assert_eq!(group_measure.parts.active.leaves, 1);
        assert_eq!(group_measure.parts.pending.leaves, 1);
        let blocked = task("c", None, "C", TaskTimelineStatus::Blocked);
        let active = task("d", None, "D", TaskTimelineStatus::Active);
        let paused = task("e", None, "E", TaskTimelineStatus::Paused);
        let done = task("f", None, "F", TaskTimelineStatus::Done);
        let m = measure_tasks(&[blocked, active, paused, done]);
        assert_eq!(m.get(&None).unwrap().status, TaskTimelineStatus::Active);
        let m = measure_tasks(&[
            task("x", None, "x", TaskTimelineStatus::Blocked),
            task("y", None, "y", TaskTimelineStatus::Paused),
        ]);
        assert_eq!(m.get(&None).unwrap().status, TaskTimelineStatus::Blocked);
        let m = measure_tasks(&[
            task("x", None, "x", TaskTimelineStatus::Paused),
            task("y", None, "y", TaskTimelineStatus::Pending),
        ]);
        assert_eq!(m.get(&None).unwrap().status, TaskTimelineStatus::Paused);
    }

    #[test]
    fn progress_cap_and_format() {
        assert_eq!(format_progress(5.0 / 9.0), "55.56");
        assert_eq!(format_progress(0.999999), "99.99");
        assert_eq!(format_progress(1.0), "100.00");
        assert_eq!(format_progress(0.0), "0.00");
        let mut group = task("g", None, "组", TaskTimelineStatus::Active);
        group.done = Some([0, 1]);
        let mut leaf = task("l", Some("g"), "叶子", TaskTimelineStatus::Active);
        leaf.done = Some([999, 1000]);
        let measures = measure_tasks(&[group, leaf]);
        assert!((measures.get(&None).unwrap().progress - 0.999).abs() < 1e-9);
    }

    #[test]
    fn remaining_serial_parallel_and_priority_inherit() {
        let mut group = task("g", None, "G", TaskTimelineStatus::Active);
        group.mode = TimelineMode::Serial;
        let mut a = task("a", Some("g"), "A", TaskTimelineStatus::Active);
        a.remaining_ms = Some(30 * MINUTE_MS);
        a.weight = 2.0;
        a.priority = Some(TaskPriority::P1);
        let mut b = task("b", Some("g"), "B", TaskTimelineStatus::Active);
        b.remaining_ms = Some(24 * MINUTE_MS);
        b.priority = None;
        group.priority = Some(TaskPriority::P0);
        let mut tasks = vec![group.clone(), a.clone(), b.clone()];
        let measures = measure_tasks(&tasks);
        assert_eq!(measures.get(&Some("g".into())).unwrap().remaining_ms, Some(54 * MINUTE_MS));
        group.mode = TimelineMode::Parallel;
        tasks[0] = group;
        let measures = measure_tasks(&tasks);
        assert_eq!(measures.get(&Some("g".into())).unwrap().remaining_ms, Some(30 * MINUTE_MS));
        b.remaining_ms = None;
        tasks[2] = b;
        assert_eq!(measure_tasks(&tasks).get(&Some("g".into())).unwrap().remaining_ms, None);
        let priorities = effective_priority(&tasks);
        assert_eq!(priorities.get("a"), Some(&Some(TaskPriority::P1)));
        assert_eq!(priorities.get("b"), Some(&Some(TaskPriority::P0)));
        let mut child = task("c", Some("g"), "C", TaskTimelineStatus::Active);
        child.priority = Some(TaskPriority::P2);
        tasks.push(child);
        assert_eq!(effective_priority(&tasks).get("c"), Some(&Some(TaskPriority::P2)));
    }

    #[test]
    fn leaves_exclude_retired_subtrees() {
        let group = task("g", None, "G", TaskTimelineStatus::Active);
        let leaf = task("l", Some("g"), "L", TaskTimelineStatus::Active);
        let retired = task("r", None, "R", TaskTimelineStatus::Retired);
        let tasks = vec![group, leaf, retired];
        let ids: Vec<&str> = leaves(&tasks).iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, vec!["l"]);
        assert!(is_group(&tasks, "g"));
        assert!(!is_group(&tasks, "l"));
    }

    #[test]
    fn timing_uses_explicit_progress_and_active_work() {
        let mut leaf = task("a", None, "A", TaskTimelineStatus::Active);
        leaf.done = Some([1, 2]);
        leaf.created_at = 1_000;
        leaf.updated_at = 61_000;
        let tree = TimelineTree {
            id: "tree-1".into(),
            conversation_id: "conv".into(),
            title: "计划".into(),
            description: String::new(),
            tasks: vec![leaf],
            created_at: 1_000,
            updated_at: 61_000,
        };
        let measures = measure_tasks(&tree.tasks);
        let overall = measures.get(&None);
        let timing = estimate_timing(&tree, overall, true, 61_000, &[]);
        assert!(timing.working);
        assert_eq!(timing.elapsed_ms, 60_000);
        assert_eq!(timing.estimate_basis, TimingBasis::Elapsed);
        assert_eq!(timing.remaining_ms, Some(60_000));
        assert_eq!(timing.estimated_end_at, Some(121_000));
        assert_eq!(format_approx_duration(54 * MINUTE_MS), "≈54m");
        assert_eq!(format_duration_ms(67 * MINUTE_MS), "1h 7m");
        let mut explicit = tree.clone();
        explicit.tasks[0].remaining_ms = Some(25 * MINUTE_MS);
        let overall = measure_tasks(&explicit.tasks).remove(&None);
        let timing = estimate_timing(&explicit, overall.as_ref(), false, 61_000, &[]);
        assert_eq!(timing.remaining_ms, Some(25 * MINUTE_MS));
        assert_eq!(timing.estimate_basis, TimingBasis::Explicit);
        assert_eq!(timing.estimated_end_at, None);
        assert_eq!(clustered_span(&mut [0, 20 * MINUTE_MS, 41 * MINUTE_MS]), 20 * MINUTE_MS);
        let mut hung = tree.clone();
        hung.tasks[0].updated_at = 61_000;
        let report = TimelineReport {
            id: "r1".into(),
            conversation_id: "conv".into(),
            tree_id: "tree-1".into(),
            level: 0,
            start_ms: 1_000,
            end_ms: 61_000,
            created_at: 61_000,
            policy: "[900000,4,4]".into(),
            children: vec![],
            source: ReportSource::Model,
            tool_count: 1,
            covered: 1,
            context_seq: 0,
            work_ms: Some(10_000),
            ranges: Some(vec![[1_000, 11_000]]),
            summary: ReportSummary { progress: vec!["进展".into()], ..Default::default() },
        };
        let overall = measure_tasks(&hung.tasks).remove(&None);
        let timing = estimate_timing(&hung, overall.as_ref(), true, 2_000_000, std::slice::from_ref(&report));
        assert_eq!(timing.elapsed_ms, 1_999_000);
        assert_eq!(timing.active_work_ms, Some(10_000));
        assert_eq!(timing.estimate_basis, TimingBasis::Active);
        // B2：同会话另一棵树的报告（即使 workMs/窗口巨大且更晚）不得改变本树的 activeWork / 剩余 / ETA。
        let foreign = TimelineReport {
            id: "r-other-tree".into(),
            tree_id: "tree-2".into(),
            start_ms: 1_000,
            end_ms: 9_000_000,
            created_at: 9_000_000,
            work_ms: Some(8_000_000),
            ranges: Some(vec![[1_000, 8_000_000]]),
            ..report.clone()
        };
        let with_foreign =
            estimate_timing(&hung, overall.as_ref(), true, 2_000_000, std::slice::from_ref(&foreign));
        let mixed = estimate_timing(&hung, overall.as_ref(), true, 2_000_000, &[report, foreign]);
        let fallback = estimate_timing(&hung, overall.as_ref(), true, 2_000_000, &[]);
        assert_eq!(with_foreign.active_work_ms, fallback.active_work_ms);
        assert_eq!(with_foreign.remaining_ms, fallback.remaining_ms);
        assert_eq!(with_foreign.estimated_end_at, fallback.estimated_end_at);
        assert_eq!(mixed.active_work_ms, timing.active_work_ms);
        assert_eq!(mixed.remaining_ms, timing.remaining_ms);
        assert_eq!(mixed.estimated_end_at, timing.estimated_end_at);
        assert_eq!(mixed.active_work_ms, Some(10_000));
        assert_eq!(with_foreign.active_work_ms, Some(60_000));
    }

    #[test]
    fn chronicle_clusters_dedupes_and_hiatus() {
        let mut leaf = task("a", None, "任务 A", TaskTimelineStatus::Active);
        leaf.history = vec![
            TaskRevision {
                parent: None,
                title: "任务 A".into(),
                description: String::new(),
                status: TaskTimelineStatus::Active,
                done: [0, 1],
                weight: 1.0,
                note: "开始".into(),
                details: String::new(),
                priority: None,
                at: 10_000,
                progress: 0.0,
                previous_progress: None,
            },
            TaskRevision {
                parent: None,
                title: "任务 A".into(),
                description: String::new(),
                status: TaskTimelineStatus::Done,
                done: [1, 1],
                weight: 1.0,
                note: "完成".into(),
                details: String::new(),
                priority: None,
                at: 4 * MINUTE_MS,
                progress: 1.0,
                previous_progress: Some(0.0),
            },
        ];
        let tree = TimelineTree {
            id: "tree-1".into(),
            conversation_id: "conv".into(),
            title: "计划".into(),
            description: String::new(),
            tasks: vec![leaf],
            created_at: 0,
            updated_at: 60 * MINUTE_MS,
        };
        let report = TimelineReport {
            id: "r1".into(),
            conversation_id: "conv".into(),
            tree_id: "tree-1".into(),
            level: 0,
            start_ms: 0,
            end_ms: 60 * MINUTE_MS,
            created_at: 60 * MINUTE_MS,
            policy: "[900000,4,4]".into(),
            children: vec![],
            source: ReportSource::Model,
            tool_count: 1,
            covered: 1,
            context_seq: 0,
            work_ms: Some(60 * MINUTE_MS),
            ranges: Some(vec![[0, 60 * MINUTE_MS]]),
            summary: ReportSummary { progress: vec!["完成 A".into()], ..Default::default() },
        };
        let annotation = Annotation {
            id: "note-1".into(),
            conversation_id: "conv".into(),
            target: AnnotationTarget::Tree { tree: "tree-1".into() },
            text: "请继续".into(),
            created_at: 2 * 60 * MINUTE_MS,
            reply: None,
            control: None,
        };
        let model = chronicle_model(
            std::slice::from_ref(&tree),
            std::slice::from_ref(&annotation),
            std::slice::from_ref(&report),
            ChronicleFilter::All,
            true,
        );
        assert_eq!(model.entries.len(), 2);
        assert_eq!(model.counts.reports, 1);
        assert_eq!(model.counts.milestones, 1);
        assert_eq!(model.counts.discussions, 1);
        let reports = chronicle_model(
            std::slice::from_ref(&tree),
            &[annotation],
            &[report],
            ChronicleFilter::Reports,
            true,
        );
        assert_eq!(reports.entries.len(), 1);
        let milestones =
            chronicle_model(std::slice::from_ref(&tree), &[], &[], ChronicleFilter::Milestones, true);
        assert_eq!(milestones.entries.len(), 1);
        match &milestones.entries[0] {
            ChronicleEntry::Milestone { events, start_at, at, .. } => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].from_progress, Some(0.0));
                assert!((events[0].to_progress - 1.0).abs() < 1e-9);
                assert_eq!(*start_at, 10_000);
                assert_eq!(*at, 4 * MINUTE_MS);
            }
            _ => panic!("expected milestone"),
        }
        let with_discussion = chronicle_model(
            &[tree],
            &[Annotation {
                id: "note-2".into(),
                conversation_id: "conv".into(),
                target: AnnotationTarget::Tree { tree: "tree-1".into() },
                text: "很久以后".into(),
                created_at: 120 * MINUTE_MS,
                reply: None,
                control: None,
            }],
            &[],
            ChronicleFilter::All,
            true,
        );
        assert!(with_discussion.entries.iter().any(|entry| entry.gap_after_ms() > 0));
    }

    #[test]
    fn checkpoint_roundtrip_and_validation() {
        let mut a = task("g", None, "准备", TaskTimelineStatus::Active);
        a.weight = 3.0;
        let mut b = task("a", Some("g"), "写代码", TaskTimelineStatus::Active);
        b.done = Some([1, 2]);
        b.note = "已完成一半".into();
        b.priority = Some(TaskPriority::P1);
        let mut c = task("b", Some("g"), "验收", TaskTimelineStatus::Done);
        c.done = Some([1, 1]);
        let tree = TimelineTree {
            id: "tree-1".into(),
            conversation_id: "conv".into(),
            title: "发布".into(),
            description: "完成发布".into(),
            tasks: vec![a, b, c],
            created_at: 0,
            updated_at: 60_000,
        };
        let doc = build_checkpoint(&tree, &[], 120_000);
        assert_eq!(doc.format, "dsh-timeline-tree");
        assert_eq!(doc.version, 1);
        assert_eq!(doc.tasks.len(), 3);
        let text = serde_json::to_string_pretty(&doc).unwrap();
        let parsed = parse_checkpoint(&text).unwrap();
        let preview = preview_checkpoint(&parsed).unwrap();
        assert_eq!(preview.title, "发布");
        assert_eq!(preview.task_count, 3);
        assert!((preview.progress - 0.75).abs() < 1e-9);
        assert_eq!(preview.active_leaves, 1);
        let bad = serde_json::json!({"format":"dsh-timeline-tree","version":2,"title":"x","tasks":[]});
        assert!(parse_checkpoint(&bad.to_string()).is_err());
        let too_big = " ".repeat(CHECKPOINT_BYTES + 1);
        assert!(parse_checkpoint(&too_big).is_err());
        let mut cyclic = parsed.clone();
        cyclic.tasks[0].parent = Some("a".into());
        let text = serde_json::to_string(&cyclic).unwrap();
        assert!(parse_checkpoint(&text).is_err());
    }
}
