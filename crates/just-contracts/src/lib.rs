//! Just Agent 的共享领域类型（Phase 1）。
//!
//! 本 crate 是跨 crate 公共契约的唯一真源：只放 serde 可序列化的数据与少量纯显示辅助，
//! 不做 IO、不访问数据库、不实现业务。修改任何公共类型前须经协调者批准，详见 README。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::fmt;

mod goal;
mod rewind;

pub use goal::{
    DEFAULT_GOAL_MAX_ROUNDS, GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS, Goal, GoalActivation, GoalBlockReason,
    GoalHistoryEntry, GoalOperation, GoalPhase, GoalView, MAX_GOAL_MAX_ROUNDS, MIN_GOAL_MAX_ROUNDS,
    goal_view, normalize_goal_max_rounds, normalize_goal_objective,
};
pub use rewind::{
    MAX_CHECKPOINT_FILE_BYTES, MAX_REWIND_FILE_CHECKPOINTS, RewindFileAction, RewindFileChange,
    RewindFileFailure, RewindFilePreview, RewindFileReport, RewindFileSkip, RewindGhostRound, RewindMarker,
    RewindMode, RewindPreview, RewindResult, RewindState,
};

/// 不透明 UTF-8 标识符。调用方不得解析其内部结构。
pub type Id = String;

/// UTC 毫秒时间戳（Unix epoch 起）。
pub type Timestamp = i64;

/// 所有服务结果的统一错误类型。
pub type ServiceResult<T> = Result<T, ServiceError>;

// ---------------------------------------------------------------------------
// 工作区
// ---------------------------------------------------------------------------

/// 工作区图标名最大字符数（Lucide 图标名，小写 kebab）。
pub const MAX_WORKSPACE_ICON_CHARS: usize = 64;

/// 工作区自定义颜色：只接受 `#RRGGBB`（去掉首尾空白后校验），统一规范化为大写形式。
///
/// 空串、缺少 `#`、长度不为 7 或含非十六进制字符都返回 `InvalidInput`。
pub fn normalize_workspace_color(raw: &str) -> ServiceResult<String> {
    let trimmed = raw.trim();
    let Some(hex) = trimmed.strip_prefix('#') else {
        return Err(ServiceError::invalid_input("工作区颜色必须是 #RRGGBB 形式"));
    };
    if hex.len() != 6 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(ServiceError::invalid_input("工作区颜色必须是 #RRGGBB 形式（6 位十六进制）"));
    }
    Ok(format!("#{}", hex.to_ascii_uppercase()))
}

/// 工作区自定义图标名：Lucide 图标名，小写 kebab（只允许 `[a-z0-9-]`，长度最多 64）。
///
/// `None` 或去空白后的空串归一为 `None`（表示未设置）。非法字符或超长返回 `InvalidInput`。
pub fn normalize_workspace_icon(raw: Option<&str>) -> ServiceResult<Option<String>> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > MAX_WORKSPACE_ICON_CHARS {
        return Err(ServiceError::invalid_input(format!(
            "工作区图标名过长：最多 {MAX_WORKSPACE_ICON_CHARS} 个字符"
        )));
    }
    if !value.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-') {
        return Err(ServiceError::invalid_input(
            "工作区图标名只能包含小写字母、数字和连字符（Lucide 名称，如 folder-open）",
        ));
    }
    Ok(Some(value.to_owned()))
}

/// 一个本地工作区（项目）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Workspace {
    /// 不透明工作区 ID。
    pub id: Id,
    /// 工作区根目录路径。
    pub path: String,
    /// 侧栏显示名称。
    pub display_name: String,
    /// 用户是否已信任该工作区。
    pub trusted: bool,
    /// 是否固定在侧栏顶部。
    pub pinned: bool,
    /// 最近打开时间；从未打开为空。
    pub last_opened_at: Option<Timestamp>,
    /// 自定义颜色（`#RRGGBB`，存储为规范大写）；`None` 表示使用默认颜色。
    #[serde(default)]
    pub color: Option<String>,
    /// 自定义 Lucide 图标名（小写 kebab，≤64）；`None` 表示使用默认图标。
    #[serde(default)]
    pub icon: Option<String>,
}

// ---------------------------------------------------------------------------
// 对话元数据
// ---------------------------------------------------------------------------

