//! 会话领域类型：对话条目、回合报告、交互/审批、选项、快照与事件。
//!
//! 这些类型是 `just-session` 对 UI（just-chat-ui / just-app）与后续工作流网关（JA-18）的
//! 稳定公共边界；全部可 serde 序列化以便持久化与事件重放。

use std::path::PathBuf;

use just_contracts::{
    ApprovalStatus, ConversationMeta, ConversationStatus, GoalOperation, GoalView, Id, ModelSpec,
    PermissionPreset, PromptPreset, ProviderProfile, RewindMarker, RewindResult, RewindState, SendMode,
    Timestamp,
};
use just_settings::ToolKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 回合的单调递增编号（每个对话内从 1 开始）。
pub type TurnId = u64;

/// 按对话注入的 pi 运行时选项（供 JA-18 工作流扩展与隐藏上下文桥使用）。
///
/// 默认全空，保持既有 just-session 行为不变。选项在下次启动该对话的 pi 子进程时生效；
/// 修改选项会安全关闭空闲的旧进程，使下一次发送按新配置启动（同一 session_file 续聊）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConversationRuntimeOptions {
    /// 额外加载的 pi 扩展路径（以 --extension/-e 追加；权限门始终存在）。
    #[serde(default)]
    pub extensions: Vec<PathBuf>,
    /// 追加到 pi 子进程的环境变量（不覆盖宿主其它变量）。
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// 追加到 pi CLI 的额外参数（例如 --no-skills、--skill <path>）。
    #[serde(default)]
    pub extra_args: Vec<String>,
}

impl ConversationRuntimeOptions {
    /// 追加一个扩展路径。
    pub fn with_extension(mut self, path: impl Into<PathBuf>) -> Self {
        self.extensions.push(path.into());
        self
    }

    /// 追加一个环境变量。
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// 追加一个 CLI 参数（按顺序）。
    pub fn with_extra_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.extra_args.extend(args.into_iter().map(Into::into));
        self
    }

    /// 合并 base 与 overlay：extensions 去重保序（base→overlay），env 同名 overlay 覆盖 base，
    /// extra_args 直接拼接（base→overlay）。
    pub fn merge(base: &Self, overlay: &Self) -> Self {
        let mut extensions = Vec::with_capacity(base.extensions.len() + overlay.extensions.len());
        for path in base.extensions.iter().chain(overlay.extensions.iter()) {
            if !extensions.contains(path) {
                extensions.push(path.clone());
            }
        }
        let mut env: Vec<(String, String)> = base.env.clone();
        for (key, value) in &overlay.env {
            if let Some(existing) = env.iter_mut().find(|(existing_key, _)| existing_key == key) {
                existing.1 = value.clone();
            } else {
                env.push((key.clone(), value.clone()));
            }
        }
        let mut extra_args = base.extra_args.clone();
        extra_args.extend(overlay.extra_args.iter().cloned());
        Self { extensions, env, extra_args }
    }
}

/// 文本条目（助手正文 / 折叠思考）的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    /// 正在流式生成。
    Streaming,
    /// 正常完成。
    Complete,
    /// 被取消（用户停止或 pi aborted）。
    Cancelled,
    /// 回合因进程退出/中断未完成。
    Interrupted,
    /// 出错结束。
    Error,
}

impl EntryStatus {
    /// 中文状态标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Streaming => "生成中",
            Self::Complete => "已完成",
            Self::Cancelled => "已取消",
            Self::Interrupted => "已中断",
            Self::Error => "出错",
        }
    }

    /// 是否仍可能变化。
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Streaming)
    }
}

/// 工具调用卡片的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// 已开始，等待结果。
    Running,
    /// 成功结束。
    Succeeded,
    /// 工具报告 isError / 执行失败。
    Failed,
    /// 被取消/拒绝。
    Cancelled,
    /// 回合被进程退出中断。
    Interrupted,
}

