//! 时间线投影：把 `just_pi` 的归一事件序列投影成有序、可分组的 `TimelineEntry`。
//!
//! 投影器是纯内存、可丢弃重建的：不访问数据库、不写磁盘，也不保存消息全文；标题与摘要只保留
//! 有界预览。相同输入（事件 + 时间元数据）每次重建得到完全相同的条目与 id。

use std::collections::{HashMap, HashSet};

use just_contracts::Timestamp;
use just_pi::{CompactionEvent, ErrorEvent, MessageDelta, PiEvent, PiEventKind, RunState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const TITLE_PREVIEW_CHARS: usize = 80;
const SUMMARY_PREVIEW_CHARS: usize = 120;
const ERROR_PREVIEW_CHARS: usize = 240;
const ERROR_DETAIL_PREVIEW_CHARS: usize = ERROR_PREVIEW_CHARS * 2;
/// 详情载荷文本上限（按字符计）。
const DETAIL_TEXT_LIMIT: usize = 4000;
/// Shell 命令详情上限。
const COMMAND_DETAIL_LIMIT: usize = 2000;

/// 时间线条目的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelinePhase {
    /// 用户消息。
    UserMessage,
    /// 助手消息。
    AssistantMessage,
    /// 思考块（UI 折叠显示）。
    Thinking,
    /// 工具调用。
    ToolCall,
    /// 文件改动（由成功的编辑/写入类工具派生）。
    FileChange,
    /// 错误。
    Error,
    /// 轮次分组（`children` 中保存本轮条目）。
    Turn,
    /// 上下文压缩（compaction_start / compaction_end）。
    Compaction,
    /// 上下文注入（entry_appended 的 custom_message 等）。
    ContextInjection,
    /// 使用技能（从 /skill: 展开块派生的独立活动条目）。
    Skill,
}

impl TimelinePhase {
    /// 中文阶段名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::UserMessage => "用户",
            Self::AssistantMessage => "助手",
            Self::Thinking => "思考",
            Self::ToolCall => "工具",
            Self::FileChange => "文件改动",
            Self::Error => "错误",
            Self::Turn => "轮次",
            Self::Compaction => "压缩",
            Self::ContextInjection => "上下文注入",
            Self::Skill => "技能",
        }
    }
}

/// 时间线条目的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TimelineStatus {
    /// 尚未开始。
    #[default]
    Pending,
    /// 正在运行（例如工具或思考流）。
    Running,
    /// 成功完成。
    Succeeded,
    /// 失败。
    Failed,
    /// 取消或中止。
    Cancelled,
    /// 信息性条目（用户/助手消息）。
    Info,
}

impl TimelineStatus {
    /// 中文状态名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Pending => "等待中",
            Self::Running => "运行中",
            Self::Succeeded => "成功",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
            Self::Info => "信息",
        }
    }
}

/// 时间线细分类别（面向 UI 的活动标签/图标）。
///
/// `TimelinePhase` 保持既有粗粒度（工具类仍为 `ToolCall`，避免破坏已有 UI/测试），
/// `activity` 给出活动级类别：编辑/读取/写入/Shell 命令/子智能体/压缩/工具调用/技能/
/// 上下文注入/操作电脑等。每个投影条目都会填写 `activity`；旧 JSON 没有该字段时为 None，
/// UI 可回退到 `phase`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineActivity {
    /// 用户消息。
    UserMessage,
    /// 助手消息。
    AssistantMessage,
    /// 思考/推理。
    Thinking,
    /// 编辑（edit / apply_patch 等）。
    Edit,
    /// 读取（read / grep / find / ls 等）。
    Read,
    /// 写入（write 等）。
    Write,
    /// Shell 命令（bash / powershell 等）。
    Shell,
    /// 子智能体（task / subagent 等）。
    Subagent,
    /// 上下文压缩（compaction）。
    Compaction,
    /// 一般工具调用。
    ToolCall,
    /// 使用技能（/skill: 展开或 skill 工具）。
    Skill,
    /// 上下文注入（custom_message / 注入消息等）。
    ContextInjection,
    /// 操作电脑（computer use / screenshot / click 等）。
    ComputerUse,
    /// 文件改动（由编辑/写入类工具派生）。
    FileChange,
    /// 错误。
    Error,
    /// 轮次分组。
    Turn,
}

impl TimelineActivity {
    /// 中文活动标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::UserMessage => "用户消息",
            Self::AssistantMessage => "助手消息",
            Self::Thinking => "思考",
            Self::Edit => "编辑",
            Self::Read => "读取",
            Self::Write => "写入",
            Self::Shell => "Shell 命令",
            Self::Subagent => "子智能体",
            Self::Compaction => "上下文压缩",
            Self::ToolCall => "工具调用",
            Self::Skill => "使用技能",
            Self::ContextInjection => "上下文注入",
            Self::ComputerUse => "操作电脑",
            Self::FileChange => "文件改动",
            Self::Error => "错误",
            Self::Turn => "轮次",
        }
    }
}

/// 时间线条目的可展开详情载荷（全部为有界预览/结构化摘要，不复制整份会话存储）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TimelineDetails {
    /// 输入参数（工具调用的原始 args JSON、子智能体/技能参数等）。
    pub input: Option<Value>,
    /// 输出/结果摘要（有界：最多 4000 字）。
    pub output: Option<String>,
    /// 错误摘要（有界）。
    pub error: Option<String>,
    /// 涉及文件列表。
    pub files: Vec<String>,
    /// Shell 命令（工具参数中的 command/cmd/script）。
    pub command: Option<String>,
    /// 技能名。
    pub skill: Option<String>,
    /// 子智能体名/任务类型。
    pub agent: Option<String>,
    /// 来源（压缩 reason、注入 customType、工具类别等）。
    pub source: Option<String>,
    /// 其他结构化载荷（compaction result / 注入 details 等）。
    pub payload: Option<Value>,
}

impl TimelineDetails {
    /// 是否含有任何可展开内容。
    pub fn is_empty(&self) -> bool {
        self.input.is_none()
            && self.output.is_none()
            && self.error.is_none()
            && self.files.is_empty()
            && self.command.is_none()
            && self.skill.is_none()
            && self.agent.is_none()
            && self.source.is_none()
            && self.payload.is_none()
    }
}

/// 轮次条目的子项计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TimelineCounts {
    /// 子树内条目总数（不含轮次节点本身）。
    pub total: usize,
    /// 工具调用条目数。
    pub tools: usize,
    /// 错误条目数（阶段为 `Error`、状态为 `Failed` 或带 `error` 的条目）。
    pub errors: usize,
    /// 文件改动条目数。
    pub files: usize,
}

