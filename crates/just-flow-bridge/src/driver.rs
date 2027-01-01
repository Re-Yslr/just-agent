//! 引擎与真实会话桥的同步驱动器（不要求 Engine: Send/Sync）。
//!
//! FlowSessionDriver 在调用线程上按 claim_next_action → 执行 → deliver_* 循环，
//! 并把分发工具调用闭包直接绑定到同一个 Engine 的 submit_dispatch_call。
//!
//! JA-23 硬化：
//! - 回答等待交互前校验 Run/等待点/桥接活动回合，桥接错误用 ? 原样返回，消费前失败不改 Run；
//! - 桥接成功消费但交回引擎失败时保留待交付结果，返回显式错误并可用
//!   retry_interaction_delivery 重试；
//! - 重启后桥接等待表为空的陈旧 WaitingForUser 会被标记为 Interrupted（走合法
//!   engine.deliver_user_interaction 中断路径），drive 返回可继续的中断投影，
//!   continue_and_drive / recover_and_drive 随后自动发送“继续”恢复；
//! - 驱动安静后对终态/中断/暂停 Run 清理运行时选项，避免普通聊天继续带 --no-skills/flow 扩展。

use just_contracts::{ServiceError, ServiceResult};
use just_flow_core::{AgentTurnOutcome, JudgeRuntime, PluginRuntime, RunId, RunStatus};
use just_flow_engine::{DispatchCall, DispatchCallAck, Engine, EngineAction, RunProjection, StartRequest};
use just_session::InteractionResponse;
use just_settings::ApprovalAnswer;

use crate::bridge::{FlowSessionBridge, PendingInteractionDelivery};

/// 重启/过期等待点被转换为中断时写入引擎的标准原因。
pub const STALE_WAITING_REASON: &str = "宿主重启或会话等待交互已失效；已将原等待点标记为中断，请继续以恢复";

/// 同步工作流驱动器：持有 Engine 与真实会话桥，适合测试、后台任务或宿主嵌入。
pub struct FlowSessionDriver {
    engine: Engine,
    bridge: FlowSessionBridge,
}

impl FlowSessionDriver {
    /// 组合一个 Engine 与一个 FlowSessionBridge。
    pub fn new(engine: Engine, bridge: FlowSessionBridge) -> Self {
        Self { engine, bridge }
    }

    /// 只读引擎（查询投影、暂停、停止等）。
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// 可变引擎（暂停/停止/Continue 等不经过驱动器的操作）。
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// 只读桥接。
    pub fn bridge(&self) -> &FlowSessionBridge {
        &self.bridge
    }

    /// 可变桥接（取消活动回合、检查等待交互等）。
    pub fn bridge_mut(&mut self) -> &mut FlowSessionBridge {
        &mut self.bridge
    }

    /// 拆回引擎与桥接。
    pub fn into_parts(self) -> (Engine, FlowSessionBridge) {
        (self.engine, self.bridge)
    }

    /// 启动一个 Run 并立即驱动到安静（无动作可认领）。
    pub fn start_and_drive(&mut self, request: StartRequest) -> ServiceResult<RunProjection> {
        let run_id = request.run_id.clone();
        self.engine.start(request)?;
        self.drive(&run_id)
    }

    /// 驱动当前 Run 直到没有可认领动作；遇到 WaitingForUser 只是停止该节点并返回投影，
    /// 其他独立分支仍会继续执行。
    ///
    /// 若 Run 中仍有引擎标记为等待、但当前桥接/会话已没有对应活动等待点的陈旧交互
    /// （典型：等待审批后宿主关闭重开），这里会先把它标记为 `Interrupted`，返回
    /// `RunStatus::Interrupted` 且 `waiting_interactions` 为空；随后调用
    /// `continue_and_drive` 即可按“继续”恢复。同一进程内仍存活的等待点不会被清理。
    pub fn drive(&mut self, run_id: &RunId) -> ServiceResult<RunProjection> {
        self.drive_with_plugin(run_id, None)
    }