impl ToolStatus {
    /// 中文状态标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Succeeded => "已完成",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
            Self::Interrupted => "已中断",
        }
    }

    /// 是否仍可能变化。
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// 系统提示/错误通知的级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    /// 普通信息（重试、压缩等）。
    Info,
    /// 警告（权限策略拒绝、可恢复问题）。
    Warning,
    /// 错误（模型/扩展/进程/解析错误）。
    Error,
}

/// 对话记录中的一条条目，按发生顺序排列；同一 `id` 的条目会在流式过程中原地更新。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEntry {
    /// 用户消息（由本服务发送时立即插入，不等待 pi 回显）。
    User {
        /// 条目标识。
        id: String,
        /// 所属回合。
        turn_id: TurnId,
        /// 用户输入原文。
        text: String,
        /// 创建时间（UTC 毫秒）。
        at_ms: Timestamp,
    },
    /// 助手正文（流式时原地更新；`message_end` 以 pi 的最终消息为准）。
    Assistant {
        /// 条目标识。
        id: String,
        /// 所属回合。
        turn_id: TurnId,
        /// 当前正文。
        text: String,
        /// 当前状态。
        status: EntryStatus,
        /// 创建时间（UTC 毫秒）。
        at_ms: Timestamp,
        /// 最后更新时间（UTC 毫秒）。
        updated_at: Timestamp,
    },
    /// 思考块（可折叠展示）。
    Thinking {
        /// 条目标识。
        id: String,
        /// 所属回合。
        turn_id: TurnId,
        /// 思考文本。
        text: String,
        /// 当前状态。
        status: EntryStatus,
        /// 创建时间（UTC 毫秒）。
        at_ms: Timestamp,
        /// 最后更新时间（UTC 毫秒）。
        updated_at: Timestamp,
    },
    /// 工具调用卡。
    ToolCall {
        /// 条目标识。
        id: String,
        /// 所属回合。
        turn_id: TurnId,
        /// pi 的 toolCallId。
        tool_call_id: String,
        /// 工具名（如 bash / write / edit）。
        name: String,
        /// 原始参数 JSON。
        arguments: Value,
        /// 有界的中文/人类可读摘要（最多 160 字）。
        summary: String,
        /// 当前状态。
        status: ToolStatus,
        /// 工具输出/部分输出的可读文本（有界，最多 20000 字）。
        result_text: Option<String>,
        /// 失败时的错误摘要。
        error: Option<String>,
        /// pi 报告的耗时（毫秒）。
        duration_ms: Option<u64>,
        /// 创建时间（UTC 毫秒）。
        at_ms: Timestamp,
        /// 最后更新时间（UTC 毫秒）。
        updated_at: Timestamp,
    },
    /// 系统提示/错误通知（不是用户或助手气泡）。
    Notice {
        /// 条目标识。
        id: String,
        /// 所属回合；会话级提示可为空。
        turn_id: Option<TurnId>,
        /// 级别。
        level: NoticeLevel,
        /// 中文文本。
        text: String,
        /// 创建时间（UTC 毫秒）。
        at_ms: Timestamp,
    },
}

impl TranscriptEntry {
    /// 条目的稳定 id。
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::Thinking { id, .. }
            | Self::ToolCall { id, .. }
            | Self::Notice { id, .. } => id,
        }
    }

    /// 所属回合（Notice 可为空）。
    pub fn turn_id(&self) -> Option<TurnId> {
        match self {
            Self::User { turn_id, .. }
            | Self::Assistant { turn_id, .. }
            | Self::Thinking { turn_id, .. }
            | Self::ToolCall { turn_id, .. } => Some(*turn_id),
            Self::Notice { turn_id, .. } => *turn_id,
        }
    }

    /// 是否是用户可见的聊天消息（用户/助手正文）。
    pub fn is_chat_message(&self) -> bool {
        matches!(self, Self::User { .. } | Self::Assistant { .. })
    }
}