/// 时间线中的一条记录。轮次条目把本轮的用户消息、思考、工具、文件改动、助手回复和错误放在
/// `children` 中；其余条目 `children` 为空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    /// 稳定 id（相同事件序列重建结果一致）。
    pub id: String,
    /// 所属会话。
    pub conversation_id: String,
    /// 条目阶段。
    pub phase: TimelinePhase,
    /// 中文标题（消息/思考预览最多 80 字；错误标题为中文类别 + 最多 240 字预览，不存全文）。
    pub title: String,
    /// 当前状态。
    pub status: TimelineStatus,
    /// 开始时间（UTC 毫秒，由输入元数据给出）。
    pub started_at: Timestamp,
    /// 结束时间；运行中的条目为 `None`。
    pub ended_at: Option<Timestamp>,
    /// 工具名（工具/文件改动条目）。
    pub tool_name: Option<String>,
    /// 工具参数或结果摘要（最多 120 字）。
    pub tool_summary: Option<String>,
    /// 文件路径（仅 `FileChange` 条目；`ToolCall.file_path` 恒为 `None`）。
    pub file_path: Option<String>,
    /// 错误信息（失败的工具调用最多 240 字；`Error` 条目最多 480 字）。模型错误只取
    /// `errorMessage` 等错误字段，不包含流式正文、provider/model/timestamp 或原始 JSON。
    pub error: Option<String>,
    /// 子项计数（仅轮次条目为 `Some`）。
    pub counts: Option<TimelineCounts>,
    /// 分组子项（仅轮次条目非空）。
    pub children: Vec<TimelineEntry>,
    /// 活动级类别（旧 JSON 可为 None；新投影全部填写）。
    #[serde(default)]
    pub activity: Option<TimelineActivity>,
    /// 所属轮次（1 开始的轮次序号）；轮次外条目为 None。
    #[serde(default)]
    pub turn: Option<u64>,
    /// 可展开的详情载荷。
    #[serde(default)]
    pub details: TimelineDetails,
    /// 是否可展开（有详情载荷或子项）。
    #[serde(default)]
    pub expandable: bool,
    /// 默认是否展开的建议值（供 UI/偏好参考；后端不强制折叠策略）。
    #[serde(default)]
    pub default_expanded: bool,
}

impl TimelineEntry {
    /// 中文类别标签：优先活动级 `activity`，旧数据回退到 `phase`。
    pub fn category_label_zh(&self) -> &'static str {
        self.activity.map(TimelineActivity::label_zh).unwrap_or_else(|| self.phase.label_zh())
    }

    /// 该条目本身是否匹配筛选条件（不含子项）。
    pub fn matches_filter(&self, filter: TimelineFilter) -> bool {
        match filter {
            TimelineFilter::All => true,
            TimelineFilter::Errors => {
                self.phase == TimelinePhase::Error
                    || self.status == TimelineStatus::Failed
                    || self.error.is_some()
            }
            TimelineFilter::Files => self.phase == TimelinePhase::FileChange || self.file_path.is_some(),
        }
    }
}

/// 时间线筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineFilter {
    /// 全部。
    #[default]
    All,
    /// 错误（失败的工具、错误事件、带错误信息的条目）。
    Errors,
    /// 文件改动。
    Files,
}

impl TimelineFilter {
    /// 全部可选筛选项。
    pub const ALL: [Self; 3] = [Self::All, Self::Errors, Self::Files];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Errors => "错误",
            Self::Files => "文件",
        }
    }
}

/// 投影每条事件时附带的会话消息元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEventMeta {
    /// 事件发生时间（UTC 毫秒）。
    pub at_ms: Timestamp,
    /// 可选的会话消息/条目 id；消息类条目用它生成稳定 id 基。
    pub message_id: Option<String>,
}

impl TimelineEventMeta {
    /// 只用时间构造元数据。
    pub fn at(at_ms: Timestamp) -> Self {
        Self { at_ms, message_id: None }
    }

    /// 附上会话消息 id。
    pub fn with_message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = Some(message_id.into());
        self
    }
}

/// 时间线投影器的输入：一条 `just_pi` 归一事件 + 元数据。
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEventInput {
    /// 事件元数据。
    pub meta: TimelineEventMeta,
    /// just-pi 归一事件（`PiEvent::from_value` 的结果）。
    pub event: PiEvent,
}

impl TimelineEventInput {
    /// 用时间与归一事件构造输入。
    pub fn new(at_ms: Timestamp, event: PiEvent) -> Self {
        Self { meta: TimelineEventMeta::at(at_ms), event }
    }

    /// 从原始 JSON 记录构造（内部调用 `PiEvent::from_value`）。
    pub fn from_raw(at_ms: Timestamp, raw: Value) -> Self {
        Self::new(at_ms, PiEvent::from_value(raw))
    }

    /// 附上会话消息 id。
    pub fn with_message_id(mut self, message_id: impl Into<String>) -> Self {
        self.meta = self.meta.with_message_id(message_id);
        self
    }
}

/// 按筛选条件剪枝时间线；轮次/父分组仅在自身或其子项匹配时保留，子项递归过滤。
///
/// 返回克隆后的新列表，不修改投影器状态；`counts` 保留投影时的完整计数。
pub fn filter_timeline(entries: &[TimelineEntry], filter: TimelineFilter) -> Vec<TimelineEntry> {
    if filter == TimelineFilter::All {
        return entries.to_vec();
    }
    let mut kept = Vec::new();
    for entry in entries {
        let children = filter_timeline(&entry.children, filter);
        if entry.matches_filter(filter) || !children.is_empty() {
            let mut cloned = entry.clone();
            cloned.children = children;
            kept.push(cloned);
        }
    }
    kept
}

/// 从事件序列投影时间线的纯函数式入口；每次调用都从零重建，可重复。
///
/// 输入事件必须按到达顺序排列；输出的顶层与轮次内子项都保持该顺序。
pub fn project_timeline(
    conversation_id: impl Into<String>,
    events: &[TimelineEventInput],
) -> Vec<TimelineEntry> {
    TimelineProjector::project(conversation_id, events)
}

/// 时间线投影器。
///
/// 状态只保存在内存：按事件顺序增量投影；可以 `clear` 后重放，或直接丢弃后用
/// `TimelineProjector::project` 重建。不复制消息全文到任何存储。
#[derive(Debug, Clone)]
pub struct TimelineProjector {
    conversation_id: String,
    entries: Vec<TimelineEntry>,
    open_turn: Option<usize>,
    last_turn: Option<usize>,
    turn_seq: u64,
    id_seq: u64,
    used_ids: HashSet<String>,
    active_tools: HashMap<String, ActiveTool>,
    active_thinking: HashMap<u64, ActiveThinking>,
    thinking_seen: HashSet<u64>,
    pending_provider_error: Option<Slot>,
    turn_aborted: bool,
    last_at_ms: Timestamp,
    active_compaction: Option<Slot>,
    seen_injected_entries: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Top(usize),
    Child { turn: usize, child: usize },
}

#[derive(Debug, Clone)]
struct ActiveTool {
    slot: Slot,
    file_paths: Vec<String>,
    tool_name: String,
}

#[derive(Debug, Clone)]
struct ActiveThinking {
    slot: Slot,
    preview: String,
}