    /// 与 drive 相同，但可注入第三方插件运行时；未提供时插件动作以明确错误交付给引擎。
    pub fn drive_with_plugin(
        &mut self,
        run_id: &RunId,
        mut plugin: Option<&mut dyn PluginRuntime>,
    ) -> ServiceResult<RunProjection> {
        self.invalidate_stale_waiting(run_id)?;
        loop {
            let next = {
                let Self { engine, .. } = self;
                engine.claim_next_action(run_id)?
            };
            let Some(action) = next else {
                break;
            };
            match action {
                EngineAction::Agent(request) => {
                    let attempt_id = request.attempt_id.clone();
                    let outcome = {
                        let Self { engine, bridge } = self;
                        bridge.execute_turn_with_dispatch(&request, &mut |call| submit_dispatch(engine, call))
                    };
                    self.engine.deliver_agent_outcome(run_id, &attempt_id, outcome)?;
                }
                EngineAction::Judge(request) => {
                    let attempt_id = request.attempt_id.clone();
                    let outcome = self.bridge.judge(&request);
                    self.engine.deliver_judge_outcome(run_id, &attempt_id, outcome)?;
                }
                EngineAction::Plugin(request) => {
                    let attempt_id = request.attempt_id.clone();
                    let outcome = match plugin.as_deref_mut() {
                        Some(runtime) => runtime.invoke(&request),
                        None => Err(ServiceError::unavailable(
                            "FlowSessionDriver 未提供 PluginRuntime，不能执行插件节点",
                        )),
                    };
                    self.engine.deliver_plugin_outcome(run_id, &attempt_id, outcome)?;
                }
            }
        }
        let projection = self.engine.projection(run_id)?;
        self.cleanup_runtime_options_if_idle(run_id, &projection)?;
        Ok(projection)
    }

    /// 继续一个中断/暂停的 Run 并驱动到安静（已完成的会话不会重调）。
    ///
    /// 进入时先识别陈旧等待点（宿主重启后桥接/会话已无 pending）并标记为中断，再走
    /// `engine.continue_run`；被中断的 Agent 会收到同会话用户消息“继续”。
    pub fn continue_and_drive(&mut self, run_id: &RunId) -> ServiceResult<RunProjection> {
        self.invalidate_stale_waiting(run_id)?;
        self.engine.continue_run(run_id)?;
        self.drive(run_id)
    }

    /// 重启恢复（标记未完成尾部）并继续驱动到安静。已完成检查点与结果完整保留。
    ///
    /// 若重启前停在 WaitingForUser，旧 approval/追问的 in-memory 等待表已丢失：
    /// 这里会把该陈旧等待点经引擎公开交付路径标记为中断，再由 Continue 发送“继续”
    /// 恢复同一会话；不会自动授权旧审批，也不会谎报 Completed 或永远停在旧 interaction_id。
    pub fn recover_and_drive(&mut self, run_id: &RunId) -> ServiceResult<RunProjection> {
        self.engine.recover_after_restart(run_id)?;
        self.continue_and_drive(run_id)
    }

    /// 通过真实会话桥回答等待中的权限审批，把同一对话继续得到的回合结果交回引擎，
    /// 然后继续驱动其他动作。分发调用仍绑定到同一个 Engine。
    ///
    /// 消费前先校验：Run 当前为 Running/WaitingForUser、引擎等待点与桥接活动回合匹配、
    /// 会话 pending 仍存活；任一不满足直接返回 `NotFound`/`Conflict`，不改变 Run/事件/消息。
    /// 桥接回答失败用 `?` 原样传播。消费后若交付引擎失败，结果保留为待交付并返回
    /// 可重试的显式错误（见 `retry_interaction_delivery`）。
    pub fn deliver_approval_answer(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
        answer: ApprovalAnswer,
    ) -> ServiceResult<RunProjection> {
        self.validate_waiting_delivery(run_id, interaction_id)?;
        let outcome = {
            let Self { engine, bridge } = self;
            bridge.respond_approval_with_dispatch(interaction_id, answer, &mut |call| {
                submit_dispatch(engine, call)
            })?
        };
        self.deliver_bridge_outcome(run_id, interaction_id, outcome)
    }