/// 对话的来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConversationOrigin {
    /// 侧栏中的主对话。
    #[default]
    Main,
    /// 从某条主对话的某个条目派生的侧边对话。
    Side {
        /// 原始主对话 ID。
        origin_conversation_id: Id,
        /// 分叉点条目的 ID；为空表示从末尾开始。
        #[serde(default)]
        after_entry_id: Option<String>,
    },
    /// 由主对话派生的子代理对话。
    Subagent,
}

/// 对话运行状态机。合法主线：Idle → Starting → Running → Stopping → Idle；
/// 审批时为 WaitingApproval；异常 Error；挂起/恢复为 Suspended → Starting。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    #[default]
    Idle,
    Starting,
    Running,
    WaitingApproval,
    Stopping,
    Error,
    Suspended,
}

impl ConversationStatus {
    /// 中文状态名，供 UI 直接显示。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Starting => "启动中",
            Self::Running => "运行中",
            Self::WaitingApproval => "等待审批",
            Self::Stopping => "停止中",
            Self::Error => "出错",
            Self::Suspended => "已挂起",
        }
    }
}

/// 对话列表与顶部栏需要的最小元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConversationMeta {
    pub id: Id,
    /// 所属工作区；未绑定工作区的对话为空。
    pub workspace_id: Option<Id>,
    pub title: String,
    /// pi 会话文件路径（如有）。
    pub session_path: Option<String>,
    pub prompt_preset_id: Option<Id>,
    /// 模型引用（ModelSpec.id）。
    pub model_ref: Option<String>,
    /// 思考强度；空为使用默认。取值见 ThinkingLevel。
    pub thinking: Option<String>,
    /// 本会话的权限预设；默认应为 FullAccess。
    pub permission: PermissionPreset,
    /// 本会话是否开启电脑操作；默认 false。
    pub computer_use: bool,
    pub origin: ConversationOrigin,
    pub pinned: bool,
    pub archived: bool,
    pub status: ConversationStatus,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// 是否被标记为未读（默认 false；打开或手动标记已读后清除）。
    #[serde(default)]
    pub unread: bool,
    /// 持久化的“最后一回合结果”，用于会话行状态点。
    ///
    /// 取值来自 `TurnOutcome`：Completed / Failed / Interrupted / Aborted / WaitingForInteraction；
    /// 回合运行中（Running）时保留上一次终态或 `None`（运行中由 `status` 判断，不写 Running）。
    /// 旧库升级后默认为 `None`（从未运行）。
    #[serde(default)]
    pub last_turn_outcome: Option<TurnOutcome>,
}

// ---------------------------------------------------------------------------
// 回合结果
// ---------------------------------------------------------------------------

/// 回合的当前/最终状态。只有 `Completed`（agent_settled 且 aborted=false）是成功终态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    /// 回合正在运行（不是可等待结果）。
    Running,
    /// 回合挂起，等待用户回答审批或追问（respond 后继续；不是终态）。
    WaitingForInteraction,
    /// 唯一成功终态：pi 发出 `agent_settled { aborted: false }`。
    Completed,
    /// pi 发出 `agent_settled { aborted: true }`（用户停止或 pi 主动中止）。
    Aborted,
    /// pi 进程在 `agent_settled` 之前退出/崩溃，或会话被关闭。
    Interrupted,
    /// 发送/命令失败，回合未正常推进（不是 pi 终态）。
    Failed,
}

impl TurnOutcome {
    /// 是否为终态（成功、中止、中断或失败）。
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Aborted | Self::Interrupted | Self::Failed)
    }

    /// 是否为成功终态。
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Completed)
    }

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::WaitingForInteraction => "等待审批或回答",
            Self::Completed => "已完成",
            Self::Aborted => "已取消",
            Self::Interrupted => "已中断",
            Self::Failed => "失败",
        }
    }
}

// ---------------------------------------------------------------------------
// 发送模式
// ---------------------------------------------------------------------------

/// 发送模式：默认“引导”。
///
/// - `Steer`（引导）：运行中把消息插话给 pi（`streamingBehavior=steer`）。
/// - `FollowUp`（排队）：运行中等 agent 停下来后再送达（`streamingBehavior=followUp`）。
///
/// 空闲时两者等同于普通发送。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SendMode {
    /// 引导（默认）。
    #[default]
    Steer,
    /// 排队。
    FollowUp,
}

impl SendMode {
    /// 默认发送模式（引导）。
    pub const DEFAULT: Self = Self::Steer;

    /// 中文标签：引导 / 排队。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Steer => "引导",
            Self::FollowUp => "排队",
        }
    }
}