impl TimelineProjector {
    /// 为一个会话创建空投影器。
    pub fn new(conversation_id: impl Into<String>) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            entries: Vec::new(),
            open_turn: None,
            last_turn: None,
            turn_seq: 0,
            id_seq: 0,
            used_ids: HashSet::new(),
            active_tools: HashMap::new(),
            active_thinking: HashMap::new(),
            thinking_seen: HashSet::new(),
            pending_provider_error: None,
            turn_aborted: false,
            last_at_ms: 0,
            active_compaction: None,
            seen_injected_entries: HashSet::new(),
        }
    }

    /// 所属会话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 当前投影结果（顶层条目；轮次内子项见 `children`）。
    pub fn entries(&self) -> &[TimelineEntry] {
        &self.entries
    }

    /// 取走投影结果。
    pub fn into_entries(self) -> Vec<TimelineEntry> {
        self.entries
    }

    /// 当前投影结果按筛选条件剪枝后的副本。
    pub fn filtered(&self, filter: TimelineFilter) -> Vec<TimelineEntry> {
        filter_timeline(&self.entries, filter)
    }

    /// 清空全部状态与 id 序列，回到刚创建的状态，便于重放。
    pub fn clear(&mut self) {
        let conversation_id = std::mem::take(&mut self.conversation_id);
        *self = Self::new(conversation_id);
    }

    /// 丢弃现有状态并从给定事件重建。
    pub fn rebuild(&mut self, events: &[TimelineEventInput]) -> &[TimelineEntry] {
        self.clear();
        self.apply_all(events);
        &self.entries
    }

    /// 从事件序列一次性投影。
    pub fn project(conversation_id: impl Into<String>, events: &[TimelineEventInput]) -> Vec<TimelineEntry> {
        let mut projector = Self::new(conversation_id);
        projector.apply_all(events);
        projector.entries
    }

    /// 按顺序输入一批事件。
    pub fn apply_all(&mut self, events: &[TimelineEventInput]) {
        for input in events {
            self.apply(input);
        }
    }

    /// 输入一条事件并更新投影。
    pub fn apply(&mut self, input: &TimelineEventInput) {
        let at = input.meta.at_ms;
        self.last_at_ms = at;
        let message_id = input.meta.message_id.as_deref();
        match &input.event.kind {
            PiEventKind::MessageStart { message } => {
                if message_role(message) == Some("assistant") {
                    self.thinking_seen.clear();
                    self.pending_provider_error = None;
                }
            }
            PiEventKind::MessageDelta(delta) => self.apply_delta(at, delta),
            PiEventKind::MessageEnd { message } => {
                self.apply_message_end(at, message_id, message);
            }
            PiEventKind::ToolStart { tool_call_id, tool_name, args } => {
                self.start_tool(at, tool_call_id, tool_name, args)
            }
            PiEventKind::ToolUpdate { tool_call_id, tool_name, args, .. } => {
                if !self.active_tools.contains_key(tool_call_id) {
                    self.start_tool(at, tool_call_id, tool_name, args);
                }
            }
            PiEventKind::ToolEnd { tool_call_id, tool_name, result, is_error, duration_ms } => {
                self.finish_tool(at, tool_call_id, tool_name, result, *is_error, *duration_ms)
            }
            PiEventKind::RunState(state) => self.apply_run_state(at, state),
            PiEventKind::Error(error) => {
                if let ErrorEvent::Provider { reason, error } = error {
                    if provider_error_is_aborted(reason.as_deref(), error.as_deref()) {
                        self.mark_turn_aborted(at);
                        self.refresh_turn_counts();
                        return;
                    }
                }
                let (title, message) = describe_error(error);
                self.add_error(at, &title, message);
            }
            PiEventKind::Compaction(compaction) => self.apply_compaction(at, compaction),
            PiEventKind::EntryAppended { entry } => self.apply_entry_appended(at, entry),
            PiEventKind::ProcessExited(exit) if !exit.success => {
                let detail = match exit.code {
                    Some(code) => format!("进程退出码：{code}"),
                    None => "进程被信号终止（无退出码）".to_owned(),
                };
                self.add_error(at, "进程异常退出", detail);
            }
            _ => {}
        }
        self.refresh_turn_counts();
    }

    fn alloc_id(&mut self, kind: &str, basis: Option<&str>) -> String {
        if let Some(basis) = basis.filter(|value| !value.is_empty()) {
            let candidate = format!("{}:{kind}:{basis}", self.conversation_id);
            if self.used_ids.insert(candidate.clone()) {
                return candidate;
            }
        }
        loop {
            self.id_seq = self.id_seq.saturating_add(1);
            let candidate = format!("{}:{kind}:{}", self.conversation_id, self.id_seq);
            if self.used_ids.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn current_turn_number(&self) -> Option<u64> {
        self.open_turn.map(|_| self.turn_seq)
    }

    #[allow(clippy::too_many_arguments)]
    fn compaction_activity_entry(
        &mut self,
        at: Timestamp,
        reason: &str,
        status: TimelineStatus,
        ended_at: Option<Timestamp>,
        error: Option<String>,
        output: Option<String>,
        payload: Option<Value>,
    ) -> TimelineEntry {
        let title = if reason.trim().is_empty() {
            "压缩上下文".to_owned()
        } else {
            format!("压缩上下文：{reason}")
        };
        TimelineEntry {
            id: self.alloc_id("compaction", None),
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::Compaction,
            title,
            status,
            started_at: at,
            ended_at,
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::Compaction),
            turn: self.current_turn_number(),
            details: TimelineDetails {
                input: None,
                output,
                error: None,
                files: Vec::new(),
                command: None,
                skill: None,
                agent: None,
                source: Some(reason.to_owned()),
                payload,
            },
            expandable: true,
            default_expanded: false,
        }
    }

    fn apply_compaction(&mut self, at: Timestamp, event: &CompactionEvent) {
        match event {
            CompactionEvent::Start { reason } => {
                let entry = self.compaction_activity_entry(
                    at,
                    reason,
                    TimelineStatus::Running,
                    None,
                    None,
                    None,
                    None,
                );
                let slot = self.add_entry(entry);
                self.active_compaction = Some(slot);
            }
            CompactionEvent::End { reason, result, aborted, error_message, .. } => {
                let summary = result.as_ref().map(|value| {
                    value
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(|text| bounded_text(text, DETAIL_TEXT_LIMIT))
                        .unwrap_or_else(|| bounded_text(&value.to_string(), DETAIL_TEXT_LIMIT))
                });
                let status = if *aborted {
                    TimelineStatus::Cancelled
                } else if error_message.is_some() {
                    TimelineStatus::Failed
                } else {
                    TimelineStatus::Succeeded
                };
                let error_detail =
                    error_message.as_deref().map(|text| bounded_text(text, ERROR_DETAIL_PREVIEW_CHARS));
                if let Some(slot) = self.active_compaction.take() {
                    self.with_entry(slot, |entry| {
                        entry.status = status;
                        entry.ended_at = Some(at);
                        entry.details.source = Some(reason.clone());
                        entry.details.output = summary;
                        entry.details.error = error_detail.clone();
                        entry.details.payload = result.clone();
                        if error_detail.is_some() {
                            entry.error = error_detail.clone();
                        }
                        entry.expandable = true;
                    });
                } else {
                    let mut entry = self.compaction_activity_entry(
                        at,
                        reason,
                        status,
                        Some(at),
                        error_detail.clone(),
                        summary,
                        result.clone(),
                    );
                    entry.details.error = error_detail;
                    entry.error = error_message.clone();
                    self.add_entry(entry);
                }
            }
        }
    }

    fn apply_entry_appended(&mut self, at: Timestamp, entry: &Value) {
        let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "custom_message" {
            return;
        }
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            if !self.seen_injected_entries.insert(id.to_owned()) {
                return;
            }
        }
        let custom_type = entry.get("customType").and_then(Value::as_str).unwrap_or("").to_owned();
        let content = entry.get("content").map(text_from_content_value).unwrap_or_default();
        let preview = preview_text(&content, TITLE_PREVIEW_CHARS);
        let title = if !preview.is_empty() {
            format!("上下文注入：{preview}")
        } else if !custom_type.is_empty() {
            format!("上下文注入：{custom_type}")
        } else {
            "上下文注入".to_owned()
        };
        let timeline_entry = TimelineEntry {
            id: self.alloc_id("context", None),
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::ContextInjection,
            title,
            status: TimelineStatus::Succeeded,
            started_at: at,
            ended_at: Some(at),
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::ContextInjection),
            turn: self.current_turn_number(),
            details: TimelineDetails {
                input: None,
                output: Some(bounded_text(&content, DETAIL_TEXT_LIMIT)),
                error: None,
                files: Vec::new(),
                command: None,
                skill: None,
                agent: None,
                source: if custom_type.is_empty() { None } else { Some(custom_type) },
                payload: entry.get("details").cloned(),
            },
            expandable: true,
            default_expanded: false,
        };
        self.add_entry(timeline_entry);
    }

    fn add_entry(&mut self, entry: TimelineEntry) -> Slot {
        if let Some(turn) = self.open_turn {
            let child = self.entries[turn].children.len();
            self.entries[turn].children.push(entry);
            Slot::Child { turn, child }
        } else {
            let index = self.entries.len();
            self.entries.push(entry);
            Slot::Top(index)
        }
    }

    fn add_entry_under(&mut self, anchor: Slot, entry: TimelineEntry) -> Slot {
        match anchor {
            Slot::Child { turn, .. } => {
                let child = self.entries[turn].children.len();
                self.entries[turn].children.push(entry);
                Slot::Child { turn, child }
            }
            Slot::Top(_) => {
                let index = self.entries.len();
                self.entries.push(entry);
                Slot::Top(index)
            }
        }
    }

    fn with_entry(&mut self, slot: Slot, update: impl FnOnce(&mut TimelineEntry)) {
        match slot {
            Slot::Top(index) => {
                if let Some(entry) = self.entries.get_mut(index) {
                    update(entry);
                }
            }
            Slot::Child { turn, child } => {
                if let Some(entry) = self.entries.get_mut(turn).and_then(|turn| turn.children.get_mut(child))
                {
                    update(entry);
                }
            }
        }
    }

    fn entry(&self, slot: Slot) -> Option<&TimelineEntry> {
        match slot {
            Slot::Top(index) => self.entries.get(index),
            Slot::Child { turn, child } => self.entries.get(turn).and_then(|turn| turn.children.get(child)),
        }
    }

    fn refresh_turn_counts(&mut self) {
        for entry in &mut self.entries {
            if entry.phase == TimelinePhase::Turn {
                entry.counts = Some(count_children(&entry.children));
                entry.expandable = !entry.children.is_empty();
            }
        }
    }

    fn start_turn(&mut self, at: Timestamp) {
        if let Some(previous) = self.open_turn.take() {
            self.close_turn(previous, at, None);
        }
        self.pending_provider_error = None;
        self.turn_aborted = false;
        self.turn_seq = self.turn_seq.saturating_add(1);
        let title = format!("第 {} 轮", self.turn_seq);
        let id = self.alloc_id("turn", None);
        let index = self.entries.len();
        self.entries.push(TimelineEntry {
            id,
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::Turn,
            title,
            status: TimelineStatus::Running,
            started_at: at,
            ended_at: None,
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: Some(TimelineCounts::default()),
            children: Vec::new(),
            activity: Some(TimelineActivity::Turn),
            turn: Some(self.turn_seq),
            details: TimelineDetails::default(),
            expandable: false,
            default_expanded: true,
        });
        self.open_turn = Some(index);
        self.last_turn = Some(index);
    }

    fn close_turn(&mut self, index: usize, at: Timestamp, forced: Option<TimelineStatus>) {
        let turn_aborted = self.turn_aborted;
        if let Some(turn) = self.entries.get_mut(index) {
            let counts = count_children(&turn.children);
            let status = forced.unwrap_or(if turn_aborted {
                TimelineStatus::Cancelled
            } else if counts.errors > 0 {
                TimelineStatus::Failed
            } else {
                TimelineStatus::Succeeded
            });
            turn.ended_at = Some(at);
            turn.counts = Some(counts);
            turn.status = status;
        }
        if self.open_turn == Some(index) {
            self.open_turn = None;
        }
        self.pending_provider_error = None;
        self.turn_aborted = false;
    }

    fn mark_turn_aborted(&mut self, at: Timestamp) {
        self.pending_provider_error = None;
        if let Some(index) = self.open_turn {
            self.turn_aborted = true;
            if let Some(turn) = self.entries.get_mut(index) {
                if turn.phase == TimelinePhase::Turn {
                    turn.status = TimelineStatus::Cancelled;
                    if turn.ended_at.is_none() {
                        turn.ended_at = Some(at);
                    }
                }
            }
        }
        self.cancel_open_work(at);
    }

    fn apply_run_state(&mut self, at: Timestamp, state: &RunState) {
        match state {
            RunState::TurnStart => self.start_turn(at),
            RunState::TurnEnd { .. } => {
                if let Some(index) = self.open_turn.take() {
                    self.close_turn(index, at, None);
                }
            }
            RunState::AgentSettled { aborted } => {
                if *aborted {
                    self.cancel_open_work(at);
                }
                if let Some(index) = self.open_turn.take() {
                    self.close_turn(index, at, if *aborted { Some(TimelineStatus::Cancelled) } else { None });
                }
                if *aborted {
                    if let Some(index) = self.last_turn {
                        if let Some(turn) = self.entries.get_mut(index) {
                            if turn.phase == TimelinePhase::Turn {
                                turn.status = TimelineStatus::Cancelled;
                                if turn.ended_at.is_none() {
                                    turn.ended_at = Some(at);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn cancel_open_work(&mut self, at: Timestamp) {
        let tool_slots: Vec<Slot> = self.active_tools.drain().map(|(_, tool)| tool.slot).collect();
        for slot in tool_slots {
            self.with_entry(slot, |entry| {
                if entry.status == TimelineStatus::Running {
                    entry.status = TimelineStatus::Cancelled;
                    if entry.ended_at.is_none() {
                        entry.ended_at = Some(at);
                    }
                }
            });
        }
        let thinking: Vec<ActiveThinking> =
            self.active_thinking.drain().map(|(_, thinking)| thinking).collect();
        for active in thinking {
            self.with_entry(active.slot, |entry| {
                if entry.status == TimelineStatus::Running {
                    entry.status = TimelineStatus::Cancelled;
                    entry.ended_at = Some(at);
                }
            });
        }
        if let Some(slot) = self.active_compaction.take() {
            self.with_entry(slot, |entry| {
                if entry.status == TimelineStatus::Running {
                    entry.status = TimelineStatus::Cancelled;
                    if entry.ended_at.is_none() {
                        entry.ended_at = Some(at);
                    }
                }
            });
        }
    }

    fn apply_delta(&mut self, at: Timestamp, delta: &MessageDelta) {
        match delta {
            MessageDelta::ThinkingStart { content_index } => {
                self.start_thinking(at, *content_index);
            }
            MessageDelta::Thinking { content_index, delta } => {
                self.start_thinking(at, *content_index);
                let mut updated = None;
                if let Some(active) = self.active_thinking.get_mut(content_index) {
                    append_preview(&mut active.preview, delta, TITLE_PREVIEW_CHARS);
                    updated = Some((active.slot, thinking_title(&active.preview)));
                }
                if let Some((slot, title)) = updated {
                    self.with_entry(slot, |entry| entry.title = title);
                }
                self.thinking_seen.insert(*content_index);
            }
            MessageDelta::ThinkingEnd { content_index, content } => {
                self.finish_thinking(at, *content_index, Some(content));
            }
            MessageDelta::ProviderError { reason, error } => {
                if provider_error_is_aborted(reason.as_deref(), error.as_deref()) {
                    self.mark_turn_aborted(at);
                } else {
                    let detail = provider_error_detail(reason.as_deref(), error.as_deref());
                    let slot = self.add_error(at, "模型错误", detail);
                    self.pending_provider_error = Some(slot);
                }
            }
            _ => {}
        }
    }

    fn start_thinking(&mut self, at: Timestamp, content_index: u64) {
        self.thinking_seen.insert(content_index);
        if self.active_thinking.contains_key(&content_index) {
            return;
        }
        let id = self.alloc_id("thinking", None);
        let entry = TimelineEntry {
            id,
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::Thinking,
            title: "思考".to_owned(),
            status: TimelineStatus::Running,
            started_at: at,
            ended_at: None,
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::Thinking),
            turn: self.current_turn_number(),
            details: TimelineDetails::default(),
            expandable: false,
            default_expanded: false,
        };
        let slot = self.add_entry(entry);
        self.active_thinking.insert(content_index, ActiveThinking { slot, preview: String::new() });
    }

    fn finish_thinking(&mut self, at: Timestamp, content_index: u64, content: Option<&str>) {
        self.thinking_seen.insert(content_index);
        if let Some(active) = self.active_thinking.remove(&content_index) {
            let preview = content
                .filter(|text| !text.is_empty())
                .map(|text| preview_text(text, TITLE_PREVIEW_CHARS))
                .unwrap_or_else(|| active.preview.clone());
            let detail_text = bounded_text(
                content.filter(|text| !text.is_empty()).unwrap_or(&active.preview),
                DETAIL_TEXT_LIMIT,
            );
            self.with_entry(active.slot, |entry| {
                entry.title = thinking_title(&preview);
                entry.status = TimelineStatus::Succeeded;
                entry.ended_at = Some(at);
                entry.details.output = Some(detail_text);
                entry.expandable = true;
                entry.default_expanded = false;
            });
        } else if let Some(text) = content.filter(|text| !text.is_empty()) {
            let preview = preview_text(text, TITLE_PREVIEW_CHARS);
            let id = self.alloc_id("thinking", None);
            let entry = TimelineEntry {
                id,
                conversation_id: self.conversation_id.clone(),
                phase: TimelinePhase::Thinking,
                title: thinking_title(&preview),
                status: TimelineStatus::Succeeded,
                started_at: at,
                ended_at: Some(at),
                tool_name: None,
                tool_summary: None,
                file_path: None,
                error: None,
                counts: None,
                children: Vec::new(),
                activity: Some(TimelineActivity::Thinking),
                turn: self.current_turn_number(),
                details: TimelineDetails {
                    output: Some(bounded_text(text, DETAIL_TEXT_LIMIT)),
                    ..TimelineDetails::default()
                },
                expandable: true,
                default_expanded: false,
            };
            self.add_entry(entry);
        }
    }

    fn apply_message_end(&mut self, at: Timestamp, message_id: Option<&str>, message: &Value) {
        match message_role(message) {
            Some("user") => {
                let user_text = extract_message_text(message);
                let preview = preview_text(&user_text, TITLE_PREVIEW_CHARS);
                let title = if preview.is_empty() { "用户消息".to_owned() } else { preview };
                let id = self.alloc_id("user", message_id);
                let entry = TimelineEntry {
                    id,
                    conversation_id: self.conversation_id.clone(),
                    phase: TimelinePhase::UserMessage,
                    title,
                    status: TimelineStatus::Info,
                    started_at: at,
                    ended_at: Some(at),
                    tool_name: None,
                    tool_summary: None,
                    file_path: None,
                    error: None,
                    counts: None,
                    children: Vec::new(),
                    activity: Some(TimelineActivity::UserMessage),
                    turn: self.current_turn_number(),
                    details: TimelineDetails {
                        output: Some(bounded_text(&user_text, DETAIL_TEXT_LIMIT)),
                        ..TimelineDetails::default()
                    },
                    expandable: !user_text.trim().is_empty(),
                    default_expanded: false,
                };
                self.add_entry(entry);
                // 真实 pi 的 /skill:name 会把技能块展开到用户消息里：额外投影一条“使用技能”活动。
                if let Some((skill_name, location, body)) = parse_skill_block(&user_text) {
                    let skill_entry = TimelineEntry {
                        id: self.alloc_id("skill", None),
                        conversation_id: self.conversation_id.clone(),
                        phase: TimelinePhase::Skill,
                        title: format!("使用技能：{skill_name}"),
                        status: TimelineStatus::Succeeded,
                        started_at: at,
                        ended_at: Some(at),
                        tool_name: None,
                        tool_summary: Some(skill_name.clone()),
                        file_path: None,
                        error: None,
                        counts: None,
                        children: Vec::new(),
                        activity: Some(TimelineActivity::Skill),
                        turn: self.current_turn_number(),
                        details: TimelineDetails {
                            output: Some(bounded_text(&body, DETAIL_TEXT_LIMIT)),
                            skill: Some(skill_name),
                            source: if location.is_empty() { None } else { Some(location) },
                            ..TimelineDetails::default()
                        },
                        expandable: true,
                        default_expanded: false,
                    };
                    self.add_entry(skill_entry);
                }
            }
            Some("assistant") => {
                // 真实 pi 用户取消：message_update 的 ProviderError(reason=aborted) 与随后
                // message_end(stopReason=aborted) 属于取消语义，不生成 Error、不计错误、轮次保持 Cancelled。
                if self.turn_aborted || assistant_is_aborted(message) {
                    self.mark_turn_aborted(at);
                    self.thinking_seen.clear();
                    return;
                }

                // 先收束任何尚未收到 thinking_end 的流式思考块。
                let open: Vec<u64> = self.active_thinking.keys().copied().collect();
                for content_index in open {
                    self.finish_thinking(at, content_index, None);
                }

                // 真实 pi 模型失败：assistant message_end 带 stopReason=error 或非空 errorMessage。
                // 不再生成 Succeeded 的 AssistantMessage；若同一轮已有 ProviderError 条目则复用它，
                // 避免一次模型失败同时产生两条 Error / 重复错误计数。
                if let Some(detail) = assistant_error_detail(message) {
                    if let Some(slot) = self.pending_provider_error.take() {
                        if self.entry(slot).is_some_and(|entry| entry.phase == TimelinePhase::Error) {
                            self.update_error_entry(slot, at, "模型错误", &detail);
                        } else {
                            self.add_error(at, "模型错误", detail);
                        }
                    } else {
                        self.add_error(at, "模型错误", detail);
                    }
                    self.thinking_seen.clear();
                    return;
                }
                self.pending_provider_error = None;

                // 仅有 message_end 而没有流式 thinking_update 时，也不丢失折叠思考块。
                let thinking_blocks: Vec<(usize, String)> = message
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|blocks| {
                        blocks
                            .iter()
                            .enumerate()
                            .filter_map(|(index, block)| {
                                let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                                if kind != "thinking" {
                                    return None;
                                }
                                let text = block
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .or_else(|| block.get("text").and_then(Value::as_str))
                                    .unwrap_or("");
                                Some((index, text.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (index, text) in thinking_blocks {
                    if self.thinking_seen.contains(&(index as u64)) {
                        continue;
                    }
                    let preview = preview_text(&text, TITLE_PREVIEW_CHARS);
                    let id = self.alloc_id("thinking", None);
                    let entry = TimelineEntry {
                        id,
                        conversation_id: self.conversation_id.clone(),
                        phase: TimelinePhase::Thinking,
                        title: thinking_title(&preview),
                        status: TimelineStatus::Succeeded,
                        started_at: at,
                        ended_at: Some(at),
                        tool_name: None,
                        tool_summary: None,
                        file_path: None,
                        error: None,
                        counts: None,
                        children: Vec::new(),
                        activity: Some(TimelineActivity::Thinking),
                        turn: self.current_turn_number(),
                        details: TimelineDetails {
                            output: Some(bounded_text(&text, DETAIL_TEXT_LIMIT)),
                            ..TimelineDetails::default()
                        },
                        expandable: true,
                        default_expanded: false,
                    };
                    self.add_entry(entry);
                }

                let assistant_text = extract_message_text(message);
                let preview = preview_text(&assistant_text, TITLE_PREVIEW_CHARS);
                let title = if preview.is_empty() { "助手回复".to_owned() } else { preview };
                let id = self.alloc_id("assistant", message_id);
                let entry = TimelineEntry {
                    id,
                    conversation_id: self.conversation_id.clone(),
                    phase: TimelinePhase::AssistantMessage,
                    title,
                    status: TimelineStatus::Succeeded,
                    started_at: at,
                    ended_at: Some(at),
                    tool_name: None,
                    tool_summary: None,
                    file_path: None,
                    error: None,
                    counts: None,
                    children: Vec::new(),
                    activity: Some(TimelineActivity::AssistantMessage),
                    turn: self.current_turn_number(),
                    details: TimelineDetails {
                        output: Some(bounded_text(&assistant_text, DETAIL_TEXT_LIMIT)),
                        ..TimelineDetails::default()
                    },
                    expandable: !assistant_text.trim().is_empty(),
                    default_expanded: false,
                };
                self.add_entry(entry);
                self.thinking_seen.clear();
            }
            _ => {}
        }
    }

    fn start_tool(&mut self, at: Timestamp, tool_call_id: &str, tool_name: &str, args: &Value) {
        let file_paths = if is_file_change_tool(tool_name) { extract_file_paths(args) } else { Vec::new() };
        let id = self.alloc_id("tool", Some(tool_call_id));
        let activity = classify_tool_activity(tool_name);
        let entry = TimelineEntry {
            id,
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::ToolCall,
            title: if tool_name.is_empty() {
                "工具调用".to_owned()
            } else {
                format!("工具：{tool_name}")
            },
            status: TimelineStatus::Running,
            started_at: at,
            ended_at: None,
            tool_name: Some(tool_name.to_owned()),
            tool_summary: summarize_tool_args(args),
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(activity),
            turn: self.current_turn_number(),
            details: tool_details(args, tool_name, &file_paths),
            expandable: true,
            default_expanded: false,
        };
        let slot = self.add_entry(entry);
        self.active_tools.insert(
            tool_call_id.to_owned(),
            ActiveTool { slot, file_paths, tool_name: tool_name.to_owned() },
        );
    }

    fn finish_tool(
        &mut self,
        at: Timestamp,
        tool_call_id: &str,
        tool_name: &str,
        result: &Value,
        is_error: bool,
        duration_ms: Option<u64>,
    ) {
        let active = self.active_tools.remove(tool_call_id);
        let resolved_name = if tool_name.is_empty() {
            active.as_ref().map(|tool| tool.tool_name.clone()).unwrap_or_default()
        } else {
            tool_name.to_owned()
        };
        let (slot, file_paths, started_at) = if let Some(active) = active {
            let started_at = self.entry(active.slot).map(|entry| entry.started_at).unwrap_or(at);
            (active.slot, active.file_paths, started_at)
        } else {
            let started_at = duration_ms
                .and_then(|value| i64::try_from(value).ok())
                .and_then(|value| at.checked_sub(value))
                .unwrap_or(at);
            let id = self.alloc_id("tool", Some(tool_call_id));
            let activity = classify_tool_activity(&resolved_name);
            let entry = TimelineEntry {
                id,
                conversation_id: self.conversation_id.clone(),
                phase: TimelinePhase::ToolCall,
                title: if resolved_name.is_empty() {
                    "工具调用".to_owned()
                } else {
                    format!("工具：{resolved_name}")
                },
                status: TimelineStatus::Running,
                started_at,
                ended_at: None,
                tool_name: Some(resolved_name.clone()),
                tool_summary: None,
                file_path: None,
                error: None,
                counts: None,
                children: Vec::new(),
                activity: Some(activity),
                turn: self.current_turn_number(),
                details: TimelineDetails {
                    source: if resolved_name.is_empty() { None } else { Some(resolved_name.clone()) },
                    ..TimelineDetails::default()
                },
                expandable: true,
                default_expanded: false,
            };
            let slot = self.add_entry(entry);
            (slot, Vec::new(), started_at)
        };

        let ended_at = duration_ms
            .and_then(|value| i64::try_from(value).ok())
            .and_then(|value| started_at.checked_add(value))
            .filter(|value| *value >= started_at)
            .unwrap_or(at);
        let status = if is_error { TimelineStatus::Failed } else { TimelineStatus::Succeeded };
        let error = if is_error {
            let text = text_from_value(result);
            Some(if text.trim().is_empty() {
                "工具执行失败".to_owned()
            } else {
                preview_text(&text, ERROR_PREVIEW_CHARS)
            })
        } else {
            None
        };
        let error_for_entry = error.clone();
        let result_for_detail = text_from_value(result);
        let result_detail = if result_for_detail.trim().is_empty() {
            None
        } else {
            Some(bounded_text(&result_for_detail, DETAIL_TEXT_LIMIT))
        };
        self.with_entry(slot, |entry| {
            entry.status = status;
            entry.ended_at = Some(ended_at);
            entry.error = error_for_entry;
            if entry.tool_name.as_deref().unwrap_or("").is_empty() && !resolved_name.is_empty() {
                entry.tool_name = Some(resolved_name.clone());
                entry.title = format!("工具：{resolved_name}");
            }
            if result_detail.is_some() {
                entry.details.output = result_detail;
            }
            entry.details.error = entry.error.clone();
            entry.expandable = true;
            entry.default_expanded = false;
        });

        if !is_error {
            for path in file_paths {
                let id = self.alloc_id("file", None);
                let path_for_detail = path.clone();
                let file_entry = TimelineEntry {
                    id,
                    conversation_id: self.conversation_id.clone(),
                    phase: TimelinePhase::FileChange,
                    title: format!("文件改动：{path}"),
                    status: TimelineStatus::Succeeded,
                    started_at,
                    ended_at: Some(ended_at),
                    tool_name: if resolved_name.is_empty() { None } else { Some(resolved_name.clone()) },
                    tool_summary: None,
                    file_path: Some(path),
                    error: None,
                    counts: None,
                    children: Vec::new(),
                    activity: Some(TimelineActivity::FileChange),
                    turn: self.current_turn_number(),
                    details: TimelineDetails {
                        files: vec![path_for_detail],
                        source: if resolved_name.is_empty() { None } else { Some(resolved_name.clone()) },
                        ..TimelineDetails::default()
                    },
                    expandable: true,
                    default_expanded: false,
                };
                self.add_entry_under(slot, file_entry);
            }
        }
    }

    fn add_error(&mut self, at: Timestamp, base_title: &str, message: String) -> Slot {
        let (title, error_text) = error_texts(base_title, &message);
        let id = self.alloc_id("error", None);
        let entry = TimelineEntry {
            id,
            conversation_id: self.conversation_id.clone(),
            phase: TimelinePhase::Error,
            title,
            status: TimelineStatus::Failed,
            started_at: at,
            ended_at: Some(at),
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: Some(error_text.clone()),
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::Error),
            turn: self.current_turn_number(),
            details: TimelineDetails { error: Some(error_text), ..TimelineDetails::default() },
            expandable: true,
            default_expanded: true,
        };
        self.add_entry(entry)
    }

    fn update_error_entry(&mut self, slot: Slot, at: Timestamp, base_title: &str, message: &str) {
        let (title, error_text) = error_texts(base_title, message);
        self.with_entry(slot, |entry| {
            entry.title = title;
            entry.error = Some(error_text.clone());
            entry.status = TimelineStatus::Failed;
            entry.ended_at = Some(at);
            entry.details.error = Some(error_text);
            entry.expandable = true;
            entry.default_expanded = true;
        });
    }
}

/// 有界文本（保留换行，只按字符数截断；不写全文）。
fn bounded_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// 解析真实 pi 的 `/skill:name` 展开块：`<skill name="..." location="...">\n...\n</skill>`。
/// 返回 `(技能名, 位置, 正文)`。
fn parse_skill_block(text: &str) -> Option<(String, String, String)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix("<skill name=\"")?;
    let (name, rest) = rest.split_once('"')?;
    if name.trim().is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("location=\"")?;
    let (location, rest) = rest.split_once('"')?;
    let rest = rest.trim_start().strip_prefix('>')?;
    let body = match rest.split_once("</skill>") {
        Some((body, _after)) => body.trim_start_matches('\n').trim_end(),
        None => rest.trim(),
    };
    Some((name.to_owned(), location.to_owned(), body.to_owned()))
}

/// 把真实 pi 工具名映射到活动级类别（phase 仍保持 ToolCall 以兼容既有 UI/测试）。
fn classify_tool_activity(tool_name: &str) -> TimelineActivity {
    let normalized = tool_name.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "bash" | "powershell" | "shell" | "exec" | "terminal" | "command" | "run_command" | "execute"
        | "run_shell_command" | "bash_execution" => TimelineActivity::Shell,
        "read" | "read_file" | "readfile" | "grep" | "find" | "ls" | "glob" | "search" | "view" | "cat"
        | "list_dir" | "list_files" => TimelineActivity::Read,
        "write" | "write_file" | "create_file" | "createfile" => TimelineActivity::Write,
        "edit"
        | "apply_patch"
        | "str_replace"
        | "str_replace_editor"
        | "multi_edit"
        | "edit_file"
        | "delete_file"
        | "move_file"
        | "notebook_edit"
        | "replace_file_content"
        | "multi_replace_file_content" => TimelineActivity::Edit,
        "skill" | "use_skill" | "load_skill" | "skill_command" => TimelineActivity::Skill,
        "task" | "subagent" | "spawn_agent" | "agent" | "delegate" | "dispatch_agent" | "subagent_task"
        | "run_subagent" => TimelineActivity::Subagent,
        "computer" | "computer_use" | "computeruse" | "screenshot" | "click" | "double_click"
        | "right_click" | "type_text" | "type" | "key_press" | "key" | "mouse_move" | "scroll" | "drag"
        | "wait" | "desktop" | "screen" | "open_app" => TimelineActivity::ComputerUse,
        other => {
            if other.starts_with("computer_") || other.starts_with("computeruse") {
                TimelineActivity::ComputerUse
            } else if other.starts_with("subagent") || other.ends_with("_subagent") {
                TimelineActivity::Subagent
            } else if other.starts_with("edit_") || other.ends_with("_edit") {
                TimelineActivity::Edit
            } else if other.starts_with("read_") || other.starts_with("list_") {
                TimelineActivity::Read
            } else if other.contains("write_file") {
                TimelineActivity::Write
            } else {
                TimelineActivity::ToolCall
            }
        }
    }
}

fn arg_str(args: &Value, keys: &[&str]) -> Option<String> {
    let object = args.as_object()?;
    keys.iter().find_map(|key| object.get(*key).and_then(Value::as_str)).map(str::to_owned)
}

fn tool_details(args: &Value, tool_name: &str, file_paths: &[String]) -> TimelineDetails {
    let activity = classify_tool_activity(tool_name);
    let command = if activity == TimelineActivity::Shell {
        arg_str(args, &["command", "cmd", "script"]).map(|text| bounded_text(&text, COMMAND_DETAIL_LIMIT))
    } else {
        None
    };
    let skill = if activity == TimelineActivity::Skill {
        arg_str(args, &["skill", "skill_name", "name"]).map(|text| bounded_text(&text, 120))
    } else {
        None
    };
    let agent = if activity == TimelineActivity::Subagent {
        arg_str(args, &["agent", "subagent_type", "type", "description", "name"])
            .map(|text| bounded_text(&text, 160))
    } else {
        None
    };
    TimelineDetails {
        input: (!args.is_null()).then(|| args.clone()),
        output: None,
        error: None,
        files: file_paths.to_vec(),
        command,
        skill,
        agent,
        source: if tool_name.is_empty() { None } else { Some(tool_name.to_owned()) },
        payload: None,
    }
}

fn error_texts(base_title: &str, message: &str) -> (String, String) {
    let preview = preview_text(message, ERROR_PREVIEW_CHARS);
    let title = if preview.is_empty() { base_title.to_owned() } else { format!("{base_title}：{preview}") };
    let error_text = if message.trim().is_empty() {
        base_title.to_owned()
    } else {
        preview_text(message, ERROR_DETAIL_PREVIEW_CHARS)
    };
    (title, error_text)
}

fn count_children(children: &[TimelineEntry]) -> TimelineCounts {
    let mut counts = TimelineCounts::default();
    for child in children {
        counts.total = counts.total.saturating_add(1);
        match child.phase {
            TimelinePhase::ToolCall => counts.tools = counts.tools.saturating_add(1),
            TimelinePhase::Error => counts.errors = counts.errors.saturating_add(1),
            TimelinePhase::FileChange => counts.files = counts.files.saturating_add(1),
            _ => {}
        }
        if child.phase != TimelinePhase::Error
            && (child.status == TimelineStatus::Failed || child.error.is_some())
        {
            counts.errors = counts.errors.saturating_add(1);
        }
        let nested = count_children(&child.children);
        counts.total = counts.total.saturating_add(nested.total);
        counts.tools = counts.tools.saturating_add(nested.tools);
        counts.errors = counts.errors.saturating_add(nested.errors);
        counts.files = counts.files.saturating_add(nested.files);
    }
    counts
}

fn message_role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn assistant_stop_reason(message: &Value) -> Option<&str> {
    message.get("stopReason").or_else(|| message.get("stop_reason")).and_then(Value::as_str)
}

fn assistant_error_message(message: &Value) -> Option<String> {
    let value = message.get("errorMessage").or_else(|| message.get("error_message"))?;
    let text = readable_error_message(value);
    let text = text.trim();
    if text.is_empty() { None } else { Some(text.to_owned()) }
}

fn assistant_is_aborted(message: &Value) -> bool {
    match assistant_stop_reason(message) {
        Some(stop_reason) => stop_reason.trim().eq_ignore_ascii_case("aborted"),
        None => assistant_error_message(message)
            .is_some_and(|text| text.eq_ignore_ascii_case("request was aborted")),
    }
}

fn assistant_error_detail(message: &Value) -> Option<String> {
    let stop_reason = assistant_stop_reason(message);
    let error_message = assistant_error_message(message);
    let stop_is_error = stop_reason.is_some_and(|reason| reason.trim().eq_ignore_ascii_case("error"));
    if !stop_is_error && error_message.is_none() {
        return None;
    }
    Some(error_message.unwrap_or_else(|| "模型调用失败".to_owned()))
}

fn extract_message_text(message: &Value) -> String {
    message.get("content").map(text_from_content_value).unwrap_or_default()
}

fn text_from_content_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let text = text_from_content_value(item);
                (!text.is_empty()).then_some(text)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("text");
            if matches!(kind, "text" | "output_text" | "input_text") {
                map.get("text").and_then(Value::as_str).unwrap_or("").to_owned()
            } else if let Some(content) = map.get("content") {
                text_from_content_value(content)
            } else {
                map.get("text").and_then(Value::as_str).unwrap_or("").to_owned()
            }
        }
        _ => String::new(),
    }
}

fn text_from_value(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            if let Some(content) = map.get("content") {
                let text = text_from_content_value(content);
                if !text.is_empty() {
                    return text;
                }
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return text.to_owned();
            }
            if let Some(error) = map.get("error").and_then(Value::as_str) {
                return error.to_owned();
            }
            if let Some(message) = map.get("message").and_then(Value::as_str) {
                return message.to_owned();
            }
            String::new()
        }
        other => text_from_content_value(other),
    }
}

fn describe_error(error: &ErrorEvent) -> (String, String) {
    match error {
        ErrorEvent::Extension { extension_path, event, error } => {
            ("扩展错误".to_owned(), format!("扩展 {extension_path}（{event}）失败：{error}"))
        }
        ErrorEvent::Provider { reason, error } => {
            ("模型错误".to_owned(), provider_error_detail(reason.as_deref(), error.as_deref()))
        }
        ErrorEvent::Other { message } => ("错误".to_owned(), message.clone()),
    }
}

fn provider_error_is_aborted(reason: Option<&str>, error: Option<&str>) -> bool {
    if reason.is_some_and(|reason| reason.trim().eq_ignore_ascii_case("aborted")) {
        return true;
    }
    error
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .is_some_and(|value| error_payload_is_aborted(&value))
}

fn error_payload_is_aborted(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            let stop_is_aborted = map
                .get("stopReason")
                .or_else(|| map.get("stop_reason"))
                .and_then(Value::as_str)
                .is_some_and(|reason| reason.trim().eq_ignore_ascii_case("aborted"));
            stop_is_aborted || map.get("error").is_some_and(error_payload_is_aborted)
        }
        Value::String(text) => text.trim().eq_ignore_ascii_case("aborted"),
        _ => false,
    }
}

fn provider_error_detail(reason: Option<&str>, error: Option<&str>) -> String {
    if let Some(error) = error.map(str::trim).filter(|text| !text.is_empty()) {
        if let Ok(value) = serde_json::from_str::<Value>(error) {
            // 真实 pi 的 error 是完整 AssistantMessage 的 JSON；只认错误字段，
            // 优先 errorMessage，且绝不读取 content（正文）或把原始 JSON 当错误文案。
            let extracted = readable_error_message(&value);
            if !extracted.is_empty() {
                return extracted;
            }
        } else {
            return error.to_owned();
        }
    }
    if let Some(reason) = reason.map(str::trim).filter(|text| !text.is_empty()) {
        if !reason.eq_ignore_ascii_case("error") && !reason.eq_ignore_ascii_case("aborted") {
            return reason.to_owned();
        }
    }
    "模型调用失败".to_owned()
}

fn readable_error_message(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(items) => items
            .iter()
            .map(readable_error_message)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            // 顺序固定：先 AssistantMessage.errorMessage，再常见错误字段；刻意忽略 content。
            for key in ["errorMessage", "error_message", "message", "error", "detail", "text"] {
                if let Some(inner) = map.get(key) {
                    let text = readable_error_message(inner);
                    if !text.is_empty() {
                        return text;
                    }
                }
            }
            String::new()
        }
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => String::new(),
    }
}