    /// 通过真实会话桥回答等待中的普通追问（select/confirm/input/editor），再继续驱动。
    ///
    /// 校验、错误传播与消费后待交付恢复策略同 `deliver_approval_answer`。
    pub fn deliver_interaction_answer(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
        response: InteractionResponse,
    ) -> ServiceResult<RunProjection> {
        self.validate_waiting_delivery(run_id, interaction_id)?;
        let outcome = {
            let Self { engine, bridge } = self;
            bridge.respond_interaction_with_dispatch(interaction_id, response, &mut |call| {
                submit_dispatch(engine, call)
            })?
        };
        self.deliver_bridge_outcome(run_id, interaction_id, outcome)
    }

    /// `deliver_interaction_answer` 的别名（等待中的普通追问/通用交互回答）。
    pub fn deliver_waiting_answer(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
        response: InteractionResponse,
    ) -> ServiceResult<RunProjection> {
        self.deliver_interaction_answer(run_id, interaction_id, response)
    }

    /// 重试把已由桥接消费、但因存储/引擎失败尚未交付的等待交互结果交回引擎。
    ///
    /// `deliver_approval_answer` / `deliver_interaction_answer` 返回显式“可重试错误”后，
    /// 待交付结果保存在 `FlowSessionBridge::pending_interaction_deliveries()`；修复存储等
    /// 外部原因后调用本方法即可继续，不需要再次向 pi 发送任何用户消息。成功后随后驱动 Run。
    pub fn retry_interaction_delivery(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
    ) -> ServiceResult<RunProjection> {
        let Some(record) = self.bridge.pending_interaction_delivery(interaction_id) else {
            return Err(ServiceError::not_found(format!("没有待交付的等待交互结果「{interaction_id}」")));
        };
        if record.run_id != *run_id {
            return Err(ServiceError::conflict(format!(
                "待交付结果「{interaction_id}」属于另一个 Run，不能交付给「{run_id}」"
            )));
        }
        match self.deliver_committed_outcome(run_id, interaction_id) {
            Err(error) => Err(ServiceError::unavailable(format!(
                "重试交付等待交互「{interaction_id}」仍失败；结果继续保留为待交付，修复后可再次调用 retry_interaction_delivery：{error}"
            ))),
            Ok(_) => self.drive(run_id),
        }
    }

    /// 便捷：回答审批后直接得到桥接结果（不交回引擎；供诊断/测试使用）。
    pub fn answer_approval(
        &mut self,
        interaction_id: &str,
        answer: ApprovalAnswer,
    ) -> ServiceResult<AgentTurnOutcome> {
        let Self { engine, bridge } = self;
        bridge
            .respond_approval_with_dispatch(interaction_id, answer, &mut |call| submit_dispatch(engine, call))
    }

    fn validate_waiting_delivery(&self, run_id: &RunId, interaction_id: &str) -> ServiceResult<()> {
        if interaction_id.trim().is_empty() {
            return Err(ServiceError::invalid_input("interaction_id 不能为空"));
        }
        let projection = self.engine.projection(run_id)?;
        match projection.run.status {
            RunStatus::Running | RunStatus::WaitingForUser => {}
            RunStatus::Interrupted => {
                return Err(ServiceError::conflict(format!(
                    "Run「{run_id}」当前为中断态，不能直接交付回答；请先调用 recover_and_drive 或 continue_and_drive 恢复"
                )));
            }
            other => {
                return Err(ServiceError::conflict(format!(
                    "Run「{run_id}」当前为「{}」，不能交付等待交互回答",
                    other.label_zh()
                )));
            }
        }
        let waiting = projection
            .waiting_interactions
            .iter()
            .find(|item| item.interaction_id == interaction_id)
            .ok_or_else(|| {
                ServiceError::not_found(format!(
                    "Run「{run_id}」没有等待交互「{interaction_id}」（可能已回答、过期或已取消）"
                ))
            })?;
        let Some((key, _conversation_id)) = self.bridge.waiting_turn(interaction_id) else {
            return Err(ServiceError::not_found(format!(
                "等待交互「{interaction_id}」不在当前桥接实例中（可能已过期或宿主已重启）；请调用 recover_and_drive/continue_and_drive 恢复"
            )));
        };
        if key.run_id != *run_id {
            return Err(ServiceError::conflict(format!(
                "等待交互「{interaction_id}」属于另一个 Run，不能交付给「{run_id}」"
            )));
        }
        if key.node_id != waiting.node_id || key.attempt_id != waiting.attempt_id {
            return Err(ServiceError::conflict(format!(
                "等待交互「{interaction_id}」与桥接记录的节点/尝试不匹配；拒绝消费回答"
            )));
        }
        if !self.bridge.is_waiting_interaction_live(interaction_id) {
            return Err(ServiceError::conflict(format!(
                "等待交互「{interaction_id}」的会话等待点已失效（可能过期或进程已退出）；请恢复/继续 Run 后再处理"
            )));
        }
        Ok(())
    }