/// 回合结果类型定义在 `just-contracts`（`ConversationMeta.last_turn_outcome` 需要持久化它）；
/// 这里重新导出以保持 `just_session::TurnOutcome` 的既有导入路径不变。
pub use just_contracts::TurnOutcome;

/// 一次权限审批的元数据（挂在 `PendingInteraction` 上）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApproval {
    /// 审批请求 id（与 pi interaction id 相同，也是 `ApprovalBroker` 的请求 id）。
    pub request_id: String,
    /// 归一后的工具类别（来自 just-settings 的 ToolKind 映射）。
    pub tool: ToolKind,
    /// pi 原始工具名。
    pub tool_name: String,
    /// 策略给出的中文原因（来自 just-settings explain_tool_request）。
    pub reason_zh: String,
    /// 影响目标的中文摘要（路径/命令/工具名，最多 160 字）。
    pub target_summary: String,
    /// 审批请求当前状态（挂起时是 Pending）。
    pub status: ApprovalStatus,
}

/// 一个等待用户回答的 pi 扩展 UI 交互（审批确认或 select/confirm/input/editor 追问）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInteraction {
    /// 所属对话。
    pub conversation_id: Id,
    /// pi 交互 id（应答时原样回传）；权限审批时与 `request_id` 相同。
    pub interaction_id: String,
    /// pi 的 method 字符串（select / confirm / input / editor）。
    pub method: String,
    /// 标题（中文）。
    pub title: String,
    /// 正文/消息（权限确认时为内部结构化载荷，UI 应优先渲染 `approval`）。
    pub message: String,
    /// select 的选项。
    pub options: Vec<String>,
    /// input 的占位提示。
    pub placeholder: Option<String>,
    /// editor 的预填内容。
    pub prefill: Option<String>,
    /// pi 侧超时毫秒数（若提供，由 pi 自动解决）。
    pub timeout_ms: Option<u64>,
    /// 权限审批元数据；普通追问为 `None`。
    pub approval: Option<PendingApproval>,
    /// 创建时间（UTC 毫秒）。
    pub created_at: Timestamp,
}

impl PendingInteraction {
    /// 是否是权限审批请求（UI 可显示允许一次/本会话/始终/拒绝）。
    pub fn is_approval(&self) -> bool {
        self.approval.is_some()
    }

    /// 供 UI 使用的中文标题。
    pub fn display_title(&self) -> String {
        match &self.approval {
            Some(approval) => format!("权限确认：{}", approval.tool_name),
            None => {
                if self.title.trim().is_empty() {
                    "需要你的回答".to_owned()
                } else {
                    self.title.clone()
                }
            }
        }
    }
}

/// 一次回合的报告：完成/中止/中断/失败时会话产生终态；等待交互时也可作为阶段快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReport {
    /// 所属对话。
    pub conversation_id: Id,
    /// 回合 id（对话内单调递增）。
    pub turn_id: TurnId,
    /// 触发本回合的用户消息原文。
    pub user_text: String,
    /// 当前/最终结果。
    pub outcome: TurnOutcome,
    /// 本回合助手最终文本（按完成顺序以空行连接；不含思考/工具内容）。
    pub assistant_text: String,
    /// 当前待回答的交互（含权限审批）。
    pub pending_interactions: Vec<PendingInteraction>,
    /// 回合失败/中断/错误时的中文说明。
    pub error: Option<String>,
    /// 开始时间（UTC 毫秒）。
    pub started_at: Timestamp,
    /// 最后更新时间（UTC 毫秒）。
    pub updated_at: Timestamp,
}

/// 停止请求的回执。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StopStatus {
    /// 当前没有活动回合。
    NoActiveTurn,
    /// 已向 pi 发送 abort，等待 `agent_settled` 或进程退出。
    Requested {
        /// 被请求停止的回合 id。
        turn_id: TurnId,
    },
}

/// 聊天消息角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    /// 用户。
    User,
    /// 助手。
    Assistant,
}