// ---------------------------------------------------------------------------
// 上下文用量计量
// ---------------------------------------------------------------------------

/// 用量/上下文数字的精度口径。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UsagePrecision {
    /// 来自 pi / provider 的真实报告值（或由其直接求和）。
    Exact,
    /// 由真实原文按启发式估算（不是 provider 报告值）。
    Estimated,
    /// 当前拿不到数据（值为 None 并给出中文原因）。
    #[default]
    Unavailable,
}

impl UsagePrecision {
    /// 中文标签：精确 / 估算 / 不可用。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Exact => "精确",
            Self::Estimated => "估算",
            Self::Unavailable => "不可用",
        }
    }
}

/// 上下文占用分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextCategory {
    /// 系统提示词。
    SystemPrompt,
    /// 工具定义/工具 schema。
    ToolDefinitions,
    /// 用户消息。
    UserMessages,
    /// 注入上下文（custom message / 压缩摘要等）。
    InjectedContext,
    /// 技能注入（如 pi 的 `/skill:name` 展开块）。
    SkillInjection,
    /// 工具调用参数（assistant 的 toolCall 块）。
    ToolCalls,
    /// 工具结果（toolResult / bashExecution）。
    ToolResults,
    /// 推理/思考块。
    Reasoning,
    /// 助手回答正文。
    AssistantOutput,
    /// 其他无法归类的占用。
    Other,
}

impl ContextCategory {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::SystemPrompt => "系统提示词",
            Self::ToolDefinitions => "工具定义",
            Self::UserMessages => "用户消息",
            Self::InjectedContext => "注入上下文",
            Self::SkillInjection => "技能注入",
            Self::ToolCalls => "工具调用",
            Self::ToolResults => "工具结果",
            Self::Reasoning => "推理",
            Self::AssistantOutput => "回答",
            Self::Other => "其他",
        }
    }
}

/// 单个上下文分类的占用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextCategoryUsage {
    /// 分类。
    pub category: ContextCategory,
    /// 该分类占用 token；不可用时为 None。
    pub tokens: Option<u64>,
    /// 占上下文窗口的百分比（0..=100）；窗口未知时为 None。
    pub percent_of_window: Option<f64>,
    /// 占当前已用上下文的百分比（0..=100）；已用未知时为 None。
    pub percent_of_used: Option<f64>,
    /// 该数字的精度。
    pub precision: UsagePrecision,
    /// 中文说明/不可用原因/估算方法。
    pub note_zh: String,
}

/// 累计 token 用量（来自 pi `get_session_stats`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TokenTotals {
    /// 累计输入 token（不含缓存读写，pi 的口径）。
    pub input: Option<u64>,
    /// 累计输出 token。
    pub output: Option<u64>,
    /// 累计缓存读取 token。
    pub cache_read: Option<u64>,
    /// 累计缓存写入 token。
    pub cache_write: Option<u64>,
    /// 累计总消耗 token（input+output+cache_read+cache_write，pi 的口径）。
    pub total: Option<u64>,
}

/// 会话上下文/用量快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    /// 所属会话（即 Session ID）。
    pub conversation_id: Id,
    /// pi 报告的会话 id（若有）。
    pub session_id: Option<String>,
    /// 当前模型名（ModelSpec.name 或 model_id）。
    pub model_name: Option<String>,
    /// 上下文窗口 token 数（pi contextUsage.contextWindow 优先，回退到项目模型规格）。
    pub context_window: Option<u64>,
    /// 模型最大输出 token（来自项目模型规格；未知为 None）。
    pub max_output_tokens: Option<u64>,
    /// 当前上下文已用 token（pi contextUsage.tokens；未知为 None）。
    pub used_tokens: Option<u64>,
    /// 剩余上下文 token（context_window - used_tokens，下限 0；任一未知则 None）。
    pub remaining_tokens: Option<u64>,
    /// 已用百分比（0..=100）。
    pub used_percent: Option<f64>,
    /// 剩余百分比（0..=100）。
    pub remaining_percent: Option<f64>,
    /// `used_tokens` 的精度：pi contextUsage 为估算，未知为不可用。
    pub used_precision: UsagePrecision,
    /// 累计 token（精确，来自 pi 报告）。
    pub totals: TokenTotals,
    /// 累计 token 的精度。
    pub totals_precision: UsagePrecision,
    /// 缓存命中率（0..=1）：cache_read / (input + cache_read + cache_write)；无数据为 None。
    pub cache_hit_rate: Option<f64>,
    /// 轮次（真实回合报告数）。
    pub turns: u64,
    /// 步数（模型响应步数：pi assistantMessages；无 pi 统计时回退为本地助手条目数）。
    pub steps: u64,
    /// 用于计算速度的真实耗时（各终态回合 `updated_at - started_at` 之和，毫秒）。
    pub elapsed_ms: Option<u64>,
    /// 每秒 token 速度（累计总 token / 耗时秒）；无法计算为 None。
    pub tokens_per_second: Option<f64>,
    /// 分类占用列表（不可用分类也会列出并注明原因）。
    pub categories: Vec<ContextCategoryUsage>,
    /// 中文说明/不可用原因。
    pub notes: Vec<String>,
    /// 快照生成时间（UTC 毫秒）。
    pub refreshed_at: Timestamp,
}

