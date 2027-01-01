//! 端口 trait 草案：FlowRepository、AgentRuntime、JudgeRuntime、PluginRuntime。
//!
//! 这些 trait 是同步、对象安全的（方法没有泛型参数、不返回 Self），
//! 可直接用 Box<dyn ...> 做动态分发，也便于引擎用泛型参数接收 fake/真实实现。
//! 所有 trait 共用 [ServiceError] 作为错误类型；实现方在适配层转换成自己的错误。
//!
//! 幂等约定：
//! - append_checkpoint 必须原子写入；相同 (run_id, kind, attempt_id) 且 attempt_id
//!   存在的重复追加视为成功且不新增记录。
//! - AgentRuntime / JudgeRuntime / PluginRuntime 请求都带稳定 attempt_id；
//!   PluginRuntime 必须按 (run_id, node_id, attempt_id) 幂等，重复调用返回同一逻辑结果，
//!   不得重复产生副作用。
//! - create_run 必须原子地保证每张地图/工作区同时最多一个活跃 Run。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::graph::{LoaderType, WorkflowDocument};
use crate::ids::{AttemptId, ConversationId, NodeId, NodeTypeId, RoundId, RunId};
use crate::judge::JudgeVerdict;
use crate::run::{Checkpoint, Run};
use crate::value::{FlowBatch, FlowSignal, FlowValue};
use just_contracts::ServiceError;

// ---------------------------------------------------------------------------
// FlowRepository
// ---------------------------------------------------------------------------

/// 工作流地图、Run 与检查点的持久化端口（由 JA-16 store 实现）。
pub trait FlowRepository {
    /// 加载某工作区的地图；不存在返回 Ok(None)。
    fn load_graph(&self, workspace_id: &str) -> Result<Option<WorkflowDocument>, ServiceError>;

    /// 乐观并发保存地图：
    /// - 当前 revision 必须等于 expected_revision（地图不存在按 0）；否则返回 conflict；
    /// - 实现以 expected_revision + 1 作为新 revision 持久化（忽略传入 document.revision），
    ///   返回新 revision。
    fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> Result<u64, ServiceError>;

    /// 按 ID 加载 Run。
    fn load_run(&self, run_id: &RunId) -> Result<Option<Run>, ServiceError>;

    /// 当前活跃 Run（非终态：Running/WaitingForUser/Paused/Interrupted）。
    fn active_run(&self, workspace_id: &str) -> Result<Option<Run>, ServiceError>;

    /// 原子创建 Run；若该工作区已有活跃 Run 返回 conflict。
    fn create_run(&mut self, run: Run) -> Result<(), ServiceError>;

    /// 保存 Run 的最新状态/原因/轮次等（不改变快照）。
    fn save_run(&mut self, run: &Run) -> Result<(), ServiceError>;

    /// 原子追加检查点；重复的 (run_id, kind, attempt_id)（attempt_id 存在时）幂等。
    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), ServiceError>;

    /// 加载某 Run 的全部检查点（按 sequence 升序）。
    fn load_checkpoints(&self, run_id: &RunId) -> Result<Vec<Checkpoint>, ServiceError>;
}

// ---------------------------------------------------------------------------
// AgentRuntime
// ---------------------------------------------------------------------------

/// 一次代理激活的输入种类。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentInput {
    /// 首领启动时的用户启动说明。
    StartInstruction { text: String },
    /// 角色被分发到的提示词。
    DispatchPrompt { prompt: String },
    /// 普通单值输入。
    Value { value: FlowValue },
    /// 汇合批值输入（首领收到带来源的结构化结果）。
    Batch { batch: FlowBatch },
}

/// 隐藏上下文贡献（Loader 注入；不冒充用户消息气泡）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextContribution {
    Prompt { loader_node_id: NodeId, text: String },
    File { loader_node_id: NodeId, path: String, text: String },
    Skill { loader_node_id: NodeId, skill_id: String },
    Mcp { loader_node_id: NodeId, mcp_id: String },
}