/// 从对话条目提取的完整聊天消息（User/Assistant 正文，不含工具/思考/提示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// 条目 id。
    pub id: String,
    /// 所属回合。
    pub turn_id: TurnId,
    /// 角色。
    pub role: MessageRole,
    /// 文本。
    pub text: String,
    /// 状态。
    pub status: EntryStatus,
    /// 创建时间（UTC 毫秒）。
    pub at_ms: Timestamp,
}

/// 会话的模型/提示词/权限可选项与当前选择（供 UI 下拉与工作流层读取）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOptions {
    /// 当前工作区允许且启用的模型。
    pub models: Vec<ModelSpec>,
    /// 全部提供商配置（用于模型菜单展示名称与 API 类型）。
    pub providers: Vec<ProviderProfile>,
    /// 全部提示词预设（含内置 Just 默认）。
    pub prompt_presets: Vec<PromptPreset>,
    /// 会话显式模型的本地 `ModelSpec.id`；`None` 表示使用 pi/全局默认。
    pub selected_model: Option<String>,
    /// 会话显式思考档位（ThinkingLevel 字符串）；`None` 表示默认。
    pub selected_thinking: Option<String>,
    /// 会话显式提示词预设 id；`None` 表示继承工作区/全局默认。
    pub selected_prompt_preset: Option<String>,
    /// 按四层优先级实际生效的提示词预设 id。
    pub resolved_prompt_preset_id: String,
    /// 会话自身权限预设（生效值）。
    pub permission: PermissionPreset,
    /// 全局默认权限预设（新会话默认值）。
    pub default_permission: PermissionPreset,
}

/// 会话快照：UI 首次打开或重连时用于一次拿到完整状态；之后通过事件增量更新。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// 会话元数据（store 的 ConversationMeta 真源）。
    pub conversation: ConversationMeta,
    /// 完整对话条目（用户/助手/思考/工具/提示）。
    pub entries: Vec<TranscriptEntry>,
    /// 对话运行状态。
    pub status: ConversationStatus,
    /// 最近一次回合报告（可能是运行中/等待交互/终态）。
    pub last_turn: Option<TurnReport>,
    /// 当前待回答的交互。
    pub pending_interactions: Vec<PendingInteraction>,
    /// 事件日志已分配的最大序号（用于 `events_since` 增量重放）。
    pub latest_event_seq: u64,
    /// pi 子进程当前是否在运行。
    pub process_running: bool,
    /// 当前目标（每会话至多一个；无目标为 None）。`activation` 为进程本地激活位。
    #[serde(default)]
    pub goal: Option<GoalView>,
    /// 回退状态（已撤回条目 + 未加载轮次）。
    #[serde(default)]
    pub rewind: RewindState,
}