/// pi 会话日志 JSONL 导出结果（原始字节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLogExport {
    /// 安全文件名：`session-<conversation id>-<safe title>.jsonl`（不含路径分隔符）。
    pub filename: String,
    /// MIME 类型（`application/x-ndjson`）。
    pub media_type: String,
    /// 原始 pi 会话 JSONL 文件字节。
    pub bytes: Vec<u8>,
}

// ---------------------------------------------------------------------------
// 能力（Skill / MCP）、分组与生效判定
// ---------------------------------------------------------------------------

/// 能力种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    #[default]
    Skill,
    Mcp,
}

impl CapabilityKind {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Skill => "Skill",
            Self::Mcp => "MCP",
        }
    }
}

/// 一个 Skill 或 MCP 能力。注意：本类型没有 `enabled` 字段；
/// 生效状态只能由 store 的 resolve_effective 依 Scope/Override/Group 计算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Capability {
    pub id: Id,
    pub kind: CapabilityKind,
    pub name: String,
    pub description: String,
    /// 能力的来源路径；空串表示内置或没有源路径。
    pub source_path: String,
    /// 可选版本标识。
    pub version: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 作用域：全局或某个工作区。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "scope", content = "workspace_id", rename_all = "snake_case")]
pub enum Scope {
    #[default]
    Global,
    Workspace(Id),
}

/// 单层显式覆盖：Inherit 表示该层没有决定（不是 Off）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Override {
    #[default]
    Inherit,
    On,
    Off,
}

/// 能力分组。组只“加入”能力，不强制覆盖显式关。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Group {
    pub id: Id,
    pub name: String,
    pub description: String,
    /// 组所属作用域。
    pub scope: Scope,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 组成员关系：一个组可含多个能力，一个能力也可在多个组。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct GroupMember {
    pub group_id: Id,
    pub capability_id: Id,
}

/// 生效判定的获胜来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", content = "group_id", rename_all = "snake_case")]
pub enum EffectiveSource {
    WorkspaceExplicit,
    WorkspaceGroup(Id),
    GlobalExplicit,
    GlobalGroup(Id),
    #[default]
    Default,
}

impl EffectiveSource {
    /// 可读中文来源说明（用于设置页的“为什么生效”）。
    pub fn label_zh(&self) -> String {
        match self {
            Self::WorkspaceExplicit => "工作区显式设置".to_string(),
            Self::WorkspaceGroup(id) => format!("工作区组：{id}"),
            Self::GlobalExplicit => "全局显式设置".to_string(),
            Self::GlobalGroup(id) => format!("全局组：{id}"),
            Self::Default => "默认关闭".to_string(),
        }
    }
}

/// resolve_effective 的返回值：是否启用以及获胜来源（带来源是硬要求）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EffectiveDecision {
    pub enabled: bool,
    pub source: EffectiveSource,
}

// ---------------------------------------------------------------------------
// 提示词预设
// ---------------------------------------------------------------------------

/// 提示词预设接在 Just 默认系统提示词后的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PromptMode {
    /// 推荐：只追加在 Just 默认系统提示词末尾。
    #[default]
    Append,
    /// 高级：整体替换 Just 默认系统提示词，UI 必须给出警告。
    Replace,
}

/// 提示词预设（PromptPreset）。`is_builtin` 的内置预设不可编辑、不可删除。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PromptPreset {
    pub id: Id,
    pub name: String,
    pub description: String,
    /// 预设正文；Append 时追加在末尾，Replace 时整体替换。
    pub text: String,
    pub mode: PromptMode,
    pub is_builtin: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 内置 “Just 默认” 预设的固定 ID：该预设永远没有覆写。