fn thinking_title(preview: &str) -> String {
    if preview.is_empty() { "思考".to_owned() } else { format!("思考：{preview}") }
}

fn preview_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        // 省略号计入预算，保证标题长度不超过 max_chars。
        let mut cut: String = collapsed.chars().take(max_chars - 1).collect();
        cut.push('…');
        cut
    }
}

fn append_preview(text: &mut String, delta: &str, max_chars: usize) {
    let mut remaining = max_chars.saturating_sub(text.chars().count());
    if remaining == 0 {
        return;
    }
    for character in delta.chars() {
        if remaining == 0 {
            break;
        }
        text.push(if character.is_whitespace() { ' ' } else { character });
        remaining -= 1;
    }
}

fn is_file_change_tool(tool_name: &str) -> bool {
    let normalized = tool_name.to_ascii_lowercase().replace('-', "_");
    matches!(
        normalized.as_str(),
        "edit"
            | "write"
            | "apply_patch"
            | "str_replace"
            | "create_file"
            | "write_file"
            | "edit_file"
            | "delete_file"
            | "move_file"
            | "multi_edit"
            | "notebook_edit"
            | "replace_file_content"
            | "multi_replace_file_content"
    ) || normalized.starts_with("edit_")
        || normalized.ends_with("_edit")
        || normalized.contains("write_file")
}