/// 会话事件类别。事件按 `seq` 单调递增；既有全量快照，也可通过订阅或 `events_since` 增量消费。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEventKind {
    /// 会话元数据变化（重命名、置顶、归档、模型/思考/提示词/权限切换等）。
    ConversationUpdated {
        /// 更新后的元数据。
        conversation: ConversationMeta,
    },
    /// 新增或更新一个条目（流式文本/思考、工具状态、完成终稿都通过它原地 upsert）。
    EntryUpserted {
        /// 最新条目快照。
        entry: TranscriptEntry,
    },
    /// 删除一个条目（例如空的流式助手占位）。
    EntryRemoved {
        /// 被删除的条目 id。
        entry_id: String,
    },
    /// 回合状态/报告变化（运行中、等待交互、完成、中止、中断、失败）。
    TurnChanged {
        /// 最新回合报告。
        turn: TurnReport,
    },
    /// 出现新的待回答交互（含权限审批）。
    InteractionPending {
        /// 交互详情。
        interaction: PendingInteraction,
    },
    /// 交互已回答/失效/取消。
    InteractionResolved {
        /// 被解决的交互 id。
        interaction_id: String,
        /// 结果的简短中文/机器说明（例如 `approved_once`、`denied`、`cancelled`、`expired`）。
        resolution: String,
    },
    /// 对话运行状态变化（与 `ConversationStatus` 同步）。
    StatusChanged {
        /// 新状态。
        status: ConversationStatus,
    },
    /// pi 子进程退出（正常/异常；若跑了回合则同时会有一个 Interrupted 的 TurnChanged）。
    ProcessExited {
        /// 退出码（若有）。
        code: Option<i32>,
        /// 退出码是否为 0。
        success: bool,
        /// 若打断了正在运行的回合，其 id。
        interrupted_turn: Option<TurnId>,
    },
    /// 会话级错误通知（持久化失败、启动失败等；不是 pi 回合终态）。
    Error {
        /// 中文错误说明。
        message: String,
    },
    /// 会话被显式关闭（pi 进程清理完成，历史仍保留可重开）。
    SessionClosed,
    /// 对话被删除（会话状态与 pi 会话文件不再由本服务使用）。
    ConversationDeleted,
    /// 目标状态变化（创建/编辑/暂停/恢复/完成/阻塞/清空/回合计数/停用续跑）。`goal` 为最新视图，
    /// 清空后为 None。
    GoalChanged {
        /// 变更动词。
        operation: GoalOperation,
        /// 最新目标视图；清空后为 None。
        goal: Option<GoalView>,
    },
    /// 对话回退已应用（隐藏集合、目标原文、会话路径切换与文件恢复结果）。
    RewindApplied {
        /// 回退结果（与 `rewind_conversation` 返回值一致）。
        result: RewindResult,
    },
    /// 某个 Hook handler 开始运行（ChatView 运行区显示）。
    HookStarted {
        /// 所属对话。
        conversation_id: String,
        /// 本次 Hook 运行 id（同一 handler 的一次执行）。
        run_id: String,
        /// Codex 事件名（如 PreToolUse）。
        event: String,
        /// handler 的 statusMessage（若有）。
        status_message: Option<String>,
    },
    /// 某个 Hook handler 结束（ChatView 据此延迟移除运行区、必要时写入历史）。
    HookCompleted {
        /// 所属对话。
        conversation_id: String,
        /// 本次 Hook 运行 id。
        run_id: String,
        /// Codex 事件名。
        event: String,
        /// completed / blocked / failed / stopped。
        status: String,
        /// 墙钟耗时（毫秒）。
        duration_ms: u64,
        /// 摘要/原因/错误（若有；仅非空且有输出时进入历史）。
        summary: Option<String>,
    },
    /// Hook 产生的用户可见通知（warning / stop / feedback / hook context / error）。
    HookNotice {
        /// 所属对话。
        conversation_id: String,
        /// 关联的 Hook 运行 id（若有）。
        run_id: Option<String>,
        /// 关联的 Codex 事件名（若有）。
        event: Option<String>,
        /// warning / stop / feedback / hook_context / error。
        kind: String,
        /// 通知文本。
        text: String,
    },
}

/// 发送请求被 pi / 服务真实处置的结果。
///
/// 来自 pi `response.data.disposition`（`started` / `queued` / `handled`）与本服务的运行中判定：
/// - `Started`：空闲发送，已开始新回合；
/// - `Steered`：运行中按“引导”送入 pi（streamingBehavior=steer，pi 返回 queued）；
/// - `Queued`：运行中按“排队”送入 pi（streamingBehavior=followUp，pi 返回 queued）；
/// - `Handled`：pi 把文本当作扩展命令处理（没有开始/排队回合）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendDisposition {
    /// 已开始新回合。
    Started,
    /// 已排入队列（followUp）。
    Queued,
    /// 已作为引导插话（steer）。
    Steered,
    /// pi 已当作扩展命令处理，未进入回合。
    Handled,
}