///
/// 为兼容已有数据库与调用方，稳定 ID 仍保留为 `pi-default`；产品显示名已切换为 “Just 默认”。
pub const PI_DEFAULT_PROMPT_PRESET_ID: &str = "pi-default";

impl PromptPreset {
    /// 构造内建的 “Just 默认” 预设：没有附加文本，始终使用 Just 自带的系统提示词。
    pub fn pi_default() -> Self {
        Self {
            id: PI_DEFAULT_PROMPT_PRESET_ID.to_string(),
            name: "Just 默认".to_string(),
            description: "使用 Just 自带的系统提示词，不做覆写。".to_string(),
            text: String::new(),
            mode: PromptMode::Append,
            is_builtin: true,
            created_at: 0,
            updated_at: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// 提供商与模型
// ---------------------------------------------------------------------------

/// 凭据引用：只保存“名字”，绝不保存凭据明文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialRef {
    /// 环境变量名。
    Environment { variable: String },
    /// Windows 凭据管理器条目名。
    WindowsCredentialManager { target: String },
}

impl CredentialRef {
    pub fn environment(variable: impl Into<String>) -> Self {
        Self::Environment { variable: variable.into() }
    }

    pub fn windows_credential_manager(target: impl Into<String>) -> Self {
        Self::WindowsCredentialManager { target: target.into() }
    }

    /// 只显示引用名，不显示任何凭据内容。
    pub fn reference_name(&self) -> &str {
        match self {
            Self::Environment { variable } => variable,
            Self::WindowsCredentialManager { target } => target,
        }
    }
}

/// 提供商 API 类型；至少支持 openai-completions。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ProviderApi {
    #[default]
    #[serde(rename = "openai-completions")]
    OpenAiCompletions,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
}

impl ProviderApi {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompletions => "openai-completions",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
        }
    }
}

/// 模型提供商配置。API key 只能以 CredentialRef 引用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderProfile {
    pub id: Id,
    pub name: String,
    pub base_url: String,
    pub api: ProviderApi,
    /// API key 的引用（环境变量名或 Windows 凭据管理器条目名），不是 key 本身。
    pub api_key_ref: Option<CredentialRef>,
    /// 该提供商的默认模型（ModelSpec.id）。
    pub default_model: Option<Id>,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 模型输入模态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputModality {
    Text,
    Image,
}

/// 思考强度档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ThinkingLevel {
    pub const ALL: [Self; 7] =
        [Self::Off, Self::Minimal, Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Minimal => "最低",
            Self::Low => "低",
            Self::Medium => "中",
            Self::High => "高",
            Self::XHigh => "超高",
            Self::Max => "最大",
        }
    }
}

/// 模型规格（ModelSpec）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelSpec {
    /// ModelSpec 的本地 ID（model_ref 指向它）。
    pub id: Id,
    pub provider_id: Id,
    pub name: String,
    /// 上游模型 ID（发送给 provider 的 model 字段）。
    pub model_id: String,
    pub context_window: u32,
    pub max_output_tokens: u32,
    pub input: Vec<InputModality>,
    pub reasoning_levels: Vec<ThinkingLevel>,
    pub enabled: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// ---------------------------------------------------------------------------
// 权限
// ---------------------------------------------------------------------------

/// 权限预设。默认值按产品决定为 FullAccess（完全权限、默认不询问）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPreset {
    ReadOnly,
    WorkspaceWrite,
    #[default]
    FullAccess,
}

impl PermissionPreset {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::ReadOnly => "只读",
            Self::WorkspaceWrite => "工作区可写",
            Self::FullAccess => "完全访问",
        }
    }

    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::ReadOnly => "只读：禁止文件写入，仅允许只读查询。",
            Self::WorkspaceWrite => "工作区可写：仅允许写入当前工作区。",
            Self::FullAccess => "完全访问：允许全部工具，默认不询问。",
        }
    }

    /// 映射到 pi 的权限档位名。
    pub const fn pi_permission(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }

    /// FullAccess 的默认审批策略是 never（不询问）。
    pub const fn asks_by_default(self) -> bool {
        !matches!(self, Self::FullAccess)
    }
}

/// 一次工具请求的评估结果（纯函数返回值，不是审批状态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    Ask,
    Deny,
}

