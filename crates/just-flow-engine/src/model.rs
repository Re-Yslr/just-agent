//! 引擎公开 API 的值类型与内部持久化状态模型。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use just_contracts::ServiceError;
use just_flow_core::{
    AgentInput, AgentTurnRequest, AttemptId, CheckpointKind, DispatchDraft, DispatchToolBinding,
    EffectiveGraph, FlowNode, FlowSignal, FlowValue, JudgeRequest, NodeAttempt, NodeId, NodePorts,
    NodeRunState, NodeRunStatus, PluginNodeRequest, Round, RoundId, Run, RunId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 启动一次 Run 的输入。
///
/// `run_id` 由调用方生成并负责稳定；用同一 `run_id` 重复调用 [crate::Engine::start]
/// 会幂等返回已有 Run 的投影，不会重复触发首领。若同一工作区已有另一个活跃 Run，
/// repository 的原子约束会返回 conflict。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRequest {
    /// 新 Run 的稳定 ID。
    pub run_id: RunId,
    /// 工作区 ID；引擎从 repository 读取该工作区当前地图。
    pub workspace_id: String,
    /// 给首领的用户启动说明；空白时使用默认文案“按已制定的计划开始执行”。
    pub instruction: String,
    /// 可选最大轮次上限；缺省使用 [just_flow_core::DEFAULT_MAX_ROUNDS]。
    pub max_rounds: Option<u32>,
    /// File Loader 的相对路径解析根目录；相对路径的 File Loader 需要它。
    pub workspace_root: Option<PathBuf>,
}

impl StartRequest {
    /// 以必填字段构造启动请求。
    pub fn new(
        run_id: impl Into<RunId>,
        workspace_id: impl Into<String>,
        instruction: impl Into<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            workspace_id: workspace_id.into(),
            instruction: instruction.into(),
            max_rounds: None,
            workspace_root: None,
        }
    }

    /// 设置最大轮次。
    pub fn with_max_rounds(mut self, max_rounds: u32) -> Self {
        self.max_rounds = Some(max_rounds);
        self
    }

    /// 设置工作区根目录（用于相对路径 File Loader）。
    pub fn with_workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }
}

/// 引擎产出的待执行工作。调用方执行后，用对应的 `deliver_*` 方法交回结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EngineAction {
    /// 执行一次代理回合（或中断后的继续回合）。
    Agent(AgentTurnRequest),
    /// 调用判定运行时。
    Judge(JudgeRequest),
    /// 调用进程外插件节点运行时。
    Plugin(PluginNodeRequest),
}

impl EngineAction {
    /// 该动作的稳定尝试 ID。
    pub fn attempt_id(&self) -> &AttemptId {
        match self {
            Self::Agent(request) => &request.attempt_id,
            Self::Judge(request) => &request.attempt_id,
            Self::Plugin(request) => &request.attempt_id,
        }
    }

    /// 该动作所属节点。
    pub fn node_id(&self) -> &NodeId {
        match self {
            Self::Agent(request) => &request.node_id,
            Self::Judge(request) => &request.node_id,
            Self::Plugin(request) => &request.node_id,
        }
    }
}

/// 一次分发工具调用（来自当时首领/代理回合内的模型工具调用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchCall {
    /// Run ID。
    pub run_id: RunId,
    /// 发起调用的 Agent 节点 ID。
    pub node_id: NodeId,
    /// 发起调用的代理回合 attempt ID（必须是当前正在执行的回合）。
    pub attempt_id: AttemptId,
    /// 被调用的 Dispatch 节点 ID（与暴露给模型的工具绑定一致）。
    pub dispatch_node_id: NodeId,
    /// 目标角色节点显示名。
    pub target: String,
    /// 给该目标的非空提示词。
    pub prompt: String,
}

impl DispatchCall {
    /// 构造分发工具调用。
    pub fn new(
        run_id: impl Into<RunId>,
        node_id: impl Into<NodeId>,
        attempt_id: impl Into<AttemptId>,
        dispatch_node_id: impl Into<NodeId>,
        target: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            node_id: node_id.into(),
            attempt_id: attempt_id.into(),
            dispatch_node_id: dispatch_node_id.into(),
            target: target.into(),
            prompt: prompt.into(),
        }
    }
}

