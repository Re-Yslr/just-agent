//! 公开 Engine API、查询投影与检查点提交。

use std::collections::BTreeMap;

use just_contracts::{Clock, ServiceError};
use just_flow_core::{
    AgentTurnOutcome, AttemptId, Checkpoint, CheckpointKind, EdgeId, JudgeVerdict, NodeId, NodePorts,
    NodeRunState, NodeRunStatus, NodeTypeRegistry, PluginNodeResult, Round, RoundId, Run, RunId, RunStatus,
    effective_graph_with_types, validate_graph_with_types,
};
use serde_json::{Value, json};

use crate::loader::{LoaderFileReader, StdLoaderFileReader, SystemClock};
use crate::model::{
    ActionStatus, DispatchCall, DispatchCallAck, ENGINE_CHECKPOINT_MARKER, ENGINE_STATE_VERSION,
    EngineAction, NodeInstance, NodeRuntime, PAUSE_REQUESTED_REASON, PendingCheckpoint, RunProjection,
    RunState, StartRequest, WaitingInteraction,
};
use crate::scheduling;

/// 工作流确定性执行引擎。
///
/// 引擎本身不保存跨调用内存状态：每个方法都从 `FlowRepository` 的 Run 与最后一条
/// 检查点恢复，因此进程重启/重建 Engine 后行为一致。时钟、节点类型注册表与
/// File Loader 读取器通过构造器注入。
pub struct Engine {
    pub(crate) repo: Box<dyn just_flow_core::FlowRepository>,
    pub(crate) clock: Box<dyn Clock>,
    pub(crate) registry: NodeTypeRegistry,
    pub(crate) file_reader: Box<dyn LoaderFileReader>,
}

impl Engine {
    /// 用 repository 与时钟创建引擎；节点类型默认只含内置六类，File Loader 使用真实文件系统。
    pub fn new(repo: Box<dyn just_flow_core::FlowRepository>, clock: Box<dyn Clock>) -> Self {
        Self {
            repo,
            clock,
            registry: NodeTypeRegistry::builtin(),
            file_reader: Box::new(StdLoaderFileReader),
        }
    }

    /// 使用系统时钟与内置节点类型。
    pub fn with_system_clock(repo: Box<dyn just_flow_core::FlowRepository>) -> Self {
        Self::new(repo, Box::new(SystemClock))
    }

    /// 注入包含插件节点描述符的 `NodeTypeRegistry`。
    pub fn with_node_types(
        repo: Box<dyn just_flow_core::FlowRepository>,
        clock: Box<dyn Clock>,
        registry: NodeTypeRegistry,
    ) -> Self {
        Self { repo, clock, registry, file_reader: Box::new(StdLoaderFileReader) }
    }

    /// 替换 File Loader 读取器（测试可注入确定性假件）。
    pub fn with_file_reader(mut self, file_reader: Box<dyn LoaderFileReader>) -> Self {
        self.file_reader = file_reader;
        self
    }

    // -----------------------------------------------------------------
    // 生命周期控制
    // -----------------------------------------------------------------