impl ContextContribution {
    /// 来源 Loader 的节点 ID。
    pub fn loader_node_id(&self) -> &NodeId {
        match self {
            Self::Prompt { loader_node_id, .. }
            | Self::File { loader_node_id, .. }
            | Self::Skill { loader_node_id, .. }
            | Self::Mcp { loader_node_id, .. } => loader_node_id,
        }
    }

    /// 对应的 Loader 子类型。
    pub fn loader_type(&self) -> LoaderType {
        match self {
            Self::Prompt { .. } => LoaderType::Prompt,
            Self::File { .. } => LoaderType::File,
            Self::Skill { .. } => LoaderType::Skill,
            Self::Mcp { .. } => LoaderType::Mcp,
        }
    }
}

/// 本次代理激活需要暴露的分发工具（仅当 Agent 有出边连到 Dispatch 节点）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchToolBinding {
    pub dispatch_node_id: NodeId,
    /// 暴露给模型的工具名（多个 Dispatch 节点时必须可区分）。
    pub tool_name: String,
    /// 该分发节点的目标 Agent 名（有序、唯一）。
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub description: String,
}

/// 一次代理回合（或继续）的请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTurnRequest {
    pub run_id: RunId,
    pub node_id: NodeId,
    pub conversation_id: ConversationId,
    pub attempt_id: AttemptId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 正常回合的输入；continue_interrupted=true 时必须为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<AgentInput>,
    /// 本次激活的隐藏上下文贡献（按 Loader 边序）。
    #[serde(default)]
    pub hidden_context: Vec<ContextContribution>,
    /// 需要暴露的分发工具。
    #[serde(default)]
    pub dispatch_tools: Vec<DispatchToolBinding>,
    /// true 表示该对话上一回合被中断：网关应在同一对话追加用户消息“继续”，
    /// 而不是重发 input 或新建会话。
    #[serde(default)]
    pub continue_interrupted: bool,
}

impl AgentTurnRequest {
    /// 构造正常回合请求。
    pub fn new(
        run_id: impl Into<RunId>,
        node_id: impl Into<NodeId>,
        conversation_id: impl Into<ConversationId>,
        attempt_id: impl Into<AttemptId>,
        input: AgentInput,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            node_id: node_id.into(),
            conversation_id: conversation_id.into(),
            attempt_id: attempt_id.into(),
            round_id: None,
            input: Some(input),
            hidden_context: Vec::new(),
            dispatch_tools: Vec::new(),
            continue_interrupted: false,
        }
    }

    /// 构造“继续被中断的代理回合”请求（不重发原输入）。
    pub fn continue_interrupted(
        run_id: impl Into<RunId>,
        node_id: impl Into<NodeId>,
        conversation_id: impl Into<ConversationId>,
        attempt_id: impl Into<AttemptId>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            node_id: node_id.into(),
            conversation_id: conversation_id.into(),
            attempt_id: attempt_id.into(),
            round_id: None,
            input: None,
            hidden_context: Vec::new(),
            dispatch_tools: Vec::new(),
            continue_interrupted: true,
        }
    }

    /// 设置轮次。
    pub fn with_round_id(mut self, round_id: impl Into<RoundId>) -> Self {
        self.round_id = Some(round_id.into());
        self
    }

    /// 基本一致性检查。
    pub fn validate(&self) -> Result<(), ServiceError> {
        if self.continue_interrupted && self.input.is_some() {
            return Err(ServiceError::invalid_input("继续被中断的代理回合时不能同时重发原 input"));
        }
        if !self.continue_interrupted && self.input.is_none() {
            return Err(ServiceError::invalid_input("代理回合缺少 input"));
        }
        if self.conversation_id.as_str().trim().is_empty() {
            return Err(ServiceError::invalid_input("Agent 节点缺少 conversation_id"));
        }
        Ok(())
    }
}