/// 分发工具成功填槽后的回执（供桥接层返回给模型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchCallAck {
    /// 被填槽的 Dispatch 节点。
    pub dispatch_node_id: NodeId,
    /// 已接受的目标名。
    pub accepted_target: String,
    /// 尚未填写的目标（遵守固定目标顺序）。
    pub remaining_targets: Vec<String>,
    /// 是否已经全部填齐。
    pub complete: bool,
}

/// 公开的投影日志条目，用于解释节点为什么运行/等待/跳过/失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLogEntry {
    /// Run 内日志序号（从 1 开始）。
    pub sequence: u64,
    /// 记录时间（毫秒）。
    pub at_ms: i64,
    /// 相关节点。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    /// 相关轮次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 相关 attempt。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
    /// 面向用户/日志的中文说明。
    pub message: String,
}

/// UI 查询到的一条角色交互等待点（审批/追问）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingInteraction {
    /// 节点。
    pub node_id: NodeId,
    /// 所属轮次（根轮次为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 代理尝试 ID。
    pub attempt_id: AttemptId,
    /// 运行时提供的关联 ID；回答时交回引擎/网关。
    pub interaction_id: String,
    /// 展示给用户的提示。
    pub prompt: String,
}

/// 当前 Run 的完整投影（查询与 UI 展示入口）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunProjection {
    /// Run 基本信息、状态、原因、快照与时间。
    pub run: Run,
    /// 快照中全部节点的投影状态（按地图节点顺序）。
    pub nodes: Vec<NodeRunState>,
    /// 已创建的分发轮次（按序号）。
    #[serde(default)]
    pub rounds: Vec<Round>,
    /// 节点尝试记录。
    #[serde(default)]
    pub attempts: Vec<NodeAttempt>,
    /// 解释性日志。
    #[serde(default)]
    pub logs: Vec<RunLogEntry>,
    /// 当前等待用户回答/审批的交互点。
    #[serde(default)]
    pub waiting_interactions: Vec<WaitingInteraction>,
    /// 首领最后一次无 dispatch 调用的最终答复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_answer: Option<FlowValue>,
    /// 已生成但尚未被认领（Queued）的动作数。
    #[serde(default)]
    pub queued_actions: usize,
    /// 已被认领、等待结果（InFlight）的动作数。
    #[serde(default)]
    pub in_flight_actions: usize,
}

/// 引擎内部错误包装：保留 `ServiceError` 并附加上下文的可选辅助类型。
pub type EngineError = ServiceError;

// ---------------------------------------------------------------------------
// 持久化内部状态
// ---------------------------------------------------------------------------

pub(crate) const ENGINE_STATE_VERSION: u32 = 1;
pub(crate) const ENGINE_CHECKPOINT_MARKER: &str = "just-flow-engine/state";
pub(crate) const PAUSE_REQUESTED_REASON: &str = "暂停请求：等待当前已发起的调用到达安全点";

/// 轮次键：根轮次为空字符串，其余为 RoundId 原样。
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct RoundKey(pub(crate) String);

impl RoundKey {
    pub(crate) fn root() -> Self {
        Self(String::new())
    }

    pub(crate) fn of(round_id: Option<&RoundId>) -> Self {
        Self(round_id.map(|id| id.as_str().to_string()).unwrap_or_default())
    }

    pub(crate) fn round_id(&self) -> Option<RoundId> {
        if self.0.is_empty() { None } else { Some(RoundId::new(self.0.clone())) }
    }
}

/// 等待用户交互的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WaitingForUserState {
    pub(crate) interaction_id: String,
    pub(crate) prompt: String,
}

