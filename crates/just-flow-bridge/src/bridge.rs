//! 工作流会话桥：把引擎的 Agent/Judge 动作接到真实 just-session 会话与 pi 扩展。
//!
//! 每个 Agent 回合：
//! 1. 已完成尝试直接返回缓存结果（不增加会话消息、不重新调用 pi）；
//! 2. 校验对话历史/会话文件可恢复性（不能恢复时明确报错，绝不静默新建对话）；
//! 3. 组装隐藏上下文快照、校验 just-catalog 有效 overlay 的 Skill/MCP；
//! 4. 给该对话注入 just-flow-tools 扩展、回环 IPC 环境变量与 --no-skills/--skill；
//! 5. 插入本回合的活动配置（含分发工具与 MCP），发送用户消息并轮询；
//! 6. 把扩展的 /flow/dispatch 请求交给调用线程上的引擎闭包提交；
//! 7. WaitingForUser 保留活动配置并记录 interaction_id，回答后在同一对话继续；
//! 8. 只有 Completed 才写入幂等缓存并产出 AgentTurnOutcome::Completed。

use std::collections::HashMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use just_catalog::Catalog;
use just_contracts::{ConversationMeta, ServiceError, ServiceResult};
use just_flow_core::{
    AgentRuntime, AgentTurnOutcome, AgentTurnRequest, AttemptId, DispatchToolBinding, FlowValue, NodeId,
    NodeKind, RunId,
};
use just_flow_engine::{DispatchCall, DispatchCallAck};
use just_session::{
    ConversationRuntimeOptions, InteractionResponse, PendingInteraction, SessionEvent, SessionOrchestrator,
    SessionSnapshot, StopStatus, TranscriptEntry, TurnId, TurnOutcome,
};
use just_settings::ApprovalAnswer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::context::{
    build_turn_context, format_agent_input, snapshot_file_path, AttemptKey, HiddenContextSnapshot,
    McpRegistration, TurnContextPlan,
};
use crate::ipc::{generate_capability_token, IpcServer};

const DEFAULT_TURN_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_JUDGE_TIMEOUT: Duration = Duration::from_secs(60);
const EXTENSION_TIMEOUT_MS: u64 = 15_000;

/// 桥接内部共享状态（仅回环 IPC 线程与桥接方法访问）。
pub(crate) struct BridgeShared {
    /// 本地能力令牌（只通过环境变量传给本桥启动的 pi 进程）。
    pub(crate) token: String,
    /// 只监听 127.0.0.1 的本地 URL。
    pub(crate) ipc_url: String,
    /// 活动回合、等待交互、已完成缓存与上下文快照。
    pub(crate) state: Mutex<BridgeRuntime>,
}

/// 活动回合/等待交互/已完成缓存的运行时状态。
#[derive(Default)]
pub(crate) struct BridgeRuntime {
    pub(crate) active_turns: HashMap<String, ActiveTurnConfig>,
    pub(crate) waiting: HashMap<String, WaitingTurn>,
    pub(crate) completed: HashMap<AttemptKey, AgentTurnOutcome>,
    pub(crate) context_snapshots: HashMap<AttemptKey, HiddenContextSnapshot>,
    pub(crate) pending_interaction_deliveries: HashMap<String, PendingInteractionDelivery>,
}

/// 桥接已消费回答但尚未成功交回引擎的待交付结果（供显式重试/诊断）。
///
/// 仅保存在当前桥接进程内；宿主重启后内存记录会丢失，重启时残留的等待点由
/// `FlowSessionDriver::recover_and_drive` / `continue_and_drive` 标记为中断并走“继续”恢复。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingInteractionDelivery {
    /// 所属工作流 Run。
    pub run_id: RunId,
    /// 被消费的等待交互 id。
    pub interaction_id: String,
    /// 桥接在同一会话/回合继续得到的代理结果。
    pub outcome: AgentTurnOutcome,
}