/// 子代理工具审批的放行决策：由 [`SubagentPermissionGate`] 返回。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentPermissionDecision {
    /// 钩子明确允许本次工具调用（不弹 UI、直接放行）。
    Allow,
    /// 钩子明确拒绝（自动拒绝并返回中文原因）。
    Deny,
    /// 未决定；子代理内按自动拒绝处理（不可弹父会话 UI）。
    Undecided,
}

/// 子代理审批门：在权限策略判定为 `Pending` 时询问；子代理内永远不允许弹宿主审批 UI。
///
/// `just-subagents` 用 `SubagentLifecycleHooks::on_permission_request` 实现并在创建
/// `SubagentManager` 时安装；lead 合并 01 时由 HookRuntime 适配层替换/实现。
pub trait SubagentPermissionGate: Send + Sync {
    /// 判断一次工具调用是否可被钩子放行；`Allow` 放行，其余一律自动拒绝。
    fn decide(
        &self,
        conversation_id: &str,
        tool_name: &str,
        path: Option<&str>,
        command: Option<&str>,
    ) -> SubagentPermissionDecision;
}

impl SendDisposition {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Started => "已开始",
            Self::Queued => "已排队",
            Self::Steered => "已引导",
            Self::Handled => "已处理（扩展命令）",
        }
    }
}

/// `send_with_mode` 的回执：沿用 TurnId，并补充 UI 需要的处置与模式。
///
/// `turn_id` 的语义：
/// - `Started`：新创建的回合 id；
/// - `Steered` / `Queued`：当前活动回合的 id（消息被送入该回合的 pi 运行）；
/// - `Handled`：为空闲发送时已回滚的分配编号（不代表存在回合）；运行中则为当前回合 id。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendReceipt {
    /// 回合 id（见类型文档中的各处置语义）。
    pub turn_id: TurnId,
    /// 调用方选择的模式。
    pub mode: SendMode,
    /// 真实处置。
    pub disposition: SendDisposition,
}

/// 新对话弹窗需要的“Agent 预设（PromptPreset）列表 + 当前默认解析结果”。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewConversationPresetOptions {
    /// 全部可用预设（内置“Just 默认”在前）。
    pub prompt_presets: Vec<PromptPreset>,
    /// 全局默认预设 id（未设置/失效为 None）。
    pub global_default_prompt_preset: Option<Id>,
    /// 工作区默认预设 id（未设置/失效/无工作区为 None）。
    pub workspace_default_prompt_preset: Option<Id>,
    /// 按真实优先级（工作区默认 > 全局默认 > Just 默认）解析出的默认预设 id。
    pub resolved_default_prompt_preset_id: Id,
    /// 新对话默认权限（来自全局设置）。
    pub default_permission: PermissionPreset,
}

/// `fork_conversation` 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkConversationResult {
    /// 新建的分叉会话（新 Session ID、同工作区、标题“原名 · 分叉”、配置已复制）。
    pub conversation: ConversationMeta,
    /// 是否复制了真实的 pi 会话日志（源会话没有 pi session 文件时为 false，新会话仍已创建但为空）。
    pub pi_session_copied: bool,
    /// 中文说明（例如源会话从未启动、因此分叉为空会话）。
    pub note_zh: Option<String>,
}

/// 回退审计历史：完整条目（含被撤回内容）+ append-only 回退标记。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RewindHistory {
    /// 所属对话。
    pub conversation_id: Id,
    /// 全部条目（append 顺序，包含已隐藏内容）。
    pub entries: Vec<TranscriptEntry>,
    /// 当前被隐藏（已回退）的条目 id。
    pub hidden_entry_ids: Vec<String>,
    /// 全部回退标记（append 顺序）。
    pub markers: Vec<RewindMarker>,
}

/// 一条会话事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEvent {
    /// 所属对话。
    pub conversation_id: Id,
    /// 对话内单调递增序号；`events_since(after_seq)` 使用它。
    pub seq: u64,
    /// 产生时间（UTC 毫秒）。
    pub at_ms: Timestamp,
    /// 事件内容。
    pub kind: SessionEventKind,
}