/// 审批状态机的状态。Pending 的请求只能回答一次；过期即拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    #[default]
    None,
    Pending,
    ApprovedOnce,
    ApprovedForSession,
    ApprovedAlways,
    Denied,
    Expired,
}

// ---------------------------------------------------------------------------
// 任务
// ---------------------------------------------------------------------------

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Pending,
    InProgress,
    Blocked,
    Done,
}

impl TaskStatus {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Pending => "待办",
            Self::InProgress => "进行中",
            Self::Blocked => "已阻塞",
            Self::Done => "已完成",
        }
    }
}

/// 任务（Task）。不变量：done <= total；parent_id 不得成环。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Task {
    pub id: Id,
    pub conversation_id: Id,
    pub parent_id: Option<Id>,
    pub title: String,
    pub status: TaskStatus,
    pub done: usize,
    pub total: usize,
    pub note: String,
    pub details: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Task {
    /// done/total 的防御式判定：total 为 0 时不视为完成。
    pub fn is_complete(&self) -> bool {
        self.total > 0 && self.done == self.total && self.status == TaskStatus::Done
    }
}

// ---------------------------------------------------------------------------
// 通用设置
// ---------------------------------------------------------------------------

/// app_settings 表的最小 DTO。value 是 JSON 文本（schema 由 owner 决定）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppSetting {
    pub key: String,
    pub value: String,
    pub updated_at: Timestamp,
}

// ---------------------------------------------------------------------------
// ServiceError
// ---------------------------------------------------------------------------

/// 带结构原因的统一服务错误。每个变体都有 message 字段，便于直接显示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ServiceError {
    InvalidInput { message: String },
    NotFound { message: String },
    Conflict { message: String },
    Unavailable { message: String },
    Timeout { message: String },
    PermissionDenied { message: String },
    Internal { message: String },
}

impl ServiceError {
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidInput { message }
            | Self::NotFound { message }
            | Self::Conflict { message }
            | Self::Unavailable { message }
            | Self::Timeout { message }
            | Self::PermissionDenied { message }
            | Self::Internal { message } => message,
        }
    }

    /// 稳定的机器可读错误码。
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput { .. } => "invalid_input",
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::Unavailable { .. } => "unavailable",
            Self::Timeout { .. } => "timeout",
            Self::PermissionDenied { .. } => "permission_denied",
            Self::Internal { .. } => "internal",
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::InvalidInput { message: message.into() }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound { message: message.into() }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict { message: message.into() }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable { message: message.into() }
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::Timeout { message: message.into() }
    }

    pub fn permission_denied(message: impl Into<String>) -> Self {
        Self::PermissionDenied { message: message.into() }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal { message: message.into() }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = self.code();
        write!(f, "{prefix}: {}", self.message())
    }
}

impl std::error::Error for ServiceError {}

// ---------------------------------------------------------------------------
// 共享空白边界 trait（无实现、无业务）
// ---------------------------------------------------------------------------

/// 时间来源的边界接口。本 crate 不提供实现，由调用方注入。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> Timestamp;
}

/// ID 生成的边界接口。本 crate 不提供实现，由调用方注入。
pub trait IdGenerator: Send + Sync {
    fn next_id(&self) -> Id;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_default_is_full_access() {
        assert_eq!(PermissionPreset::default(), PermissionPreset::FullAccess);
        assert!(!PermissionPreset::FullAccess.asks_by_default());
        assert!(PermissionPreset::WorkspaceWrite.asks_by_default());
    }

    #[test]
    fn conversation_defaults_are_safe() {
        let meta = ConversationMeta::default();
        assert_eq!(meta.permission, PermissionPreset::FullAccess);
        assert!(!meta.computer_use);
        assert_eq!(meta.status, ConversationStatus::Idle);
        assert_eq!(meta.origin, ConversationOrigin::Main);
    }

    #[test]
    fn override_inherit_is_not_off() {
        assert_eq!(Override::default(), Override::Inherit);
        assert_ne!(Override::Inherit, Override::Off);
    }