/// 一次 Run 中某个 (节点, 轮次) 的实例。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NodeInstance {
    pub(crate) node_id: NodeId,
    pub(crate) round: Option<RoundId>,
    pub(crate) status: NodeRunStatus,
    #[serde(default)]
    pub(crate) attempt_id: Option<AttemptId>,
    #[serde(default)]
    pub(crate) detail: Option<String>,

    // Agent 相关 -------------------------------------------------------
    /// 正常激活时的原始输入；继续回合为 None 时仍保留用于未来全量重试。
    #[serde(default)]
    pub(crate) input: Option<AgentInput>,
    #[serde(default)]
    pub(crate) hidden_context: Vec<just_flow_core::ContextContribution>,
    #[serde(default)]
    pub(crate) dispatch_tools: Vec<DispatchToolBinding>,
    #[serde(default)]
    pub(crate) drafts: BTreeMap<NodeId, DispatchDraft>,
    #[serde(default)]
    pub(crate) called_dispatches: BTreeSet<NodeId>,
    #[serde(default)]
    pub(crate) committed_dispatches: BTreeSet<NodeId>,
    #[serde(default)]
    pub(crate) output_broadcast: bool,
    /// 该激活是否已经真正进入过代理回合（false 表示在 Loader 准备阶段失败）。
    #[serde(default)]
    pub(crate) agent_turn_started: bool,
    /// Loader 准备失败后，Continue 应从持久化输入重新准备完整激活。
    #[serde(default)]
    pub(crate) needs_full_restart: bool,
    /// 因必需入边携带持久 Failure 被阻塞；Continue 时移除此实例并从 arrivals 重算。
    #[serde(default)]
    pub(crate) blocked_by_input: bool,
    #[serde(default)]
    pub(crate) waiting: Option<WaitingForUserState>,

    // Judge / Plugin 相关 ---------------------------------------------
    #[serde(default)]
    pub(crate) judge_input: Option<FlowSignal>,
    #[serde(default)]
    pub(crate) judge_tries: u8,
    #[serde(default)]
    pub(crate) plugin_request: Option<PluginNodeRequest>,

    // 通用结果 ---------------------------------------------------------
    #[serde(default)]
    pub(crate) signal: Option<FlowSignal>,
    #[serde(default)]
    pub(crate) outputs: BTreeMap<String, FlowSignal>,
}

impl NodeInstance {
    pub(crate) fn new(node_id: NodeId, round: Option<RoundId>, status: NodeRunStatus) -> Self {
        Self {
            node_id,
            round,
            status,
            attempt_id: None,
            detail: None,
            input: None,
            hidden_context: Vec::new(),
            dispatch_tools: Vec::new(),
            drafts: BTreeMap::new(),
            called_dispatches: BTreeSet::new(),
            committed_dispatches: BTreeSet::new(),
            output_broadcast: false,
            agent_turn_started: false,
            needs_full_restart: false,
            blocked_by_input: false,
            waiting: None,
            judge_input: None,
            judge_tries: 0,
            plugin_request: None,
            signal: None,
            outputs: BTreeMap::new(),
        }
    }
}

/// 一个节点的全部轮次实例与已到达入边。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct NodeRuntime {
    #[serde(default)]
    pub(crate) instances: BTreeMap<RoundKey, NodeInstance>,
    /// 每个轮次已到达的有效入边信号（按边 ID）。
    #[serde(default)]
    pub(crate) arrivals: BTreeMap<RoundKey, BTreeMap<just_flow_core::EdgeId, FlowSignal>>,
}

/// 动作在引擎中的生命周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// 已生成、尚未交给 runtime。
    #[default]
    Queued,
    /// 已被认领并交给 runtime，等待结果。
    InFlight,
    /// 代理回合正在等待用户审批/回答。
    WaitingUser,
    /// 已完成（结果已交付或已失败）。
    Done,
}

/// 引擎待执行/执行中的动作槽。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ActionSlot {
    pub(crate) id: u64,
    pub(crate) node_id: NodeId,
    pub(crate) round_key: RoundKey,
    pub(crate) attempt_id: AttemptId,
    pub(crate) request: EngineAction,
    pub(crate) status: ActionStatus,
}

/// 首领最终答复记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FinalAnswer {
    pub(crate) node_id: NodeId,
    pub(crate) round: Option<RoundId>,
    pub(crate) value: FlowValue,
}