    fn deliver_bridge_outcome(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
        outcome: AgentTurnOutcome,
    ) -> ServiceResult<RunProjection> {
        self.bridge.stash_pending_interaction_delivery(PendingInteractionDelivery {
            run_id: run_id.clone(),
            interaction_id: interaction_id.to_owned(),
            outcome,
        });
        match self.deliver_committed_outcome(run_id, interaction_id) {
            Err(error) => Err(ServiceError::unavailable(format!(
                "工作流回答已由桥接消费，但交回引擎失败；结果已保留为待交付（interaction_id={interaction_id}），修复后请调用 retry_interaction_delivery(run_id, interaction_id) 重试：{error}"
            ))),
            Ok(_) => self.drive(run_id),
        }
    }

    fn deliver_committed_outcome(
        &mut self,
        run_id: &RunId,
        interaction_id: &str,
    ) -> ServiceResult<RunProjection> {
        let record = self.bridge.take_pending_interaction_delivery(interaction_id).ok_or_else(|| {
            ServiceError::not_found(format!("没有待交付的等待交互结果「{interaction_id}」"))
        })?;
        if record.run_id != *run_id {
            self.bridge.stash_pending_interaction_delivery(record);
            return Err(ServiceError::conflict(format!(
                "待交付结果「{interaction_id}」属于另一个 Run，不能交付给「{run_id}」"
            )));
        }
        let attempt = (|| -> ServiceResult<RunProjection> {
            resume_run_from_waiting(&self.bridge, run_id)?;
            let projection =
                self.engine.deliver_user_interaction(run_id, interaction_id, Ok(record.outcome.clone()))?;
            reconcile_run_projection(&self.bridge, run_id, &projection)?;
            Ok(projection)
        })();
        if attempt.is_err() {
            self.bridge.stash_pending_interaction_delivery(record);
        }
        attempt
    }

    fn invalidate_stale_waiting(&mut self, run_id: &RunId) -> ServiceResult<usize> {
        let mut invalidated = 0usize;
        loop {
            let projection = self.engine.projection(run_id)?;
            let stale = projection
                .waiting_interactions
                .iter()
                .find(|waiting| !self.bridge.is_waiting_interaction_live(&waiting.interaction_id))
                .cloned();
            let Some(stale) = stale else {
                return Ok(invalidated);
            };
            if invalidated >= 64 {
                return Err(ServiceError::internal("清理陈旧等待交互超过上限（64），请检查 Run 状态"));
            }
            match projection.run.status {
                RunStatus::Interrupted | RunStatus::Paused => {
                    let before_waiting = projection.waiting_interactions.len();
                    let after = self.engine.continue_run(run_id)?;
                    let stuck = after.run.status == RunStatus::Interrupted
                        && after.waiting_interactions.len() >= before_waiting;
                    if stuck {
                        return Err(ServiceError::conflict(format!(
                            "Run「{run_id}」中断恢复未能处理陈旧等待交互「{}」；请检查 Run 状态后重试",
                            stale.interaction_id
                        )));
                    }
                    continue;
                }
                RunStatus::Running | RunStatus::WaitingForUser => {}
                other => {
                    return Err(ServiceError::conflict(format!(
                        "Run「{run_id}」当前为「{}」，不能自动清理陈旧等待交互「{}」",
                        other.label_zh(),
                        stale.interaction_id
                    )));
                }
            }
            self.engine.deliver_user_interaction(
                run_id,
                &stale.interaction_id,
                Ok(AgentTurnOutcome::Interrupted { reason: STALE_WAITING_REASON.to_owned() }),
            )?;
            self.bridge.discard_waiting_interaction(&stale.interaction_id);
            invalidated += 1;
            let after = self.engine.projection(run_id)?;
            if after.waiting_interactions.iter().any(|waiting| waiting.interaction_id == stale.interaction_id)
            {
                return Err(ServiceError::conflict(format!(
                    "引擎未能清除陈旧等待交互「{}」；请检查 Run 状态后重试",
                    stale.interaction_id
                )));
            }
        }
    }