fn extract_file_paths(args: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    let Some(object) = args.as_object() else {
        return paths;
    };
    for key in
        ["path", "file_path", "filePath", "file", "filename", "target_file", "target", "paths", "files"]
    {
        if let Some(value) = object.get(key) {
            collect_paths(value, &mut paths);
        }
    }
    for key in ["patch", "input", "patchText"] {
        if let Some(text) = object.get(key).and_then(Value::as_str) {
            for line in text.lines() {
                let trimmed = line.trim_start();
                for prefix in ["*** Update File:", "*** Add File:", "*** Delete File:", "*** Move to:"] {
                    if let Some(rest) = trimmed.strip_prefix(prefix) {
                        push_unique_path(&mut paths, rest.trim());
                    }
                }
            }
        }
    }
    paths
}

fn collect_paths(value: &Value, paths: &mut Vec<String>) {
    match value {
        Value::String(text) => push_unique_path(paths, text.trim()),
        Value::Array(items) => {
            for item in items {
                collect_paths(item, paths);
            }
        }
        Value::Object(map) => {
            for key in ["path", "file_path", "filePath", "file", "filename", "target_file", "target"] {
                if let Some(inner) = map.get(key) {
                    collect_paths(inner, paths);
                }
            }
        }
        _ => {}
    }
}

fn push_unique_path(paths: &mut Vec<String>, path: &str) {
    if !path.is_empty() && !paths.iter().any(|existing| existing == path) {
        paths.push(path.to_owned());
    }
}

fn summarize_tool_args(args: &Value) -> Option<String> {
    let text = match args {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            const KEYS: [&str; 9] =
                ["command", "cmd", "path", "file_path", "filePath", "pattern", "query", "url", "prompt"];
            KEYS.iter()
                .find_map(|key| map.get(*key).and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| serde_json::to_string(args).unwrap_or_else(|_| String::from("{}")))
        }
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let preview = preview_text(&text, SUMMARY_PREVIEW_CHARS);
    if preview.is_empty() { None } else { Some(preview) }
}