/// 当前对话正在执行的 Agent 回合配置（扩展通过 turn-context 读取）。
pub(crate) struct ActiveTurnConfig {
    pub(crate) run_id: RunId,
    pub(crate) node_id: NodeId,
    pub(crate) attempt_id: AttemptId,
    pub(crate) conversation_id: String,
    pub(crate) hidden_context_text: String,
    pub(crate) hidden_context_digest: String,
    pub(crate) dispatch_tools: Vec<DispatchToolBinding>,
    pub(crate) mcp_servers: Vec<McpRegistration>,
    pub(crate) dispatch_tx: mpsc::Sender<DispatchRequest>,
    pub(crate) dispatch_rx: Arc<Mutex<Receiver<DispatchRequest>>>,
}

/// 一次从扩展 IPC 转发给引擎闭包的分发调用。
pub(crate) struct DispatchRequest {
    pub(crate) call: DispatchCall,
    pub(crate) reply: mpsc::Sender<Result<DispatchCallAck, Vec<ServiceError>>>,
}

/// 等待用户回答（审批/追问）时记录的位置与 attempt 对应关系。
#[derive(Clone)]
pub(crate) struct WaitingTurn {
    pub(crate) conversation_id: String,
    pub(crate) turn_id: TurnId,
    pub(crate) attempt_key: AttemptKey,
}

/// 一次等待回答的类型（审批 vs 普通扩展追问）。
enum WaitingAnswer {
    Approval(ApprovalAnswer),
    Interaction(InteractionResponse),
}

/// 工作流真实会话桥（可 Clone；克隆共享同一回环 IPC、状态与 SessionOrchestrator）。
#[derive(Clone)]
pub struct FlowSessionBridge {
    pub(crate) shared: Arc<BridgeShared>,
    pub(crate) orchestrator: SessionOrchestrator,
    pub(crate) catalog: Catalog,
    pub(crate) data_dir: PathBuf,
    tools_extension: PathBuf,
    pub(crate) turn_timeout: Duration,
    pub(crate) judge_timeout: Duration,
    _server: Arc<IpcServer>,
}

impl FlowSessionBridge {
    /// 创建桥接：默认使用源码树里的 extensions/just-flow-tools/index.js（开发/测试便利）。
    /// 发布/装配二进制时请用 with_tools_extension 显式传入随产品打包的扩展路径。
    pub fn new(
        orchestrator: SessionOrchestrator,
        catalog: Catalog,
        data_dir: impl Into<PathBuf>,
    ) -> ServiceResult<Self> {
        let extension = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("extensions")
            .join("just-flow-tools")
            .join("index.js");
        Self::with_tools_extension(orchestrator, catalog, data_dir, extension)
    }