    fn cleanup_runtime_options_if_idle(
        &self,
        run_id: &RunId,
        projection: &RunProjection,
    ) -> ServiceResult<()> {
        if !matches!(
            projection.run.status,
            RunStatus::Completed | RunStatus::Stopped | RunStatus::Interrupted | RunStatus::Paused
        ) {
            return Ok(());
        }
        let strict = matches!(projection.run.status, RunStatus::Completed | RunStatus::Stopped);
        match self.bridge.clear_run_runtime_options(run_id) {
            Ok(_) => Ok(()),
            // 中断/暂停态可能仍有其它分支等待交互；保留这些活动对话的选项，不让清理掩盖投影。
            Err(error) if !strict && error.code() == "conflict" => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn submit_dispatch(engine: &mut Engine, call: DispatchCall) -> Result<DispatchCallAck, Vec<ServiceError>> {
    engine.submit_dispatch_call(call)
}

/// just-store 的 Run 状态机不允许 WaitingForUser 直接转 Completed（只允许回答后先回 Running）；
/// 引擎 deliver_user_interaction 会在一次提交里完成该转换。这里把 Run 行的状态先改为 Running
/// （保持 updated_at 不变，让引擎 load_state 仍从检查点读取 WaitingForUser 并在内部按等待态推进），
/// 存储随后允许 Running→Completed/WaitingForUser/Interrupted。不改引擎或存储的状态机规则。
/// 保持时间戳不变也让“检查点已写入但 save_run 失败”的重试可被引擎一致恢复。
fn resume_run_from_waiting(bridge: &FlowSessionBridge, run_id: &RunId) -> ServiceResult<()> {
    let mut store = bridge.orchestrator().store().clone();
    let Some(mut run) = store.load_run(run_id)? else {
        return Err(ServiceError::not_found(format!("找不到工作流 Run「{run_id}」")));
    };
    if run.status == RunStatus::WaitingForUser {
        run.status = RunStatus::Running;
        run.reason = None;
        run.finished_at = None;
        store.save_run(&run)?;
    }
    Ok(())
}

/// 引擎提交若在写检查点后 save_run 失败，重试时以引擎投影为准把 Run 行补齐；
/// 正常成功路径下状态已一致，这里是无副作用校验。
fn reconcile_run_projection(
    bridge: &FlowSessionBridge,
    run_id: &RunId,
    projection: &RunProjection,
) -> ServiceResult<()> {
    let mut store = bridge.orchestrator().store().clone();
    let Some(stored) = store.load_run(run_id)? else {
        return Err(ServiceError::not_found(format!("找不到工作流 Run「{run_id}」")));
    };
    let projected = &projection.run;
    let differs = stored.status != projected.status
        || stored.reason != projected.reason
        || stored.round != projected.round
        || stored.finished_at != projected.finished_at;
    if differs {
        let mut merged = projected.clone();
        if merged.updated_at <= stored.updated_at {
            merged.updated_at = stored.updated_at.saturating_add(1);
        }
        store.save_run(&merged)?;
    }
    Ok(())
}