/// 一次代理回合的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AgentTurnOutcome {
    /// 回合正常结束并产出最终 assistant 输出。
    Completed { output: FlowValue },
    /// 等待审批或用户回答；不视为完成，携带关联 id 与提示。
    WaitingForUser { interaction_id: String, prompt: String },
    /// 取消/进程中断/未到 agent_settled；可继续。
    Interrupted { reason: String },
}

/// 代理回合执行端口（由 JA-18 网关实现；测试用 fake）。
pub trait AgentRuntime {
    /// 执行一次完整代理回合；continue_interrupted 请求语义见 [AgentTurnRequest]。
    /// 只有在收到可靠回合终态（如 pi 的 agent_settled）后才可返回 Completed。
    fn execute_turn(&mut self, request: &AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError>;
}

// ---------------------------------------------------------------------------
// JudgeRuntime
// ---------------------------------------------------------------------------

/// 一次判定请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeRequest {
    pub run_id: RunId,
    pub node_id: NodeId,
    pub attempt_id: AttemptId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 用户填写的自然语言判断条件。
    pub condition: String,
    /// 可选模型引用；None 表示继承全局默认模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_ref: Option<String>,
    /// 待判断的原值/批值（正常应为 Value/Batch）。
    pub input: FlowSignal,
}

/// 判定执行端口。实现必须解析并校验结构化结果；无效结果返回 ServiceError，
/// 不能吞错默认 No；重试一次的策略由引擎决定。
pub trait JudgeRuntime {
    fn judge(&mut self, request: &JudgeRequest) -> Result<JudgeVerdict, ServiceError>;
}

// ---------------------------------------------------------------------------
// PluginRuntime
// ---------------------------------------------------------------------------

/// 提供给某个插件输入端口的一组信号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginPortInput {
    pub port: String,
    #[serde(default)]
    pub values: Vec<FlowSignal>,
}

/// 一次第三方工作流节点调用请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginNodeRequest {
    pub run_id: RunId,
    pub node_id: NodeId,
    /// 幂等键：同一 (run_id, node_id, attempt_id) 重复调用不能产生重复副作用。
    pub attempt_id: AttemptId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 插件清单声明的节点类型 ID（带插件前缀）。
    pub type_id: NodeTypeId,
    #[serde(default = "empty_params")]
    pub params: Value,
    #[serde(default)]
    pub inputs: Vec<PluginPortInput>,
    /// 可选超时（毫秒）；None 使用宿主默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

fn empty_params() -> Value {
    Value::Object(serde_json::Map::new())
}

impl PluginNodeRequest {
    /// 构造请求（无输入、无超时覆盖）。
    pub fn new(
        run_id: impl Into<RunId>,
        node_id: impl Into<NodeId>,
        attempt_id: impl Into<AttemptId>,
        type_id: impl Into<NodeTypeId>,
        params: Value,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            node_id: node_id.into(),
            attempt_id: attempt_id.into(),
            round_id: None,
            type_id: type_id.into(),
            params,
            inputs: Vec::new(),
            timeout_ms: None,
        }
    }

    /// 幂等键（run_id/node_id/attempt_id）。
    pub fn idempotency_key(&self) -> (&RunId, &NodeId, &AttemptId) {
        (&self.run_id, &self.node_id, &self.attempt_id)
    }
}

/// 插件返回的一个输出端口信号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginPortOutput {
    pub port: String,
    pub signal: FlowSignal,
}

/// 插件节点调用的结构化输出。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginNodeResult {
    #[serde(default)]
    pub outputs: Vec<PluginPortOutput>,
}

impl PluginNodeResult {
    /// 取某个输出端口的信号。
    pub fn output(&self, port: &str) -> Option<&FlowSignal> {
        self.outputs.iter().find(|output| output.port == port).map(|output| &output.signal)
    }
}

/// 第三方工作流节点执行端口（由 JA-17 插件宿主实现；测试用 fake）。
pub trait PluginRuntime {
    fn invoke(&mut self, request: &PluginNodeRequest) -> Result<PluginNodeResult, ServiceError>;
}
