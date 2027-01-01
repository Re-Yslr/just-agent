//! Run、节点投影状态、轮次、节点尝试与检查点类型。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::graph::WorkflowDocument;
use crate::ids::{AttemptId, NodeId, RoundId, RunId};

/// 默认最多轮次（可在运行设置/地图覆盖）。
pub const DEFAULT_MAX_ROUNDS: u32 = 32;

/// Run 级状态。活跃 = 非终态（Running / WaitingForUser / Paused / Interrupted）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Running,
    WaitingForUser,
    Paused,
    Interrupted,
    Completed,
    Stopped,
}

impl RunStatus {
    /// 中文显示名。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::WaitingForUser => "等待用户",
            Self::Paused => "已暂停",
            Self::Interrupted => "已中断",
            Self::Completed => "已完成",
            Self::Stopped => "已停止",
        }
    }

    /// 是否终态（Completed / Stopped 不再活跃，也不可继续）。
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped)
    }

    /// 是否活跃（每张地图同时最多一个活跃 Run）。
    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }

    /// 是否可由用户点「继续」（Paused / Interrupted；WaitingForUser 需要回答而非 Continue）。
    pub fn can_continue(self) -> bool {
        matches!(self, Self::Paused | Self::Interrupted)
    }
}

/// 节点投影状态（UI 每个节点显示的运行状态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodeRunStatus {
    #[default]
    Idle,
    WaitingInput,
    Running,
    WaitingForUser,
    Completed,
    Skipped,
    Bypassed,
    Failed,
    Interrupted,
}

impl NodeRunStatus {
    /// 中文显示名。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Idle => "待命",
            Self::WaitingInput => "等待输入",
            Self::Running => "运行中",
            Self::WaitingForUser => "等待用户",
            Self::Completed => "完成",
            Self::Skipped => "跳过",
            Self::Bypassed => "已旁路",
            Self::Failed => "失败",
            Self::Interrupted => "已中断",
        }
    }

    /// 是否已结束（完成/跳过/旁路/失败）。
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Skipped | Self::Bypassed | Self::Failed)
    }
}

/// 一个轮次的状态投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoundStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Failed,
    Interrupted,
}

/// 轮次：首领一次分发 + 所有目标角色返回并被汇合收齐。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Round {
    pub id: RoundId,
    /// 从 1 开始的轮次序号。
    pub ordinal: u32,
    /// 触发该轮的分发节点。
    pub dispatch_node_id: NodeId,
    /// 本轮目标 Agent 名（固定名单、有序）。
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub status: RoundStatus,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl Round {
    /// 新建轮次投影。
    pub fn new(
        id: impl Into<RoundId>,
        ordinal: u32,
        dispatch_node_id: impl Into<NodeId>,
        targets: impl IntoIterator<Item = impl Into<String>>,
        now_ms: i64,
    ) -> Self {
        Self {
            id: id.into(),
            ordinal,
            dispatch_node_id: dispatch_node_id.into(),
            targets: targets.into_iter().map(Into::into).collect(),
            status: RoundStatus::Pending,
            created_at: now_ms,
            updated_at: now_ms,
        }
    }
}

/// 一次 Run。
///
/// snapshot 是启动时捕获的不可变图快照；后续地图编辑不影响它。
/// Run 只保存状态与快照基础信息，具体节点尝试/交付由引擎与 repository 扩展。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub workspace_id: String,
    /// 启动时的不可变图快照。
    pub snapshot: WorkflowDocument,
    #[serde(default)]
    pub status: RunStatus,
    /// 中断/失败/暂停原因（可读中文）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 当前/最近轮次序号（0 表示还没进入分发轮次）。
    #[serde(default)]
    pub round: u32,
    /// 最多轮次上限（默认 32）。
    #[serde(default = "default_max_rounds")]
    pub max_rounds: u32,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
}

fn default_max_rounds() -> u32 {
    DEFAULT_MAX_ROUNDS
}

impl Run {
    /// 新建一个 Running 的 Run。
    pub fn new(
        id: impl Into<RunId>,
        workspace_id: impl Into<String>,
        snapshot: WorkflowDocument,
        now_ms: i64,
    ) -> Self {
        Self {
            id: id.into(),
            workspace_id: workspace_id.into(),
            snapshot,
            status: RunStatus::Running,
            reason: None,
            round: 0,
            max_rounds: DEFAULT_MAX_ROUNDS,
            created_at: now_ms,
            updated_at: now_ms,
            finished_at: None,
        }
    }

    /// 覆盖最大轮次。
    pub fn with_max_rounds(mut self, max_rounds: u32) -> Self {
        self.max_rounds = max_rounds;
        self
    }

    /// 是否仍活跃（非终态）。
    pub fn is_active(&self) -> bool {
        self.status.is_active()
    }
}

/// 单个节点的状态投影（供 UI 展示）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRunState {
    pub node_id: NodeId,
    #[serde(default)]
    pub status: NodeRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl NodeRunState {
    /// 构造节点投影。
    pub fn new(node_id: impl Into<NodeId>, status: NodeRunStatus) -> Self {
        Self { node_id: node_id.into(), status, round_id: None, attempt_id: None, detail: None }
    }
}

/// 一次节点尝试记录（幂等键是 attempt_id）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeAttempt {
    pub attempt_id: AttemptId,
    pub run_id: RunId,
    pub node_id: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    #[serde(default)]
    pub status: NodeRunStatus,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl NodeAttempt {
    /// 新建一次尝试。
    pub fn new(
        attempt_id: impl Into<AttemptId>,
        run_id: impl Into<RunId>,
        node_id: impl Into<NodeId>,
        started_at: i64,
    ) -> Self {
        Self {
            attempt_id: attempt_id.into(),
            run_id: run_id.into(),
            node_id: node_id.into(),
            round_id: None,
            status: NodeRunStatus::Running,
            started_at,
            finished_at: None,
            error: None,
        }
    }
}

/// 检查点种类（每次成功结果在交给下游前持久化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    AgentTurn,
    Dispatch,
    PromptDelivery,
    Merge,
    Judge,
    LoaderContribution,
    PluginResult,
}

impl CheckpointKind {
    /// 稳定字符串名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentTurn => "agent_turn",
            Self::Dispatch => "dispatch",
            Self::PromptDelivery => "prompt_delivery",
            Self::Merge => "merge",
            Self::Judge => "judge",
            Self::LoaderContribution => "loader_contribution",
            Self::PluginResult => "plugin_result",
        }
    }
}

/// 原子追加的检查点记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub run_id: RunId,
    /// Run 内单调递增序号。
    pub sequence: u64,
    pub kind: CheckpointKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
    /// 结果载荷（完整可取，供恢复/回看）。
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub created_at: i64,
}

impl Checkpoint {
    /// 新建检查点。
    pub fn new(
        run_id: impl Into<RunId>,
        sequence: u64,
        kind: CheckpointKind,
        payload: Value,
        created_at: i64,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            sequence,
            kind,
            node_id: None,
            round_id: None,
            attempt_id: None,
            payload,
            created_at,
        }
    }

    /// 附加节点 ID。
    pub fn with_node(mut self, node_id: impl Into<NodeId>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    /// 附加轮次 ID。
    pub fn with_round(mut self, round_id: impl Into<RoundId>) -> Self {
        self.round_id = Some(round_id.into());
        self
    }

    /// 附加 attempt ID。
    pub fn with_attempt(mut self, attempt_id: impl Into<AttemptId>) -> Self {
        self.attempt_id = Some(attempt_id.into());
        self
    }
}