    /// 校验地图并启动一次新的 Run。
    ///
    /// - 读取 `workspace_id` 的当前地图，使用注入的注册表严格校验；
    /// - 写入不可变快照与 Run，只为首领准备启动回合；
    /// - 在返回前把 Loader 快照/首领提示词检查点写入 repository。
    ///
    /// 同一 `run_id` 重复调用是幂等的：返回已有 Run 的投影，不重复触发首领。
    pub fn start(&mut self, request: StartRequest) -> Result<RunProjection, ServiceError> {
        let StartRequest { run_id, workspace_id, instruction, max_rounds, workspace_root } = request;
        if run_id.as_str().trim().is_empty() {
            return Err(ServiceError::invalid_input("Run ID 不能为空"));
        }
        if workspace_id.trim().is_empty() {
            return Err(ServiceError::invalid_input("工作区 ID 不能为空"));
        }
        if let Some(existing) = self.repo.load_run(&run_id)? {
            if existing.workspace_id != workspace_id {
                return Err(ServiceError::conflict(format!(
                    "Run `{run_id}` 已属于工作区 `{}`",
                    existing.workspace_id
                )));
            }
            return self.projection(&run_id);
        }

        let document = self
            .repo
            .load_graph(&workspace_id)?
            .ok_or_else(|| ServiceError::not_found(format!("工作区 `{workspace_id}` 没有工作流地图")))?;
        let report = validate_graph_with_types(&document, &self.registry);
        if !report.is_valid() {
            let diagnostics = report
                .diagnostics
                .iter()
                .take(8)
                .map(|diagnostic| format!("[{}] {}", diagnostic.code.as_str(), diagnostic.message))
                .collect::<Vec<_>>()
                .join("；");
            return Err(ServiceError::invalid_input(format!("工作流图校验失败：{diagnostics}")));
        }
        let effective = effective_graph_with_types(&document, &self.registry);
        let leader_id = document
            .leader_node_id
            .clone()
            .ok_or_else(|| ServiceError::invalid_input("工作流图缺少首领节点"))?;
        let mut node_ports: BTreeMap<NodeId, NodePorts> = BTreeMap::new();
        for node in &effective.nodes {
            let ports = self.registry.ports_for_node(node)?;
            node_ports.insert(node.id.clone(), ports);
        }

        let now = self.clock.now_ms();
        let mut run = Run::new(run_id.clone(), workspace_id.clone(), document.clone(), now);
        if let Some(max_rounds) = max_rounds {
            if max_rounds == 0 {
                return Err(ServiceError::invalid_input("最大轮次必须大于 0"));
            }
            run = run.with_max_rounds(max_rounds);
        }
        let mut nodes: BTreeMap<NodeId, NodeRuntime> = BTreeMap::new();
        for node in &document.nodes {
            nodes.insert(node.id.clone(), NodeRuntime::default());
        }
        let mut state = RunState {
            engine_version: ENGINE_STATE_VERSION,
            run,
            workspace_root,
            effective,
            node_ports,
            leader_id: leader_id.clone(),
            nodes,
            rounds: Vec::new(),
            actions: Vec::new(),
            attempts: Vec::new(),
            logs: Vec::new(),
            final_answer: None,
            leader_final: false,
            pause_pending: false,
            next_attempt_seq: 0,
            next_action_seq: 0,
            next_claim_seq: 0,
            next_draft_seq: 0,
            next_wait_seq: 0,
            next_continue_seq: 0,
            next_checkpoint_seq: 1,
        };
        let leader_node = state
            .effective
            .nodes
            .iter()
            .find(|node| node.id == leader_id)
            .cloned()
            .ok_or_else(|| ServiceError::internal("校验通过但有效图中找不到首领节点"))?;
        let instruction_text = if instruction.trim().is_empty() {
            "按已制定的计划开始执行".to_string()
        } else {
            instruction
        };
        let now = touch(&mut state, now);
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        scheduling::prepare_agent_activation(
            self,
            &mut state,
            &mut pending,
            &leader_node,
            crate::model::RoundKey::root(),
            just_flow_core::AgentInput::StartInstruction { text: instruction_text },
            now,
        )?;
        scheduling::finalize_status(&mut state, now);

        // 先原子创建 Run（repository 约束每图至多一个活跃 Run），再写检查点。
        self.repo.create_run(state.run.clone())?;
        self.commit(&mut state, pending, now)?;
        Ok(self.project_state(&state))
    }