    #[test]
    fn conversation_origin_round_trips() {
        let side = ConversationOrigin::Side {
            origin_conversation_id: "c-1".into(),
            after_entry_id: Some("e-2".into()),
        };
        let json = serde_json::to_string(&side).unwrap();
        assert!(json.contains("\"type\":\"side\""));
        assert_eq!(serde_json::from_str::<ConversationOrigin>(&json).unwrap(), side);
        assert_eq!(
            serde_json::from_str::<ConversationOrigin>(r#"{"type":"main"}"#).unwrap(),
            ConversationOrigin::Main
        );
    }

    #[test]
    fn all_core_types_round_trip() {
        let ws = Workspace {
            id: "ws-1".into(),
            path: "D:/work/demo".into(),
            display_name: "Demo".into(),
            trusted: true,
            pinned: false,
            last_opened_at: Some(1_700_000_000_000),
            color: Some("#FF00AA".into()),
            icon: Some("folder-open".into()),
        };
        let json = serde_json::to_string(&ws).unwrap();
        assert_eq!(serde_json::from_str::<Workspace>(&json).unwrap(), ws);

        for source in [
            EffectiveSource::WorkspaceExplicit,
            EffectiveSource::WorkspaceGroup("g-1".into()),
            EffectiveSource::GlobalExplicit,
            EffectiveSource::GlobalGroup("g-2".into()),
            EffectiveSource::Default,
        ] {
            let json = serde_json::to_string(&source).unwrap();
            assert_eq!(serde_json::from_str::<EffectiveSource>(&json).unwrap(), source);
            assert!(!source.label_zh().is_empty());
        }

        let scope = Scope::Workspace("ws-1".into());
        let json = serde_json::to_string(&scope).unwrap();
        assert_eq!(serde_json::from_str::<Scope>(&json).unwrap(), scope);

        let preset = PromptPreset::pi_default();
        let json = serde_json::to_string(&preset).unwrap();
        assert_eq!(serde_json::from_str::<PromptPreset>(&json).unwrap(), preset);
        assert!(preset.is_builtin);
        assert_eq!(preset.mode, PromptMode::Append);
        assert_eq!(preset.id, "pi-default");
        assert_eq!(preset.name, "Just 默认");
        assert_eq!(preset.description, "使用 Just 自带的系统提示词，不做覆写。");
    }

    #[test]
    fn service_error_is_structured_and_displays() {
        let err = ServiceError::not_found("找不到工作区 ws-1");
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], "not_found");
        assert_eq!(json["message"], "找不到工作区 ws-1");
        assert!(err.to_string().contains("not_found"));
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn task_invariants_helpers() {
        let mut task = Task { total: 2, done: 2, status: TaskStatus::Done, ..Task::default() };
        assert!(task.is_complete());
        task.status = TaskStatus::InProgress;
        assert!(!task.is_complete());
        assert_eq!(TaskStatus::default(), TaskStatus::Pending);
    }

    #[test]
    fn workspace_appearance_is_serde_backward_compatible_and_validated() {
        let old_json = r#"{"id":"ws-old","path":"D:/x","display_name":"旧","trusted":false,"pinned":true,"last_opened_at":null}"#;
        let ws: Workspace = serde_json::from_str(old_json).unwrap();
        assert_eq!(ws.color, None);
        assert_eq!(ws.icon, None);

        assert_eq!(normalize_workspace_color("#ff00aa").unwrap(), "#FF00AA");
        assert_eq!(normalize_workspace_color(" #0a1B2c ").unwrap(), "#0A1B2C");
        for bad in ["", "ff00aa", "#fff", "#gggggg", "#ff00aa00"] {
            assert_eq!(normalize_workspace_color(bad).unwrap_err().code(), "invalid_input", "{bad}");
        }
        assert_eq!(normalize_workspace_icon(None).unwrap(), None);
        assert_eq!(normalize_workspace_icon(Some("  ")).unwrap(), None);
        assert_eq!(normalize_workspace_icon(Some("folder-open")).unwrap(), Some("folder-open".to_owned()));
        assert_eq!(normalize_workspace_icon(Some("bot-2")).unwrap(), Some("bot-2".to_owned()));
        for bad in ["Folder", "folder_open", "emoji😀", "a b", &"a".repeat(65)] {
            assert_eq!(normalize_workspace_icon(Some(bad)).unwrap_err().code(), "invalid_input", "{bad}");
        }
        assert!(normalize_workspace_icon(Some(&"a".repeat(64))).is_ok());
    }