/// 一次 Run 的全部引擎状态。它被整体序列化进每个检查点的 payload，
/// 因此任意检查点都能独立恢复 Run；最后一条检查点即最新状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RunState {
    pub(crate) engine_version: u32,
    pub(crate) run: Run,
    #[serde(default)]
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) effective: EffectiveGraph,
    pub(crate) node_ports: BTreeMap<NodeId, NodePorts>,
    pub(crate) leader_id: NodeId,
    pub(crate) nodes: BTreeMap<NodeId, NodeRuntime>,
    #[serde(default)]
    pub(crate) rounds: Vec<Round>,
    #[serde(default)]
    pub(crate) actions: Vec<ActionSlot>,
    #[serde(default)]
    pub(crate) attempts: Vec<NodeAttempt>,
    #[serde(default)]
    pub(crate) logs: Vec<RunLogEntry>,
    #[serde(default)]
    pub(crate) final_answer: Option<FinalAnswer>,
    #[serde(default)]
    pub(crate) leader_final: bool,
    /// 用户已请求暂停但仍有已认领的调用在收尾；此期间不签发新动作。
    #[serde(default)]
    pub(crate) pause_pending: bool,
    #[serde(default)]
    pub(crate) next_attempt_seq: u64,
    #[serde(default)]
    pub(crate) next_action_seq: u64,
    #[serde(default)]
    pub(crate) next_claim_seq: u64,
    #[serde(default)]
    pub(crate) next_draft_seq: u64,
    #[serde(default)]
    pub(crate) next_wait_seq: u64,
    #[serde(default)]
    pub(crate) next_continue_seq: u64,
    #[serde(default)]
    pub(crate) next_checkpoint_seq: u64,
}

impl RunState {
    /// 当前 Run 快照中的节点定义。
    pub(crate) fn snapshot_node(&self, node_id: &NodeId) -> Option<&FlowNode> {
        self.run.snapshot.node(node_id)
    }

    /// 当前 Run 快照中的节点名。
    pub(crate) fn node_name(&self, node_id: &NodeId) -> String {
        self.snapshot_node(node_id).map(|node| node.name.clone()).unwrap_or_else(|| node_id.to_string())
    }

    /// 按轮次序号排序的轮次键列表（根轮次在最前）。
    pub(crate) fn active_round_keys(&self) -> Vec<RoundKey> {
        let mut keys = vec![RoundKey::root()];
        keys.extend(self.rounds.iter().map(|round| RoundKey::of(Some(&round.id))));
        keys
    }

    /// 给日志追加一条中文解释。
    pub(crate) fn log(
        &mut self,
        at_ms: i64,
        node_id: Option<NodeId>,
        round_id: Option<RoundId>,
        attempt_id: Option<AttemptId>,
        message: impl Into<String>,
    ) {
        let sequence = self.logs.len() as u64 + 1;
        self.logs.push(RunLogEntry {
            sequence,
            at_ms,
            node_id,
            round_id,
            attempt_id,
            message: message.into(),
        });
    }
}

/// 暂存的一条待写检查点（同一事务内最终状态会被嵌入每条检查点）。
#[derive(Debug, Clone)]
pub(crate) struct PendingCheckpoint {
    pub(crate) kind: CheckpointKind,
    pub(crate) attempt_id: Option<AttemptId>,
    pub(crate) node_id: Option<NodeId>,
    pub(crate) round_id: Option<RoundId>,
    pub(crate) phase: &'static str,
    pub(crate) detail: Value,
}

impl PendingCheckpoint {
    pub(crate) fn new(kind: CheckpointKind, attempt_id: Option<AttemptId>, phase: &'static str) -> Self {
        Self { kind, attempt_id, node_id: None, round_id: None, phase, detail: Value::Null }
    }

    pub(crate) fn with_node(mut self, node_id: impl Into<NodeId>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    pub(crate) fn with_round(mut self, round_id: Option<RoundId>) -> Self {
        self.round_id = round_id;
        self
    }

    pub(crate) fn with_detail(mut self, detail: Value) -> Self {
        self.detail = detail;
        self
    }
}

/// 一个 ready 节点的入边解析结果（供调度器处理）。
pub(crate) struct ReadyInput {
    pub(crate) edge: just_flow_core::EffectiveEdge,
    pub(crate) signal: FlowSignal,
}