    /// 请求在安全点暂停：停止签发新动作；已认领的代理/判定/插件调用仍可交付结果并落盘。
    ///
    /// 返回时 Run 状态为 `Paused`；若仍有已发起的动作，其回调会继续被接受并记录，
    /// 之后不会再产生新调度，直到 [Self::continue_run]。
    pub fn pause(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        match state.run.status {
            RunStatus::Paused => return Ok(self.project_state(&state)),
            RunStatus::Running | RunStatus::WaitingForUser => {}
            other => {
                return Err(ServiceError::invalid_input(format!(
                    "Run 当前状态为「{}」，不能暂停",
                    other.label_zh()
                )));
            }
        }
        if state.pause_pending {
            return Ok(self.project_state(&state));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let active = state.actions.iter().filter(|a| a.status == ActionStatus::InFlight).count();
        if active > 0 {
            // 真正的安全点：已发起的调用结束并写检查点后才切换为 Paused；
            // 在此之前不再认领新动作，但收下并记录在途调用的结果。
            state.pause_pending = true;
            state.run.reason = Some(PAUSE_REQUESTED_REASON.to_string());
            state.run.finished_at = None;
            state.log(
                t,
                None,
                None,
                None,
                format!("请求暂停：停止调度新工作，等待 {active} 个已发起的调用到达安全点"),
            );
        } else {
            state.pause_pending = false;
            state.run.status = RunStatus::Paused;
            state.run.reason = Some("用户暂停".to_string());
            state.run.finished_at = None;
            state.log(t, None, None, None, "请求暂停：停止调度新工作");
        }
        self.repo.save_run(&state.run)?;
        Ok(self.project_state(&state))
    }

    /// 停止 Run：进入终态 `Stopped`，忽略所有后续回调，且不允许继续。
    pub fn stop(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        if state.run.status == RunStatus::Stopped {
            return Ok(self.project_state(&state));
        }
        if state.run.status == RunStatus::Completed {
            return Err(ServiceError::invalid_input("Run 已完成，不能停止"));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        state.pause_pending = false;
        state.run.status = RunStatus::Stopped;
        state.run.reason = Some("用户停止".to_string());
        state.run.finished_at = Some(t);
        state.log(t, None, None, None, "用户停止 Run；后续回调将被忽略");
        self.repo.save_run(&state.run)?;
        Ok(self.project_state(&state))
    }

    /// 应用重启后调用：把上次进程留下的未结束活跃 Run 标记为可继续的中断态。
    ///
    /// - `Running` 或带有已认领调用的 `Paused` 变为 `Interrupted`；
    /// - 已到安全点的 `Paused`、`WaitingForUser` 保持原状态；
    /// - 终态不变。不会自动调用任何 runtime。
    pub fn recover_after_restart(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        let has_in_flight = state.actions.iter().any(|action| action.status == ActionStatus::InFlight);
        let should_interrupt = matches!(state.run.status, RunStatus::Running)
            || (matches!(state.run.status, RunStatus::Paused | RunStatus::WaitingForUser) && has_in_flight);
        if !should_interrupt {
            return Ok(self.project_state(&state));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        state.pause_pending = false;
        state.run.status = RunStatus::Interrupted;
        state.run.reason = Some("应用上次关闭时运行尚未结束，点击继续恢复".to_string());
        state.run.finished_at = None;
        state.log(t, None, None, None, "重启恢复：上次未结束的运行标记为已中断，等待用户继续");
        self.repo.save_run(&state.run)?;
        Ok(self.project_state(&state))
    }

    /// 对工作区当前活跃 Run 执行 [Self::recover_after_restart]。
    pub fn recover_active_after_restart(
        &mut self,
        workspace_id: &str,
    ) -> Result<Option<RunProjection>, ServiceError> {
        let Some(run) = self.repo.active_run(workspace_id)? else {
            return Ok(None);
        };
        self.recover_after_restart(&run.id).map(Some)
    }

    /// 继续 Run（`Paused` 直接恢复调度；`Interrupted` 按 ADR 0002 继续）。
    ///
    /// - 已完成节点/对话结果永不重调；
    /// - 被中断的 Agent 回合签发带 `continue_interrupted=true` 的新请求（同一会话）；
    /// - 无对话的未完成判定/插件/汇合步骤从最后检查点重算，插件复用原 attempt 幂等键；
    /// - `Completed`/`Stopped` 返回错误；`Running`/`WaitingForUser` 幂等返回当前投影。
    pub fn continue_run(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        match state.run.status {
            RunStatus::Running | RunStatus::WaitingForUser => return Ok(self.project_state(&state)),
            RunStatus::Completed => {
                return Err(ServiceError::invalid_input("Run 已完成，不能继续"));
            }
            RunStatus::Stopped => {
                return Err(ServiceError::invalid_input("Run 已停止，不能继续；再次运行请新建 Run"));
            }
            RunStatus::Paused | RunStatus::Interrupted => {}
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let was_interrupted = state.run.status == RunStatus::Interrupted;
        state.pause_pending = false;
        state.run.status = RunStatus::Running;
        state.run.reason = None;
        state.run.finished_at = None;
        state.log(
            t,
            None,
            None,
            None,
            if was_interrupted {
                "用户继续：从最后检查点恢复"
            } else {
                "用户继续：恢复调度"
            },
        );
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        if was_interrupted {
            scheduling::requeue_after_interrupt(self, &mut state, &mut pending, t)?;
        }
        scheduling::resume_pending_dispatch_commits(self, &mut state, &mut pending, t)?;
        if state.run.status == RunStatus::Running && !state.pause_pending {
            scheduling::advance(self, &mut state, &mut pending, t)?;
            scheduling::finalize_status(&mut state, t);
        }
        settle_pause_if_ready(&mut state, t);
        self.commit(&mut state, pending, t)?;
        Ok(self.project_state(&state))
    }

    // -----------------------------------------------------------------
    // 动作认领与结果交付
    // -----------------------------------------------------------------

    /// 认领最早排队的动作并标记为 InFlight（先把认领状态写入检查点）。
    ///
    /// 返回的请求由调用方执行：代理交 [Self::deliver_agent_outcome]，判定交
    /// [Self::deliver_judge_outcome]，插件交 [Self::deliver_plugin_outcome]。
    /// 暂停/中断/等待/终态下不会签发新动作。
    pub fn claim_next_action(&mut self, run_id: &RunId) -> Result<Option<EngineAction>, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        if state.run.status != RunStatus::Running || state.pause_pending {
            return Ok(None);
        }
        let Some(index) = state.actions.iter().position(|action| action.status == ActionStatus::Queued)
        else {
            return Ok(None);
        };
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let action = state.actions[index].request.clone();
        let kind = claim_checkpoint_kind(&action);
        let round = action_round_id(&action);
        let node = action.node_id().clone();
        let attempt = action.attempt_id().clone();
        state.next_claim_seq = state.next_claim_seq.saturating_add(1);
        let claim_seq = state.next_claim_seq;
        state.actions[index].status = ActionStatus::InFlight;
        state.log(
            t,
            Some(node.clone()),
            round.clone(),
            Some(attempt.clone()),
            format!("已认领动作（#{}），等待运行时结果", state.actions[index].id),
        );
        let key = AttemptId::new(format!("{attempt}#claim:{claim_seq}"));
        let pending = vec![
            PendingCheckpoint::new(kind, Some(key), "claimed")
                .with_node(node)
                .with_round(round)
                .with_detail(json!({"action_attempt_id": attempt, "action_id": state.actions[index].id})),
        ];
        self.commit(&mut state, pending, t)?;
        Ok(Some(action))
    }

    /// 交付一次代理回合结果。`Err` 视为回合错误/中断，进入可继续的 Interrupted。
    ///
    /// 重复回调、过期 attempt 或终态后的回调是无害的 no-op。
    pub fn deliver_agent_outcome(
        &mut self,
        run_id: &RunId,
        attempt_id: &AttemptId,
        outcome: Result<AgentTurnOutcome, ServiceError>,
    ) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        let has_action = state.actions.iter().any(|action| {
            action.attempt_id == *attempt_id
                && action.status == ActionStatus::InFlight
                && matches!(action.request, EngineAction::Agent(_))
        });
        if !has_action
            || !matches!(state.run.status, RunStatus::Running | RunStatus::Paused | RunStatus::Interrupted)
        {
            return Ok(self.project_state(&state));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        let changed = scheduling::deliver_agent(self, &mut state, &mut pending, attempt_id, outcome, t)?;
        if !changed {
            return Ok(self.project_state(&state));
        }
        if state.run.status == RunStatus::Running && !state.pause_pending {
            scheduling::advance(self, &mut state, &mut pending, t)?;
            scheduling::finalize_status(&mut state, t);
        }
        settle_pause_if_ready(&mut state, t);
        self.commit(&mut state, pending, t)?;
        Ok(self.project_state(&state))
    }

    /// 交付一次判定结果。错误表示无效结构化输出/运行时失败；引擎最多重试一次。
    pub fn deliver_judge_outcome(
        &mut self,
        run_id: &RunId,
        attempt_id: &AttemptId,
        outcome: Result<JudgeVerdict, ServiceError>,
    ) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        let has_action = state.actions.iter().any(|action| {
            action.attempt_id == *attempt_id
                && action.status == ActionStatus::InFlight
                && matches!(action.request, EngineAction::Judge(_))
        });
        if !has_action
            || !matches!(state.run.status, RunStatus::Running | RunStatus::Paused | RunStatus::Interrupted)
        {
            return Ok(self.project_state(&state));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        let changed = scheduling::deliver_judge(self, &mut state, &mut pending, attempt_id, outcome, t)?;
        if !changed {
            return Ok(self.project_state(&state));
        }
        if state.run.status == RunStatus::Running && !state.pause_pending {
            scheduling::advance(self, &mut state, &mut pending, t)?;
            scheduling::finalize_status(&mut state, t);
        }
        settle_pause_if_ready(&mut state, t);
        self.commit(&mut state, pending, t)?;
        Ok(self.project_state(&state))
    }

    /// 交付一次插件节点结果。错误使节点失败且 Run 可继续；重试复用同一 attempt 幂等键。
    pub fn deliver_plugin_outcome(
        &mut self,
        run_id: &RunId,
        attempt_id: &AttemptId,
        outcome: Result<PluginNodeResult, ServiceError>,
    ) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        let has_action = state.actions.iter().any(|action| {
            action.attempt_id == *attempt_id
                && action.status == ActionStatus::InFlight
                && matches!(action.request, EngineAction::Plugin(_))
        });
        if !has_action
            || !matches!(state.run.status, RunStatus::Running | RunStatus::Paused | RunStatus::Interrupted)
        {
            return Ok(self.project_state(&state));
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        let changed = scheduling::deliver_plugin(self, &mut state, &mut pending, attempt_id, outcome, t)?;
        if !changed {
            return Ok(self.project_state(&state));
        }
        if state.run.status == RunStatus::Running && !state.pause_pending {
            scheduling::advance(self, &mut state, &mut pending, t)?;
            scheduling::finalize_status(&mut state, t);
        }
        settle_pause_if_ready(&mut state, t);
        self.commit(&mut state, pending, t)?;
        Ok(self.project_state(&state))
    }

    /// 交付用户对审批/追问的回答之后，网关继续同一对话所得到的回合结果。
    ///
    /// 这不是 `continue_interrupted`：不会向对话发送“继续”，只解除该节点的
    /// `WaitingForUser` 并恢复调度；重复或过期的 interaction_id 是无害 no-op。
    pub fn deliver_user_interaction(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
        outcome: Result<AgentTurnOutcome, ServiceError>,
    ) -> Result<RunProjection, ServiceError> {
        let Some(mut state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        if interaction_id.trim().is_empty() {
            return Err(ServiceError::invalid_input("interaction_id 不能为空"));
        }
        let has_waiting = state.nodes.values().any(|runtime| {
            runtime.instances.values().any(|inst| {
                inst.waiting.as_ref().is_some_and(|waiting| waiting.interaction_id == interaction_id)
            })
        });
        if !has_waiting {
            return Ok(self.project_state(&state));
        }
        match state.run.status {
            RunStatus::Interrupted => {
                return Err(ServiceError::conflict(
                    "Run 当前为中断态，不能交付用户交互结果；请先调用 continue_run 恢复后再回答",
                ));
            }
            RunStatus::Stopped | RunStatus::Completed => return Ok(self.project_state(&state)),
            _ => {}
        }
        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        let was_waiting_run = state.run.status == RunStatus::WaitingForUser;
        if was_waiting_run {
            state.run.status = RunStatus::Running;
            state.run.reason = None;
            state.run.finished_at = None;
        }
        let mut pending: Vec<PendingCheckpoint> = Vec::new();
        let changed =
            scheduling::deliver_user_interaction(self, &mut state, &mut pending, interaction_id, outcome, t)?;
        if !changed {
            return Ok(self.project_state(&state));
        }
        if state.run.status == RunStatus::Running && !state.pause_pending {
            scheduling::advance(self, &mut state, &mut pending, t)?;
            scheduling::finalize_status(&mut state, t);
        }
        settle_pause_if_ready(&mut state, t);
        self.commit(&mut state, pending, t)?;
        Ok(self.project_state(&state))
    }

    /// 在代理回合理提交一次 Dispatch 工具调用（先草稿，不触发下游）。
    ///
    /// 未知目标、重复填槽、空提示词、错误 attempt 均即时返回错误且不修改草稿；
    /// 成功时只落盘草稿并把控制权交还模型，回合仍可继续纠正或补齐。
    pub fn submit_dispatch_call(&mut self, call: DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>> {
        let state = match self.load_state(&call.run_id) {
            Ok(Some(state)) => state,
            Ok(None) => return Err(vec![not_found_run(&call.run_id)]),
            Err(error) => return Err(vec![error]),
        };
        if !matches!(state.run.status, RunStatus::Running | RunStatus::Paused) {
            return Err(vec![ServiceError::invalid_input(format!(
                "Run 当前状态为「{}」，不能提交分发草稿",
                state.run.status.label_zh()
            ))]);
        }
        let Some(action_index) = state.actions.iter().position(|action| {
            action.attempt_id == call.attempt_id
                && action.node_id == call.node_id
                && action.status == ActionStatus::InFlight
                && matches!(action.request, EngineAction::Agent(_))
        }) else {
            return Err(vec![ServiceError::invalid_input(format!(
                "节点 `{}` 没有正在执行的代理回合 `{}`，不能提交分发草稿",
                call.node_id, call.attempt_id
            ))]);
        };
        let mut state = state;
        let round_key = state.actions[action_index].round_key.clone();
        let node_key = call.node_id.clone();
        let runtime = state
            .nodes
            .get_mut(&node_key)
            .ok_or_else(|| vec![ServiceError::internal(format!("找不到节点 `{node_key}` 的运行状态"))])?;
        let Some(instance) = runtime.instances.get_mut(&round_key) else {
            return Err(vec![ServiceError::invalid_input("代理回合没有对应的运行实例")]);
        };
        let Some(binding) = instance
            .dispatch_tools
            .iter()
            .find(|binding| binding.dispatch_node_id == call.dispatch_node_id)
            .cloned()
        else {
            return Err(vec![ServiceError::invalid_input(format!(
                "当前代理回合没有暴露分发工具 `{}`",
                call.dispatch_node_id
            ))]);
        };
        // 先记录“这个 Dispatch 工具确实被调用过”，即使这次参数被拒绝。
        // 这样回合结束时 0 槽/仅失败调用也会进入 dispatch_incomplete，而不是被当作
        // 从未调用分发工具而直接 Completed。
        instance.called_dispatches.insert(call.dispatch_node_id.clone());
        let draft = instance
            .drafts
            .entry(call.dispatch_node_id.clone())
            .or_insert_with(|| just_flow_core::DispatchDraft::new(binding.targets.clone()));
        let submit_result = draft.submit(call.target.clone(), call.prompt.clone());
        let remaining = draft.missing_targets();
        let complete = draft.is_complete();
        let filled = draft.slots.len();

        let now = self.clock.now_ms();
        let t = touch(&mut state, now);
        state.next_draft_seq = state.next_draft_seq.saturating_add(1);
        let draft_seq = state.next_draft_seq;
        let checkpoint_key =
            AttemptId::new(format!("{}#draft:{}:{draft_seq}", call.attempt_id, call.dispatch_node_id));
        match submit_result {
            Ok(()) => {
                state.log(
                    t,
                    Some(call.node_id.clone()),
                    None,
                    Some(call.attempt_id.clone()),
                    format!(
                        "分发草稿：节点 `{}` 接收目标「{}」（已填 {filled}，剩余 {}）",
                        call.dispatch_node_id,
                        call.target,
                        remaining.len()
                    ),
                );
                let pending = vec![
                    PendingCheckpoint::new(CheckpointKind::Dispatch, Some(checkpoint_key), "draft_update")
                        .with_node(call.dispatch_node_id.clone())
                        .with_detail(json!({
                            "agent_node_id": call.node_id,
                            "agent_attempt_id": call.attempt_id,
                            "target": &call.target,
                            "remaining_targets": remaining,
                        })),
                ];
                self.commit(&mut state, pending, t).map_err(|error| vec![error])?;
                Ok(DispatchCallAck {
                    dispatch_node_id: call.dispatch_node_id,
                    accepted_target: call.target,
                    remaining_targets: remaining,
                    complete,
                })
            }
            Err(errors) => {
                let messages: Vec<String> = errors.iter().map(|error| error.message().to_string()).collect();
                state.log(
                    t,
                    Some(call.node_id.clone()),
                    None,
                    Some(call.attempt_id.clone()),
                    format!(
                        "分发工具调用被拒绝；节点 `{}` 已记录为尝试过，草稿保持不变：{}",
                        call.dispatch_node_id,
                        messages.join("；")
                    ),
                );
                let pending = vec![
                    PendingCheckpoint::new(CheckpointKind::Dispatch, Some(checkpoint_key), "draft_rejected")
                        .with_node(call.dispatch_node_id.clone())
                        .with_detail(json!({
                            "agent_node_id": call.node_id,
                            "agent_attempt_id": call.attempt_id,
                            "target": call.target,
                            "prompt": call.prompt,
                            "errors": messages,
                            "remaining_targets": remaining,
                        })),
                ];
                self.commit(&mut state, pending, t).map_err(|error| vec![error])?;
                Err(errors)
            }
        }
    }

    // -----------------------------------------------------------------
    // 查询
    // -----------------------------------------------------------------

    /// 查询指定 Run 的当前投影（包括历史终态 Run）。
    pub fn projection(&self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        let Some(state) = self.load_state(run_id)? else {
            return Err(not_found_run(run_id));
        };
        Ok(self.project_state(&state))
    }

    /// 查询工作区当前活跃 Run 的投影；没有活跃 Run 返回 None。
    pub fn projection_for_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Option<RunProjection>, ServiceError> {
        let Some(run) = self.repo.active_run(workspace_id)? else {
            return Ok(None);
        };
        self.projection(&run.id).map(Some)
    }

    // -----------------------------------------------------------------
    // 内部：加载、提交、投影
    // -----------------------------------------------------------------

    pub(crate) fn load_state(&self, run_id: &RunId) -> Result<Option<RunState>, ServiceError> {
        let Some(stored_run) = self.repo.load_run(run_id)? else {
            return Ok(None);
        };
        let checkpoints = self.repo.load_checkpoints(run_id)?;
        let Some(last) = checkpoints.iter().rev().find(|checkpoint| {
            checkpoint.payload.get("engine").and_then(Value::as_str) == Some(ENGINE_CHECKPOINT_MARKER)
        }) else {
            return Err(ServiceError::internal(format!("Run `{run_id}` 没有可恢复的引擎检查点")));
        };
        let state_value = last
            .payload
            .get("state")
            .cloned()
            .ok_or_else(|| ServiceError::internal("引擎检查点缺少 state 载荷"))?;
        let mut state: RunState = serde_json::from_value(state_value)
            .map_err(|error| ServiceError::internal(format!("引擎检查点状态无法反序列化：{error}")))?;
        if state.engine_version != ENGINE_STATE_VERSION {
            return Err(ServiceError::internal(format!("不支持的引擎检查点版本 {}", state.engine_version)));
        }
        // 控制操作（pause/stop/continue/recover）只更新 Run 投影；严格更新的时间戳标识它们。
        if stored_run.updated_at > state.run.updated_at {
            state.run.status = stored_run.status;
            state.run.reason = stored_run.reason;
            state.run.finished_at = stored_run.finished_at;
            state.run.updated_at = stored_run.updated_at;
        }
        // 暂停请求以 Run 投影中的专用 reason 持久化（无需额外控制检查点）。
        state.pause_pending = state.run.status == RunStatus::Running
            && state.run.reason.as_deref() == Some(PAUSE_REQUESTED_REASON);
        Ok(Some(state))
    }

    pub(crate) fn commit(
        &mut self,
        state: &mut RunState,
        pending: Vec<PendingCheckpoint>,
        now: i64,
    ) -> Result<(), ServiceError> {
        if !pending.is_empty() {
            let first = state.next_checkpoint_seq.max(1);
            state.next_checkpoint_seq = first + pending.len() as u64;
            for (offset, checkpoint_data) in pending.into_iter().enumerate() {
                let PendingCheckpoint { kind, attempt_id, node_id, round_id, phase, detail } =
                    checkpoint_data;
                let payload = json!({
                    "engine": ENGINE_CHECKPOINT_MARKER,
                    "version": ENGINE_STATE_VERSION,
                    "phase": phase,
                    "detail": detail,
                    "state": &*state,
                });
                let mut checkpoint =
                    Checkpoint::new(state.run.id.clone(), first + offset as u64, kind, payload, now);
                if let Some(node_id) = node_id {
                    checkpoint = checkpoint.with_node(node_id);
                }
                if let Some(round_id) = round_id {
                    checkpoint = checkpoint.with_round(round_id);
                }
                if let Some(attempt_id) = attempt_id {
                    checkpoint = checkpoint.with_attempt(attempt_id);
                }
                self.repo.append_checkpoint(checkpoint)?;
            }
        }
        self.repo.save_run(&state.run)?;
        Ok(())
    }

    pub(crate) fn project_state(&self, state: &RunState) -> RunProjection {
        let stopped = state.run.status == RunStatus::Stopped;
        let mut nodes = Vec::with_capacity(state.run.snapshot.nodes.len());
        for node in &state.run.snapshot.nodes {
            if state.effective.bypassed_nodes.iter().any(|bypassed| bypassed.node_id == node.id) {
                nodes.push(NodeRunState {
                    node_id: node.id.clone(),
                    status: NodeRunStatus::Bypassed,
                    round_id: None,
                    attempt_id: None,
                    detail: Some("已屏蔽并由上游直连下游（旁路透传）".to_string()),
                });
                continue;
            }
            if let Some(blocked) =
                state.effective.blocked_nodes.iter().find(|blocked| blocked.node_id == node.id)
            {
                nodes.push(NodeRunState {
                    node_id: node.id.clone(),
                    status: NodeRunStatus::Skipped,
                    round_id: None,
                    attempt_id: None,
                    detail: Some(format!("已屏蔽且未产出：{}", blocked.reason.label_zh())),
                });
                continue;
            }
            let runtime = state.nodes.get(&node.id);
            let latest = runtime.and_then(|runtime| latest_instance(state, runtime));
            if let Some(instance) = latest {
                let active_at_stop = stopped
                    && matches!(
                        instance.status,
                        NodeRunStatus::Running | NodeRunStatus::WaitingForUser | NodeRunStatus::WaitingInput
                    );
                nodes.push(NodeRunState {
                    node_id: node.id.clone(),
                    status: if active_at_stop { NodeRunStatus::Interrupted } else { instance.status },
                    round_id: instance.round.clone(),
                    attempt_id: instance.attempt_id.clone(),
                    detail: if active_at_stop {
                        Some("用户停止：该节点未完成".to_string())
                    } else {
                        instance.detail.clone()
                    },
                });
                continue;
            }
            let partial = runtime.and_then(|runtime| waiting_input_detail(state, node, runtime));
            if let Some((round_id, detail)) = partial {
                nodes.push(NodeRunState {
                    node_id: node.id.clone(),
                    status: if stopped { NodeRunStatus::Interrupted } else { NodeRunStatus::WaitingInput },
                    round_id,
                    attempt_id: None,
                    detail: Some(if stopped {
                        "用户停止：部分入边已到达但节点未完成".to_string()
                    } else {
                        detail
                    }),
                });
            } else {
                nodes.push(NodeRunState::new(node.id.clone(), NodeRunStatus::Idle));
            }
        }

        let waiting_interactions = if stopped {
            Vec::new()
        } else {
            state
                .nodes
                .values()
                .flat_map(|runtime| runtime.instances.values())
                .filter_map(|instance| {
                    let waiting = instance.waiting.as_ref()?;
                    Some(WaitingInteraction {
                        node_id: instance.node_id.clone(),
                        round_id: instance.round.clone(),
                        attempt_id: instance.attempt_id.clone()?,
                        interaction_id: waiting.interaction_id.clone(),
                        prompt: waiting.prompt.clone(),
                    })
                })
                .collect::<Vec<_>>()
        };
        let queued_actions = if stopped {
            0
        } else {
            state.actions.iter().filter(|action| action.status == ActionStatus::Queued).count()
        };
        let in_flight_actions = if stopped {
            0
        } else {
            state.actions.iter().filter(|action| action.status == ActionStatus::InFlight).count()
        };
        let rounds = state
            .rounds
            .iter()
            .map(|round| {
                let mut projected = round.clone();
                projected.status = compute_round_status(state, round);
                if stopped
                    && !matches!(
                        projected.status,
                        just_flow_core::RoundStatus::Completed | just_flow_core::RoundStatus::Failed
                    )
                {
                    projected.status = just_flow_core::RoundStatus::Interrupted;
                }
                projected
            })
            .collect();
        RunProjection {
            run: state.run.clone(),
            nodes,
            rounds,
            attempts: state.attempts.clone(),
            logs: state.logs.clone(),
            waiting_interactions,
            final_answer: state.final_answer.as_ref().map(|answer| answer.value.clone()),
            queued_actions,
            in_flight_actions,
        }
    }
}

fn compute_round_status(state: &RunState, round: &Round) -> just_flow_core::RoundStatus {
    let round_key = crate::model::RoundKey::of(Some(&round.id));
    let mut all_finished = true;
    for target in &round.targets {
        let Some(node) = state.effective.nodes.iter().find(|node| {
            node.name == *target && matches!(&node.kind, just_flow_core::NodeKind::Agent { .. })
        }) else {
            continue;
        };
        let Some(instance) = state.nodes.get(&node.id).and_then(|runtime| runtime.instances.get(&round_key))
        else {
            all_finished = false;
            continue;
        };
        match instance.status {
            NodeRunStatus::Failed => return just_flow_core::RoundStatus::Failed,
            NodeRunStatus::Interrupted => return just_flow_core::RoundStatus::Interrupted,
            NodeRunStatus::Completed | NodeRunStatus::Skipped => {}
            _ => all_finished = false,
        }
    }
    if all_finished { just_flow_core::RoundStatus::Completed } else { just_flow_core::RoundStatus::Running }
}

fn not_found_run(run_id: &RunId) -> ServiceError {
    ServiceError::not_found(format!("找不到 Run `{run_id}`"))
}

/// 当暂停请求的最后一个在途调用已经交付并检查点后，切换为 Paused。
pub(crate) fn settle_pause_if_ready(state: &mut RunState, now: i64) {
    if !state.pause_pending {
        return;
    }
    let has_in_flight = state.actions.iter().any(|action| action.status == ActionStatus::InFlight);
    if has_in_flight {
        return;
    }
    state.pause_pending = false;
    if state.run.status == RunStatus::Running {
        state.run.status = RunStatus::Paused;
        state.run.reason = Some("用户暂停".to_string());
        state.run.finished_at = None;
        state.log(now, None, None, None, "已到达安全点：已发起的调用均已结束并检查点，Run 暂停");
    }
}

pub(crate) fn touch(state: &mut RunState, now: i64) -> i64 {
    let timestamp = now.max(state.run.updated_at.saturating_add(1));
    state.run.updated_at = timestamp;
    timestamp
}

fn claim_checkpoint_kind(action: &EngineAction) -> CheckpointKind {
    match action {
        EngineAction::Agent(_) => CheckpointKind::PromptDelivery,
        EngineAction::Judge(_) => CheckpointKind::Judge,
        EngineAction::Plugin(_) => CheckpointKind::PluginResult,
    }
}

fn action_round_id(action: &EngineAction) -> Option<RoundId> {
    match action {
        EngineAction::Agent(request) => request.round_id.clone(),
        EngineAction::Judge(request) => request.round_id.clone(),
        EngineAction::Plugin(request) => request.round_id.clone(),
    }
}

fn latest_instance<'a>(state: &RunState, runtime: &'a NodeRuntime) -> Option<&'a NodeInstance> {
    let mut best: Option<(u32, &'a NodeInstance)> = None;
    for instance in runtime.instances.values() {
        let rank = match &instance.round {
            None => 0,
            Some(round_id) => state
                .rounds
                .iter()
                .find(|round| &round.id == round_id)
                .map(|round| round.ordinal.saturating_add(1))
                .unwrap_or(u32::MAX),
        };
        if best.is_none_or(|(best_rank, _)| rank >= best_rank) {
            best = Some((rank, instance));
        }
    }
    best.map(|(_, instance)| instance)
}

fn waiting_input_detail(
    state: &RunState,
    node: &just_flow_core::FlowNode,
    runtime: &NodeRuntime,
) -> Option<(Option<RoundId>, String)> {
    let node_id = &node.id;
    for (round_key, arrived) in &runtime.arrivals {
        let expected: Vec<&EdgeId> = state
            .effective
            .edges
            .iter()
            .filter(|edge| edge.to.node_id == *node_id && edge_is_data(state, edge))
            .map(|edge| &edge.id)
            .collect();
        if expected.is_empty() || arrived.is_empty() {
            continue;
        }
        if expected.iter().any(|edge_id| !arrived.contains_key(*edge_id)) {
            let missing = expected.iter().filter(|edge_id| !arrived.contains_key(**edge_id)).count();
            return Some((
                round_key.round_id(),
                format!("已收到 {}/{} 条入边，等待其余 {missing} 条到齐", arrived.len(), expected.len()),
            ));
        }
    }
    None
}

/// 判断一条有效边是否属于数据流（Context 边与来自 Dispatch 的控制输出不参与等待）。
pub(crate) fn edge_is_data(state: &RunState, edge: &just_flow_core::EffectiveEdge) -> bool {
    if edge.to.port == just_flow_core::PORT_CONTEXT || edge.from.port == just_flow_core::PORT_CONTEXT {
        return false;
    }
    !state
        .effective
        .nodes
        .iter()
        .find(|node| node.id == edge.from.node_id)
        .is_some_and(|source| matches!(source.kind, just_flow_core::NodeKind::Dispatch { .. }))
}