    #[test]
    fn conversation_meta_new_fields_default_for_old_json() {
        let old_json = r#"{"id":"conv-old","workspace_id":null,"title":"旧","session_path":null,"prompt_preset_id":null,"model_ref":null,"thinking":null,"permission":"full_access","computer_use":false,"origin":{"type":"main"},"pinned":false,"archived":false,"status":"idle","created_at":1,"updated_at":2}"#;
        let meta: ConversationMeta = serde_json::from_str(old_json).unwrap();
        assert!(!meta.unread);
        assert_eq!(meta.last_turn_outcome, None);
        for outcome in [
            TurnOutcome::Completed,
            TurnOutcome::Failed,
            TurnOutcome::Interrupted,
            TurnOutcome::Aborted,
            TurnOutcome::WaitingForInteraction,
        ] {
            let mut copy = meta.clone();
            copy.unread = true;
            copy.last_turn_outcome = Some(outcome);
            let json = serde_json::to_string(&copy).unwrap();
            assert_eq!(serde_json::from_str::<ConversationMeta>(&json).unwrap(), copy);
        }
    }

    #[test]
    fn send_mode_defaults_to_steer_with_chinese_labels() {
        assert_eq!(SendMode::default(), SendMode::Steer);
        assert_eq!(SendMode::DEFAULT, SendMode::Steer);
        assert_eq!(SendMode::Steer.label_zh(), "引导");
        assert_eq!(SendMode::FollowUp.label_zh(), "排队");
        assert_eq!(serde_json::to_string(&SendMode::FollowUp).unwrap(), "\"follow_up\"");
        assert_eq!(SendMode::Steer.label_zh(), "引导");
    }

    #[test]
    fn context_usage_types_round_trip_and_precision_labels() {
        assert_eq!(UsagePrecision::default(), UsagePrecision::Unavailable);
        assert_eq!(UsagePrecision::Exact.label_zh(), "精确");
        assert_eq!(UsagePrecision::Estimated.label_zh(), "估算");
        assert_eq!(UsagePrecision::Unavailable.label_zh(), "不可用");
        assert_eq!(ContextCategory::SystemPrompt.label_zh(), "系统提示词");
        assert_eq!(ContextCategory::SkillInjection.label_zh(), "技能注入");
        let usage = ContextUsage {
            conversation_id: "conv-1".into(),
            session_id: Some("s-1".into()),
            model_name: Some("Demo".into()),
            context_window: Some(128_000),
            max_output_tokens: Some(16_000),
            used_tokens: Some(64_000),
            remaining_tokens: Some(64_000),
            used_percent: Some(50.0),
            remaining_percent: Some(50.0),
            used_precision: UsagePrecision::Estimated,
            totals: TokenTotals {
                input: Some(1),
                output: Some(2),
                cache_read: Some(3),
                cache_write: Some(4),
                total: Some(10),
            },
            totals_precision: UsagePrecision::Exact,
            cache_hit_rate: Some(0.75),
            turns: 1,
            steps: 2,
            elapsed_ms: Some(1000),
            tokens_per_second: Some(10.0),
            categories: vec![ContextCategoryUsage {
                category: ContextCategory::UserMessages,
                tokens: Some(10),
                percent_of_window: Some(0.1),
                percent_of_used: Some(1.5),
                precision: UsagePrecision::Estimated,
                note_zh: "按 chars/4 估算".into(),
            }],
            notes: vec!["n".into()],
            refreshed_at: 42,
        };
        let json = serde_json::to_string(&usage).unwrap();
        assert_eq!(serde_json::from_str::<ContextUsage>(&json).unwrap(), usage);
        let export = SessionLogExport {
            filename: "session-c1-t.jsonl".into(),
            media_type: "application/x-ndjson".into(),
            bytes: vec![1, 2, 3],
        };
        let json = serde_json::to_string(&export).unwrap();
        assert_eq!(serde_json::from_str::<SessionLogExport>(&json).unwrap(), export);
    }

    #[test]
    fn model_spec_and_thinking_levels() {
        let spec = ModelSpec {
            id: "ms-1".into(),
            provider_id: "p-1".into(),
            name: "Demo".into(),
            model_id: "demo-model".into(),
            context_window: 128_000,
            max_output_tokens: 16_000,
            input: vec![InputModality::Text, InputModality::Image],
            reasoning_levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
            enabled: true,
            ..ModelSpec::default()
        };
        let json = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<ModelSpec>(&json).unwrap(), spec);
        assert_eq!(ThinkingLevel::ALL.len(), 7);
        assert_eq!(ThinkingLevel::Medium.as_str(), "medium");
        assert_eq!(ThinkingLevel::Max.as_str(), "max");
        assert_eq!(ThinkingLevel::Max.label_zh(), "最大");
    }
}