    /// 用指定 pi 扩展入口创建桥接。数据目录下会写入上下文快照、overlay 与判定会话文件；
    /// 回环 IPC 使用随机空闲端口与随机能力令牌，仅绑定 127.0.0.1。
    pub fn with_tools_extension(
        orchestrator: SessionOrchestrator,
        catalog: Catalog,
        data_dir: impl Into<PathBuf>,
        tools_extension: impl Into<PathBuf>,
    ) -> ServiceResult<Self> {
        let data_dir = data_dir.into();
        let tools_extension = tools_extension.into();
        if tools_extension.as_os_str().is_empty() || !tools_extension.is_file() {
            return Err(ServiceError::invalid_input(format!(
                "工作流 pi 扩展不存在或为空：{}",
                tools_extension.display()
            )));
        }
        fs::create_dir_all(&data_dir).map_err(|error| {
            ServiceError::unavailable(format!(
                "创建工作流网关数据目录失败（{}）：{error}",
                data_dir.display()
            ))
        })?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
            ServiceError::unavailable(format!("无法启动工作流回环 IPC（127.0.0.1:0）：{error}"))
        })?;
        let address = listener
            .local_addr()
            .map_err(|error| ServiceError::unavailable(format!("无法读取工作流回环 IPC 地址：{error}")))?;
        let ipc_url = format!("http://127.0.0.1:{}", address.port());
        let token = generate_capability_token();
        let shared = Arc::new(BridgeShared { token, ipc_url, state: Mutex::new(BridgeRuntime::default()) });
        let server =
            Arc::new(IpcServer::spawn(listener, Arc::clone(&shared)).map_err(|error| {
                ServiceError::unavailable(format!("无法启动工作流回环 IPC 线程：{error}"))
            })?);
        Ok(Self {
            shared,
            orchestrator,
            catalog,
            data_dir,
            tools_extension,
            turn_timeout: DEFAULT_TURN_TIMEOUT,
            judge_timeout: DEFAULT_JUDGE_TIMEOUT,
            _server: server,
        })
    }

    /// 覆盖等待 Agent 回合/Judge 判定的总超时（测试或宿主可调小）。
    pub fn with_timeouts(mut self, turn_timeout: Duration, judge_timeout: Duration) -> Self {
        self.turn_timeout = turn_timeout;
        self.judge_timeout = judge_timeout;
        self
    }

    /// 当前只用于本桥子进程的本地 IPC URL（127.0.0.1）。
    pub fn ipc_url(&self) -> &str {
        &self.shared.ipc_url
    }

    /// 数据目录（上下文快照/overlay/判定会话）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 使用的 just-flow-tools pi 扩展入口。
    pub fn tools_extension(&self) -> &Path {
        &self.tools_extension
    }

    /// 底层会话编排器（只读；用于查询消息、快照、事件和直接管理普通聊天会话）。
    pub fn orchestrator(&self) -> &SessionOrchestrator {
        &self.orchestrator
    }

    /// 底层能力目录（只读；用于测试或宿主查询）。
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// 订阅会话事件流（转发 just-session 的事件，包含工具卡/交互/回合变化）。
    pub fn subscribe(&self) -> Receiver<SessionEvent> {
        self.orchestrator.subscribe()
    }

    /// 当前所有待回答交互（审批或追问）。
    pub fn pending_interactions(&self) -> Vec<PendingInteraction> {
        self.orchestrator.all_pending_interactions()
    }

    /// 当前等待桥接回答的 interaction id 列表（已按审批/追问记录）。
    pub fn waiting_interaction_ids(&self) -> Vec<String> {
        let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut ids: Vec<String> = state.waiting.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// 当前已由桥接消费、但尚未成功交回引擎的等待交互结果（按 interaction id 排序）。
    ///
    /// 正常情况下为空；仅当 `FlowSessionDriver::deliver_approval_answer` /
    /// `deliver_interaction_answer` 在桥接成功返回后遇到存储/引擎交付失败时保留记录，
    /// 供调用方用 `FlowSessionDriver::retry_interaction_delivery` 或手工交付恢复。
    pub fn pending_interaction_deliveries(&self) -> Vec<PendingInteractionDelivery> {
        let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut records: Vec<PendingInteractionDelivery> =
            state.pending_interaction_deliveries.values().cloned().collect();
        records.sort_by(|left, right| left.interaction_id.cmp(&right.interaction_id));
        records
    }

    /// 读取单个待交付记录（不移除）。
    pub fn pending_interaction_delivery(&self, interaction_id: &str) -> Option<PendingInteractionDelivery> {
        let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending_interaction_deliveries.get(interaction_id).cloned()
    }

    /// 取出一个待交付记录（供宿主在引擎/存储恢复后手工交付；成功后由调用方负责不再放回）。
    pub fn take_pending_interaction_delivery(
        &self,
        interaction_id: &str,
    ) -> Option<PendingInteractionDelivery> {
        let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending_interaction_deliveries.remove(interaction_id)
    }

    pub(crate) fn stash_pending_interaction_delivery(&self, record: PendingInteractionDelivery) {
        let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending_interaction_deliveries.insert(record.interaction_id.clone(), record);
    }

    /// 清理工作流运行时选项（扩展/env/args）并恢复普通会话默认配置。
    ///
    /// 等价于 `clear_conversation_overlay_options(conversation_id)`：只清理工作流 overlay，
    /// 保留 just-runtime 提供的 base 选项；空闲 pi 进程会被安全关闭，下一次普通发送按
    /// base 配置重启并重放同一会话文件。若该对话仍有运行中的回合或待回答交互则返回
    /// `Conflict`，不修改配置。
    pub fn clear_conversation_runtime_options(&self, conversation_id: &str) -> ServiceResult<()> {
        self.orchestrator.clear_conversation_overlay_options(conversation_id)
    }

    /// 清理 Run 快照中所有 Agent 对话的工作流运行时选项，返回实际清理的对话数。
    ///
    /// 仅处理 `Run.snapshot` 里 `NodeKind::Agent` 绑定的对话；已删除的对话跳过。
    /// 任一仍存活的工作流对话正在运行/等待交互时返回 `Conflict`（不静默忽略）；
    /// 已进入终态、停止或中断/暂停的 Run 应在 `recover/continue` 或用户停止后调用。
    pub fn clear_run_runtime_options(&self, run_id: &RunId) -> ServiceResult<usize> {
        let run = self
            .orchestrator
            .store()
            .load_run(run_id)?
            .ok_or_else(|| ServiceError::not_found(format!("找不到工作流 Run「{run_id}」")))?;
        let mut conversations: Vec<String> = run
            .snapshot
            .nodes
            .iter()
            .filter_map(|node| match &node.kind {
                NodeKind::Agent { conversation_id } => Some(conversation_id.as_str().to_owned()),
                _ => None,
            })
            .collect();
        conversations.sort();
        conversations.dedup();
        let mut cleared = 0usize;
        for conversation_id in conversations {
            match self.orchestrator.get_conversation(&conversation_id) {
                Ok(_) => {
                    self.clear_conversation_runtime_options(&conversation_id)?;
                    cleared += 1;
                }
                Err(error) if error.code() == "not_found" => {}
                Err(error) => return Err(error),
            }
        }
        Ok(cleared)
    }

    pub(crate) fn waiting_turn(&self, interaction_id: &str) -> Option<(AttemptKey, String)> {
        let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .waiting
            .get(interaction_id)
            .map(|waiting| (waiting.attempt_key.clone(), waiting.conversation_id.clone()))
    }

    /// 等待交互是否仍由当前桥接实例与 just-session 同时持有（不是过期/重启残留）。
    pub(crate) fn is_waiting_interaction_live(&self, interaction_id: &str) -> bool {
        let Some((key, conversation_id)) = self.waiting_turn(interaction_id) else {
            return false;
        };
        {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(active) = state.active_turns.get(&conversation_id) else {
                return false;
            };
            if active.run_id != key.run_id
                || active.node_id != key.node_id
                || active.attempt_id != key.attempt_id
            {
                return false;
            }
        }
        self.orchestrator
            .pending_interactions(&conversation_id)
            .map(|pending| pending.iter().any(|item| item.interaction_id == interaction_id))
            .unwrap_or(false)
    }

    /// 丢弃一个已失效等待点的桥接状态；不会向 pi 回答审批或追问。
    pub(crate) fn discard_waiting_interaction(&self, interaction_id: &str) {
        let key = {
            let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.waiting.remove(interaction_id).map(|waiting| waiting.attempt_key)
        };
        if let Some(key) = key {
            let still_waiting = {
                let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.waiting.values().any(|waiting| waiting.attempt_key == key)
            };
            if !still_waiting {
                self.clear_attempt_state(&key);
            }
        }
    }

    /// 读取某次 Agent 尝试的隐藏上下文快照（内存优先，其次 data_dir/context 落盘文件）。
    pub fn context_snapshot(
        &self,
        run_id: &RunId,
        node_id: &NodeId,
        attempt_id: &AttemptId,
    ) -> ServiceResult<Option<HiddenContextSnapshot>> {
        let key =
            AttemptKey { run_id: run_id.clone(), node_id: node_id.clone(), attempt_id: attempt_id.clone() };
        {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(snapshot) = state.context_snapshots.get(&key) {
                return Ok(Some(snapshot.clone()));
            }
        }
        let path = snapshot_file_path(&self.data_dir, run_id, node_id, attempt_id);
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|error| {
            ServiceError::unavailable(format!("读取上下文快照失败（{}）：{error}", path.display()))
        })?;
        let snapshot: HiddenContextSnapshot = serde_json::from_str(&text).map_err(|error| {
            ServiceError::internal(format!("上下文快照不是合法 JSON（{}）：{error}", path.display()))
        })?;
        Ok(Some(snapshot))
    }

    /// 执行一个 Agent 回合，并把模型发起的 Dispatch 工具调用交给调用方提供的闭包。
    ///
    /// 通常由 FlowSessionDriver 传入 engine.submit_dispatch_call；闭包在调用本方法的
    /// 线程上同步执行，因此不需要 Engine: Send/Sync，也不会跨线程共享引擎可变状态。
    pub fn execute_turn_with_dispatch(
        &mut self,
        request: &AgentTurnRequest,
        handler: &mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>,
    ) -> ServiceResult<AgentTurnOutcome> {
        self.execute_turn_inner(request, Some(handler))
    }

    /// 回答一个等待中的审批，并在同一对话/同一回合上继续等待（分发调用交给 handler）。
    pub fn respond_approval_with_dispatch(
        &mut self,
        interaction_id: &str,
        answer: ApprovalAnswer,
        handler: &mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>,
    ) -> ServiceResult<AgentTurnOutcome> {
        self.respond_waiting(interaction_id, WaitingAnswer::Approval(answer), Some(handler))
    }

    /// 回答一个等待中的审批；若后续没有分发调用，可用此便捷方法（分发调用会被明确拒绝）。
    pub fn respond_approval(
        &mut self,
        interaction_id: &str,
        answer: ApprovalAnswer,
    ) -> ServiceResult<AgentTurnOutcome> {
        self.respond_waiting(interaction_id, WaitingAnswer::Approval(answer), None)
    }

    /// 回答一个等待中的普通追问（select/confirm/input/editor），并继续同一回合。
    pub fn respond_interaction_with_dispatch(
        &mut self,
        interaction_id: &str,
        response: InteractionResponse,
        handler: &mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>,
    ) -> ServiceResult<AgentTurnOutcome> {
        self.respond_waiting(interaction_id, WaitingAnswer::Interaction(response), Some(handler))
    }

    /// 回答一个等待中的普通追问（无分发闭包便捷方法）。
    pub fn respond_interaction(
        &mut self,
        interaction_id: &str,
        response: InteractionResponse,
    ) -> ServiceResult<AgentTurnOutcome> {
        self.respond_waiting(interaction_id, WaitingAnswer::Interaction(response), None)
    }

    /// 取消某个 attempt 对应的会话回合（向 pi 发送 abort）并立即清理桥接活动/等待状态。
    /// 真正终态仍由 just-session 记录（通常是 Aborted/Interrupted）；不会把取消当作 Completed。
    pub fn cancel_attempt(
        &self,
        run_id: &RunId,
        node_id: &NodeId,
        attempt_id: &AttemptId,
    ) -> ServiceResult<StopStatus> {
        let key =
            AttemptKey { run_id: run_id.clone(), node_id: node_id.clone(), attempt_id: attempt_id.clone() };
        let conversation_id = {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state
                .active_turns
                .values()
                .find(|active| {
                    active.run_id == key.run_id
                        && active.node_id == key.node_id
                        && active.attempt_id == key.attempt_id
                })
                .map(|active| active.conversation_id.clone())
        };
        let Some(conversation_id) = conversation_id else {
            return Ok(StopStatus::NoActiveTurn);
        };
        let status = self.orchestrator.stop(&conversation_id)?;
        self.clear_attempt_state(&key);
        Ok(status)
    }

    /// 取消某对话当前工作流回合并清理桥接状态。
    pub fn cancel_conversation(&self, conversation_id: &str) -> ServiceResult<StopStatus> {
        let key = {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.active_turns.get(conversation_id).map(|active| AttemptKey {
                run_id: active.run_id.clone(),
                node_id: active.node_id.clone(),
                attempt_id: active.attempt_id.clone(),
            })
        };
        let Some(key) = key else {
            return Ok(StopStatus::NoActiveTurn);
        };
        let status = self.orchestrator.stop(conversation_id)?;
        self.clear_attempt_state(&key);
        Ok(status)
    }

    fn execute_turn_inner(
        &mut self,
        request: &AgentTurnRequest,
        handler: Option<&mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>>,
    ) -> ServiceResult<AgentTurnOutcome> {
        request.validate()?;
        let key = AttemptKey::from_request(request);
        let conversation_id = request.conversation_id.as_str();
        {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(outcome) = state.completed.get(&key) {
                return Ok(outcome.clone());
            }
            if state.active_turns.contains_key(conversation_id) {
                return Err(ServiceError::conflict(format!(
                    "工作流对话「{conversation_id}」已有进行中的回合或等待回答的交互"
                )));
            }
        }
        self.ensure_conversation_recoverable(conversation_id)?;
        let run = self
            .orchestrator
            .store()
            .load_run(&request.run_id)?
            .ok_or_else(|| ServiceError::not_found(format!("找不到工作流 Run「{}」", request.run_id)))?;
        let user_text = if request.continue_interrupted {
            "继续".to_owned()
        } else {
            format_agent_input(request.input.as_ref())?
        };
        let plan =
            build_turn_context(&self.catalog, &self.data_dir, &run.workspace_id, conversation_id, request)?;
        let options = self.runtime_options(conversation_id, &plan);
        self.orchestrator.set_conversation_overlay_options(conversation_id, options)?;

        let (dispatch_tx, dispatch_rx) = mpsc::channel();
        let dispatch_rx = Arc::new(Mutex::new(dispatch_rx));
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.active_turns.contains_key(conversation_id) {
                return Err(ServiceError::conflict(format!(
                    "工作流对话「{conversation_id}」已有进行中的回合"
                )));
            }
            state.context_snapshots.insert(key.clone(), plan.snapshot.clone());
            state.active_turns.insert(
                conversation_id.to_owned(),
                ActiveTurnConfig {
                    run_id: request.run_id.clone(),
                    node_id: request.node_id.clone(),
                    attempt_id: request.attempt_id.clone(),
                    conversation_id: conversation_id.to_owned(),
                    hidden_context_text: plan.hidden_text.clone(),
                    hidden_context_digest: plan.hidden_digest.clone(),
                    dispatch_tools: request.dispatch_tools.clone(),
                    mcp_servers: plan.mcp_servers.clone(),
                    dispatch_tx,
                    dispatch_rx: Arc::clone(&dispatch_rx),
                },
            );
        }

        let turn_id = match self.orchestrator.send(conversation_id, &user_text) {
            Ok(turn_id) => turn_id,
            Err(error) => {
                self.clear_attempt_state(&key);
                return Err(error);
            }
        };
        let result = self.poll_turn(conversation_id, turn_id, &key, dispatch_rx, handler, self.turn_timeout);
        if result.is_err() {
            self.clear_attempt_state(&key);
        }
        result
    }

    fn ensure_conversation_recoverable(
        &self,
        conversation_id: &str,
    ) -> ServiceResult<(ConversationMeta, SessionSnapshot)> {
        let meta = self.orchestrator.get_conversation(conversation_id)?;
        let snapshot = self.orchestrator.snapshot(conversation_id)?;
        if !snapshot.pending_interactions.is_empty() {
            return Err(ServiceError::conflict(format!(
                "工作流对话「{conversation_id}」还有未回答的审批或追问，请先通过桥接回答"
            )));
        }
        let has_history = snapshot
            .entries
            .iter()
            .any(|entry| matches!(entry, TranscriptEntry::User { .. } | TranscriptEntry::Assistant { .. }));
        if has_history {
            let session_path = meta
                .session_path
                .as_deref()
                .or(snapshot.conversation.session_path.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let Some(session_path) = session_path else {
                return Err(ServiceError::unavailable(format!(
                    "工作流会话无法恢复：对话「{conversation_id}」已有历史但缺少 pi session_path；拒绝静默新建对话"
                )));
            };
            let path = Path::new(session_path);
            let metadata = fs::metadata(path).map_err(|error| {
                ServiceError::unavailable(format!(
                    "工作流会话无法恢复：找不到会话文件 {}（{error}）；拒绝静默新建对话",
                    path.display()
                ))
            })?;
            if metadata.len() == 0 {
                return Err(ServiceError::unavailable(format!(
                    "工作流会话无法恢复：会话文件为空 {}；拒绝静默新建对话",
                    path.display()
                )));
            }
        }
        Ok((meta, snapshot))
    }

    fn runtime_options(&self, conversation_id: &str, plan: &TurnContextPlan) -> ConversationRuntimeOptions {
        ConversationRuntimeOptions::default()
            .with_extension(self.tools_extension.clone())
            .with_env("JUST_FLOW_BRIDGE_URL", self.shared.ipc_url.clone())
            .with_env("JUST_FLOW_TOKEN", self.shared.token.clone())
            .with_env("JUST_FLOW_CONVERSATION_ID", conversation_id.to_owned())
            .with_env("JUST_FLOW_TIMEOUT_MS", EXTENSION_TIMEOUT_MS.to_string())
            .with_extra_args(plan.extra_args.clone())
    }

    fn poll_turn(
        &self,
        conversation_id: &str,
        turn_id: TurnId,
        key: &AttemptKey,
        dispatch_rx: Arc<Mutex<Receiver<DispatchRequest>>>,
        mut handler: Option<&mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>>,
        timeout: Duration,
    ) -> ServiceResult<AgentTurnOutcome> {
        let deadline = Instant::now() + timeout;
        loop {
            loop {
                let next = {
                    let receiver = dispatch_rx.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    receiver.try_recv()
                };
                match next {
                    Ok(request) => resolve_dispatch_request(request, &mut handler),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
            if Instant::now() >= deadline {
                let _ = self.orchestrator.stop(conversation_id);
                return Err(ServiceError::timeout(format!(
                    "等待工作流会话回合 #{turn_id} 完成超时（{} ms）",
                    timeout.as_millis()
                )));
            }
            match self.orchestrator.wait_turn(conversation_id, turn_id, Duration::from_millis(15)) {
                Ok(report) => match report.outcome {
                    TurnOutcome::Running => continue,
                    TurnOutcome::WaitingForInteraction => {
                        let Some(pending) = report.pending_interactions.first() else {
                            self.clear_attempt_state(key);
                            return Ok(AgentTurnOutcome::Interrupted {
                                reason: "会话等待用户交互，但 just-session 没有返回待回答交互".to_owned(),
                            });
                        };
                        let interaction_id = pending.interaction_id.clone();
                        let prompt = describe_pending(pending);
                        {
                            let mut state =
                                self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            state.waiting.insert(
                                interaction_id.clone(),
                                WaitingTurn {
                                    conversation_id: conversation_id.to_owned(),
                                    turn_id,
                                    attempt_key: key.clone(),
                                },
                            );
                        }
                        return Ok(AgentTurnOutcome::WaitingForUser { interaction_id, prompt });
                    }
                    TurnOutcome::Completed => {
                        loop {
                            let next = {
                                let receiver =
                                    dispatch_rx.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                receiver.try_recv()
                            };
                            match next {
                                Ok(request) => resolve_dispatch_request(request, &mut handler),
                                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                            }
                        }
                        let outcome =
                            AgentTurnOutcome::Completed { output: FlowValue::text(report.assistant_text) };
                        {
                            let mut state =
                                self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            state.completed.insert(key.clone(), outcome.clone());
                        }
                        self.clear_attempt_state(key);
                        return Ok(outcome);
                    }
                    TurnOutcome::Aborted | TurnOutcome::Interrupted | TurnOutcome::Failed => {
                        self.clear_attempt_state(key);
                        let reason =
                            report.error.filter(|message| !message.trim().is_empty()).unwrap_or_else(|| {
                                format!("会话回合以「{}」结束，未达到可靠完成", report.outcome.label_zh())
                            });
                        return Ok(AgentTurnOutcome::Interrupted { reason });
                    }
                },
                Err(error) if error.code() == "timeout" => continue,
                Err(error) => {
                    self.clear_attempt_state(key);
                    return Err(error);
                }
            }
        }
    }

    fn respond_waiting(
        &mut self,
        interaction_id: &str,
        answer: WaitingAnswer,
        handler: Option<&mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>>,
    ) -> ServiceResult<AgentTurnOutcome> {
        let waiting = {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.waiting.get(interaction_id).cloned().ok_or_else(|| {
                ServiceError::not_found(format!(
                    "找不到待回答的工作流交互「{interaction_id}」（可能已回答、过期或已取消）"
                ))
            })?
        };
        let dispatch_rx = {
            let state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(active) = state.active_turns.get(&waiting.conversation_id) else {
                return Err(ServiceError::not_found("对应的工作流回合已结束，无法继续回答"));
            };
            if active.run_id != waiting.attempt_key.run_id
                || active.node_id != waiting.attempt_key.node_id
                || active.attempt_id != waiting.attempt_key.attempt_id
            {
                return Err(ServiceError::conflict("等待交互与当前活动的工作流回合不匹配"));
            }
            Arc::clone(&active.dispatch_rx)
        };
        match answer {
            WaitingAnswer::Approval(approval) => {
                self.orchestrator.respond_approval(&waiting.conversation_id, interaction_id, approval)?;
            }
            WaitingAnswer::Interaction(response) => {
                self.orchestrator.respond_interaction(&waiting.conversation_id, interaction_id, response)?;
            }
        }
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.waiting.remove(interaction_id);
        }
        let result = self.poll_turn(
            &waiting.conversation_id,
            waiting.turn_id,
            &waiting.attempt_key,
            dispatch_rx,
            handler,
            self.turn_timeout,
        );
        if result.is_err() {
            self.clear_attempt_state(&waiting.attempt_key);
        }
        result
    }

    fn clear_attempt_state(&self, key: &AttemptKey) {
        let mut state = self.shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active_turns.retain(|_, active| {
            !(active.run_id == key.run_id
                && active.node_id == key.node_id
                && active.attempt_id == key.attempt_id)
        });
        state.waiting.retain(|_, waiting| waiting.attempt_key != *key);
    }
}

impl AgentRuntime for FlowSessionBridge {
    fn execute_turn(&mut self, request: &AgentTurnRequest) -> ServiceResult<AgentTurnOutcome> {
        self.execute_turn_inner(request, None)
    }
}

fn resolve_dispatch_request(
    request: DispatchRequest,
    handler: &mut Option<&mut dyn FnMut(DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>>>,
) {
    let result = match handler {
        Some(function) => function(request.call),
        None => Err(vec![ServiceError::unavailable("当前回合没有连接到引擎的分发通道，分发调用未提交")]),
    };
    let _ = request.reply.send(result);
}

fn describe_pending(pending: &PendingInteraction) -> String {
    if let Some(approval) = &pending.approval {
        return format!(
            "{}（等待审批，尚未授权）：目标 {}；原因：{}",
            pending.display_title(),
            approval.target_summary,
            approval.reason_zh
        );
    }
    let title = pending.display_title();
    let message = pending.message.trim();
    if message.is_empty() || message == title {
        format!("{title}（等待回答，尚未完成）")
    } else {
        format!("{title}：{message}（等待回答，尚未完成）")
    }
}

/// 计算文本的 SHA-256 十六进制摘要（供扩展/测试诊断；不涉及密钥）。
pub fn snapshot_digest(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
