//! 调度与节点执行：Loader、Agent、Relay、Merge、Judge、Plugin，以及恢复时的继续/重试。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use just_contracts::ServiceError;
use just_flow_core::{
    AgentInput, AgentTurnOutcome, AgentTurnRequest, AttemptId, CheckpointKind, ContextContribution,
    DispatchDraft, DispatchToolBinding, EffectiveEdge, FlowNode, FlowSignal, JudgeRequest, JudgeVerdict,
    JudgeVerdictValue, LoaderConfig, MergeInput, MergeOutcome, NodeAttempt, NodeId, NodeKind, NodeRunStatus,
    PluginNodeRequest, PluginNodeResult, PluginPortInput, Round, RoundId, RoundStatus, RunStatus,
    aggregate_merge_inputs,
};
use serde_json::{Value, json};

use crate::engine::{Engine, edge_is_data};
use crate::model::{
    ActionSlot, ActionStatus, EngineAction, FinalAnswer, NodeInstance, PendingCheckpoint, ReadyInput,
    RoundKey, RunState, WaitingForUserState,
};

// ---------------------------------------------------------------------------
// 基础小工具
// ---------------------------------------------------------------------------

fn next_attempt(state: &mut RunState) -> AttemptId {
    state.next_attempt_seq = state.next_attempt_seq.saturating_add(1);
    AttemptId::new(format!("{}:a{}", state.run.id, state.next_attempt_seq))
}

fn next_action_id(state: &mut RunState) -> u64 {
    state.next_action_seq = state.next_action_seq.saturating_add(1);
    state.next_action_seq
}

fn next_wait_seq(state: &mut RunState) -> u64 {
    state.next_wait_seq = state.next_wait_seq.saturating_add(1);
    state.next_wait_seq
}

fn upsert_attempt(
    state: &mut RunState,
    attempt_id: &AttemptId,
    node_id: &NodeId,
    round_id: Option<RoundId>,
    now: i64,
) {
    if let Some(attempt) = state.attempts.iter_mut().find(|attempt| &attempt.attempt_id == attempt_id) {
        attempt.node_id = node_id.clone();
        attempt.round_id = round_id;
        attempt.status = NodeRunStatus::Running;
        attempt.finished_at = None;
        attempt.error = None;
        return;
    }
    let mut attempt = NodeAttempt::new(attempt_id.clone(), state.run.id.clone(), node_id.clone(), now);
    attempt.round_id = round_id;
    state.attempts.push(attempt);
}

fn finish_attempt(
    state: &mut RunState,
    attempt_id: &AttemptId,
    status: NodeRunStatus,
    now: i64,
    error: Option<String>,
) {
    if let Some(attempt) = state.attempts.iter_mut().find(|attempt| &attempt.attempt_id == attempt_id) {
        attempt.status = status;
        attempt.finished_at = Some(now);
        attempt.error = error;
    }
}

fn set_attempt_status(state: &mut RunState, attempt_id: &AttemptId, status: NodeRunStatus, now: i64) {
    if let Some(attempt) = state.attempts.iter_mut().find(|attempt| &attempt.attempt_id == attempt_id) {
        attempt.status = status;
        if matches!(status, NodeRunStatus::Completed | NodeRunStatus::Failed | NodeRunStatus::Interrupted) {
            attempt.finished_at = Some(now);
        }
    }
}

fn get_instance<'a>(state: &'a RunState, node_id: &NodeId, round_key: &RoundKey) -> Option<&'a NodeInstance> {
    state.nodes.get(node_id).and_then(|runtime| runtime.instances.get(round_key))
}

fn get_instance_mut<'a>(
    state: &'a mut RunState,
    node_id: &NodeId,
    round_key: &RoundKey,
) -> Option<&'a mut NodeInstance> {
    state.nodes.get_mut(node_id).and_then(|runtime| runtime.instances.get_mut(round_key))
}

fn insert_instance(state: &mut RunState, round_key: &RoundKey, instance: NodeInstance) {
    let node_id = instance.node_id.clone();
    state.nodes.entry(node_id).or_default().instances.insert(round_key.clone(), instance);
}

fn target_is_dispatch(state: &RunState, node_id: &NodeId) -> bool {
    state
        .effective
        .nodes
        .iter()
        .find(|node| &node.id == node_id)
        .is_some_and(|node| matches!(&node.kind, NodeKind::Dispatch { .. }))
}

/// 把一个已完成节点的端口信号广播到有效图上的出边（写入目标节点该轮次的 arrivals）。
fn broadcast_from_node(
    state: &mut RunState,
    source_node_id: &NodeId,
    source_port: &str,
    round_key: &RoundKey,
    signal: &FlowSignal,
) {
    let targets: Vec<(NodeId, just_flow_core::EdgeId)> = state
        .effective
        .edges
        .iter()
        .filter(|edge| {
            edge.from.node_id == *source_node_id
                && edge.from.port == source_port
                && edge_is_data(state, edge)
                && !target_is_dispatch(state, &edge.to.node_id)
        })
        .map(|edge| (edge.to.node_id.clone(), edge.id.clone()))
        .collect();
    for (target_node, edge_id) in targets {
        state
            .nodes
            .entry(target_node)
            .or_default()
            .arrivals
            .entry(round_key.clone())
            .or_default()
            .insert(edge_id, signal.clone());
    }
}

fn derive_dispatch_tools(state: &RunState, agent_node_id: &NodeId) -> Vec<DispatchToolBinding> {
    let mut bindings = Vec::new();
    for node in &state.effective.nodes {
        let NodeKind::Dispatch { targets } = &node.kind else {
            continue;
        };
        let connected = state.effective.edges.iter().any(|edge| {
            edge.from.node_id == *agent_node_id
                && edge.from.port == just_flow_core::PORT_OUTPUT
                && edge.to.node_id == node.id
                && edge.to.port == just_flow_core::PORT_INPUT
        });
        if !connected {
            continue;
        }
        let tool_name = format!("flow_dispatch_{}", node.id);
        bindings.push(DispatchToolBinding {
            dispatch_node_id: node.id.clone(),
            description: format!(
                "向分发节点「{}」提交目标提示词。目标：{}；每个目标恰好一条非空提示词，未知或重复目标会即时报错，全部填齐后才交付。",
                node.name,
                targets.join("、")
            ),
            tool_name,
            targets: targets.clone(),
        });
    }
    bindings
}

fn resolve_dispatch_node<'a>(state: &'a RunState, dispatch_node_id: &NodeId) -> Option<&'a FlowNode> {
    state.effective.nodes.iter().find(|node| node.id == *dispatch_node_id)
}

fn dispatch_targets(state: &RunState, dispatch_node_id: &NodeId) -> Vec<String> {
    resolve_dispatch_node(state, dispatch_node_id)
        .and_then(|node| match &node.kind {
            NodeKind::Dispatch { targets } => Some(targets.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn node_display_name(state: &RunState, node_id: &NodeId) -> String {
    state.node_name(node_id)
}

fn effective_incoming_data_edges(state: &RunState, node_id: &NodeId) -> Vec<EffectiveEdge> {
    state
        .effective
        .edges
        .iter()
        .filter(|edge| edge.to.node_id == *node_id && edge_is_data(state, edge))
        .cloned()
        .collect()
}

fn merge_inputs_from_ready(state: &RunState, inputs: &[ReadyInput], round_key: &RoundKey) -> Vec<MergeInput> {
    let round_id = round_key.round_id();
    inputs
        .iter()
        .enumerate()
        .map(|(index, ready)| {
            let source_name = node_display_name(state, &ready.edge.from.node_id);
            MergeInput::new(
                ready.edge.id.clone(),
                u32::try_from(index).unwrap_or(u32::MAX),
                ready.edge.from.node_id.clone(),
                source_name,
                ready.edge.from.port.clone(),
                ready.signal.clone(),
            )
            .with_round_id(round_id.clone())
        })
        .collect()
}

fn combined_signal(state: &RunState, inputs: &[ReadyInput], round_key: &RoundKey) -> FlowSignal {
    if inputs.len() == 1 {
        return inputs[0].signal.clone();
    }
    let merge_inputs = merge_inputs_from_ready(state, inputs, round_key);
    match aggregate_merge_inputs(round_key.round_id().as_ref(), &merge_inputs) {
        MergeOutcome::Batch { batch } => FlowSignal::Batch(batch),
        MergeOutcome::Skipped => FlowSignal::Skipped,
        MergeOutcome::Blocked { failures } => FlowSignal::Failure(
            failures
                .into_iter()
                .next()
                .unwrap_or_else(|| just_flow_core::FlowFailure::new("merge_blocked", "必需入边失败")),
        ),
    }
}

fn agent_input_from_signal(signal: FlowSignal) -> Option<AgentInput> {
    match signal {
        FlowSignal::Value(value) => Some(AgentInput::Value { value }),
        FlowSignal::Batch(batch) => Some(AgentInput::Batch { batch }),
        FlowSignal::Skipped | FlowSignal::Failure(_) => None,
    }
}

fn plugin_inputs_from_ready(inputs: &[ReadyInput]) -> Vec<PluginPortInput> {
    let mut grouped: Vec<(String, Vec<FlowSignal>)> = Vec::new();
    for ready in inputs {
        let port = ready.edge.to.port.clone();
        if let Some((_, values)) = grouped.iter_mut().find(|(candidate, _)| *candidate == port) {
            values.push(ready.signal.clone());
        } else {
            grouped.push((port, vec![ready.signal.clone()]));
        }
    }
    grouped.into_iter().map(|(port, values)| PluginPortInput { port, values }).collect()
}

fn broadcast_all_outputs(state: &mut RunState, node_id: &NodeId, round_key: &RoundKey, signal: &FlowSignal) {
    let ports: Vec<String> = state
        .node_ports
        .get(node_id)
        .map(|ports| ports.outputs.iter().map(|port| port.name.clone()).collect())
        .unwrap_or_default();
    let ports = if ports.is_empty() { vec![just_flow_core::PORT_OUTPUT.to_string()] } else { ports };
    for port in ports {
        broadcast_from_node(state, node_id, &port, round_key, signal);
    }
}

// ---------------------------------------------------------------------------
// Loader 物化
// ---------------------------------------------------------------------------

struct LoaderMaterialize<'a> {
    loader_node: &'a FlowNode,
    config: &'a LoaderConfig,
    round_key: &'a RoundKey,
    agent_attempt: &'a AttemptId,
    index: usize,
}

fn materialize_loader(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    materialize: LoaderMaterialize<'_>,
    now: i64,
) -> Result<ContextContribution, String> {
    let LoaderMaterialize { loader_node, config, round_key, agent_attempt, index } = materialize;
    let round_id = round_key.round_id();
    let loader_id = loader_node.id.clone();
    let result: Result<ContextContribution, String> = match config {
        LoaderConfig::Prompt { text } => {
            Ok(ContextContribution::Prompt { loader_node_id: loader_id.clone(), text: text.clone() })
        }
        LoaderConfig::File { path } => {
            let configured = PathBuf::from(path);
            let resolved = if configured.is_absolute() {
                configured
            } else if let Some(root) = &state.workspace_root {
                root.join(configured)
            } else {
                return Err(format!(
                    "Loader「{}」的文件路径「{path}」是相对路径，但启动未提供工作区根目录",
                    loader_node.name
                ));
            };
            match engine.file_reader.read_utf8(&resolved) {
                Ok(text) => Ok(ContextContribution::File {
                    loader_node_id: loader_id.clone(),
                    path: resolved.to_string_lossy().to_string(),
                    text,
                }),
                Err(error) => Err(format!("Loader「{}」读取文件失败：{}", loader_node.name, error.message())),
            }
        }
        LoaderConfig::Skill { skill_id } => {
            Ok(ContextContribution::Skill { loader_node_id: loader_id.clone(), skill_id: skill_id.clone() })
        }
        LoaderConfig::Mcp { mcp_id } => {
            Ok(ContextContribution::Mcp { loader_node_id: loader_id.clone(), mcp_id: mcp_id.clone() })
        }
    };

    // 记录 Loader 节点投影（最近一次被使用）。
    {
        let runtime = state.nodes.entry(loader_id.clone()).or_default();
        let instance = runtime.instances.entry(round_key.clone()).or_insert_with(|| {
            NodeInstance::new(loader_id.clone(), round_id.clone(), NodeRunStatus::Completed)
        });
        instance.round = round_id.clone();
        instance.status = if result.is_ok() { NodeRunStatus::Completed } else { NodeRunStatus::Failed };
        instance.detail = Some(match &result {
            Ok(contribution) => format!("已注入 {} 上下文", contribution.loader_type().label_zh()),
            Err(message) => message.clone(),
        });
    }

    let key = AttemptId::new(format!("{agent_attempt}#loader:{loader_id}:{index}"));
    match &result {
        Ok(contribution) => {
            let detail = json!({
                "agent_attempt_id": agent_attempt,
                "loader_node_id": loader_id,
                "contribution": contribution,
                "snapshot_text": contribution_snapshot_text(contribution),
            });
            pending.push(
                PendingCheckpoint::new(CheckpointKind::LoaderContribution, Some(key), "loader_contribution")
                    .with_node(loader_id.clone())
                    .with_round(round_id.clone())
                    .with_detail(detail),
            );
            state.log(
                now,
                Some(loader_id),
                round_id,
                Some(agent_attempt.clone()),
                format!("Loader「{}」上下文贡献已快照（边序 {}）", loader_node.name, index + 1),
            );
        }
        Err(message) => {
            let detail = json!({
                "agent_attempt_id": agent_attempt,
                "loader_node_id": loader_id,
                "error": message,
                "config": config,
            });
            pending.push(
                PendingCheckpoint::new(CheckpointKind::LoaderContribution, Some(key), "loader_failed")
                    .with_node(loader_id.clone())
                    .with_round(round_id.clone())
                    .with_detail(detail),
            );
            state.log(
                now,
                Some(loader_id),
                round_id,
                Some(agent_attempt.clone()),
                format!("Loader「{}」注入失败：{message}", loader_node.name),
            );
        }
    }
    result
}

fn contribution_snapshot_text(contribution: &ContextContribution) -> Option<&str> {
    match contribution {
        ContextContribution::Prompt { text, .. } => Some(text.as_str()),
        ContextContribution::File { text, .. } => Some(text.as_str()),
        ContextContribution::Skill { .. } | ContextContribution::Mcp { .. } => None,
    }
}

// ---------------------------------------------------------------------------
// Agent 激活准备
// ---------------------------------------------------------------------------

/// 为 (agent 节点, 轮次) 准备一次全新激活：按边序物化 Loader、构建分发工具/草稿、
/// 新建 attempt 并入队 Agent 动作。成功返回 true；Loader 失败时记录失败实例并把 Run
/// 置为 Interrupted，返回 false（调用方继续结算）。
pub(crate) fn prepare_agent_activation(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    node: &FlowNode,
    round_key: RoundKey,
    input: AgentInput,
    now: i64,
) -> Result<bool, ServiceError> {
    let NodeKind::Agent { conversation_id } = &node.kind else {
        return Err(ServiceError::internal(format!("节点 `{}` 不是 Agent", node.id)));
    };
    let conversation_id = conversation_id.clone();
    let node_id = node.id.clone();
    let round_id = round_key.round_id();
    if get_instance(state, &node_id, &round_key).is_some() {
        return Ok(false);
    }
    let attempt_id = next_attempt(state);
    let dispatch_tools = derive_dispatch_tools(state, &node_id);
    let mut drafts = BTreeMap::new();
    for binding in &dispatch_tools {
        let targets = dispatch_targets(state, &binding.dispatch_node_id);
        drafts.insert(binding.dispatch_node_id.clone(), DispatchDraft::new(targets));
    }

    let context_edges: Vec<EffectiveEdge> = state
        .effective
        .edges
        .iter()
        .filter(|edge| edge.to.node_id == node_id && edge.to.port == just_flow_core::PORT_CONTEXT)
        .cloned()
        .collect();
    let mut contributions: Vec<ContextContribution> = Vec::new();
    let mut failure: Option<String> = None;
    for (index, edge) in context_edges.iter().enumerate() {
        let Some(loader_node) = state
            .effective
            .nodes
            .iter()
            .find(|candidate| candidate.id == edge.from.node_id)
            .filter(|candidate| matches!(&candidate.kind, NodeKind::Loader { .. }))
            .cloned()
        else {
            continue;
        };
        let NodeKind::Loader { config } = &loader_node.kind else {
            continue;
        };
        match materialize_loader(
            engine,
            state,
            pending,
            LoaderMaterialize {
                loader_node: &loader_node,
                config,
                round_key: &round_key,
                agent_attempt: &attempt_id,
                index,
            },
            now,
        ) {
            Ok(contribution) => contributions.push(contribution),
            Err(message) => {
                failure = Some(message);
                break;
            }
        }
    }

    if let Some(message) = failure {
        let mut instance = NodeInstance::new(node_id.clone(), round_id.clone(), NodeRunStatus::Failed);
        instance.attempt_id = Some(attempt_id.clone());
        instance.input = Some(input);
        instance.hidden_context = contributions;
        instance.dispatch_tools = dispatch_tools;
        instance.drafts = drafts;
        instance.agent_turn_started = false;
        instance.needs_full_restart = true;
        instance.detail = Some(format!("Loader 准备失败：{message}"));
        insert_instance(state, &round_key, instance);
        state.run.status = RunStatus::Interrupted;
        state.run.reason = Some(format!("节点「{}」加载上下文失败：{message}", node.name));
        state.run.finished_at = None;
        state.log(
            now,
            Some(node_id),
            round_id,
            Some(attempt_id),
            format!("代理激活准备失败，不调用模型：{message}"),
        );
        return Ok(false);
    }

    let mut request = AgentTurnRequest::new(
        state.run.id.clone(),
        node_id.clone(),
        conversation_id.clone(),
        attempt_id.clone(),
        input.clone(),
    );
    if let Some(round_id) = &round_id {
        request = request.with_round_id(round_id.clone());
    }
    request.hidden_context = contributions.clone();
    request.dispatch_tools = dispatch_tools.clone();

    let mut instance = NodeInstance::new(node_id.clone(), round_id.clone(), NodeRunStatus::Completed);
    instance.status = NodeRunStatus::Running;
    instance.attempt_id = Some(attempt_id.clone());
    instance.detail = Some("代理回合已入队".to_string());
    instance.input = Some(input.clone());
    instance.hidden_context = contributions.clone();
    instance.dispatch_tools = dispatch_tools.clone();
    instance.drafts = drafts;
    instance.agent_turn_started = true;
    instance.needs_full_restart = false;
    insert_instance(state, &round_key, instance);

    upsert_attempt(state, &attempt_id, &node_id, round_id.clone(), now);
    let action_id = next_action_id(state);
    state.actions.push(ActionSlot {
        id: action_id,
        node_id: node_id.clone(),
        round_key: round_key.clone(),
        attempt_id: attempt_id.clone(),
        request: EngineAction::Agent(request),
        status: ActionStatus::Queued,
    });
    state.log(
        now,
        Some(node_id.clone()),
        round_id.clone(),
        Some(attempt_id.clone()),
        format!(
            "代理回合已准备：{} 个 Loader 贡献，{} 个分发工具",
            contributions.len(),
            dispatch_tools.len()
        ),
    );
    pending.push(
        PendingCheckpoint::new(CheckpointKind::PromptDelivery, Some(attempt_id), "prompt_delivery")
            .with_node(node_id)
            .with_round(round_id)
            .with_detail(json!({
                "conversation_id": conversation_id,
                "input": input,
                "hidden_context": contributions,
                "dispatch_tools": dispatch_tools,
                "continue_interrupted": false,
            })),
    );
    Ok(true)
}

// ---------------------------------------------------------------------------
// 就绪扫描与确定性节点执行
// ---------------------------------------------------------------------------

struct Candidate {
    node: FlowNode,
    round_key: RoundKey,
    inputs: Vec<ReadyInput>,
}

fn find_ready_candidate(state: &RunState) -> Option<Candidate> {
    let round_keys = state.active_round_keys();
    for node in &state.effective.nodes {
        if !matches!(
            node.kind,
            NodeKind::Agent { .. }
                | NodeKind::Judge { .. }
                | NodeKind::Plugin { .. }
                | NodeKind::Relay
                | NodeKind::Merge
        ) {
            continue;
        }
        for round_key in &round_keys {
            if get_instance(state, &node.id, round_key).is_some() {
                continue;
            }
            if matches!(node.kind, NodeKind::Agent { .. }) && node.id == state.leader_id && state.leader_final
            {
                continue;
            }
            let incoming = effective_incoming_data_edges(state, &node.id);
            if incoming.is_empty() {
                continue;
            }
            let Some(arrived) = state.nodes.get(&node.id).and_then(|runtime| runtime.arrivals.get(round_key))
            else {
                continue;
            };
            if !incoming.iter().all(|edge| arrived.contains_key(&edge.id)) {
                continue;
            }
            let inputs = incoming
                .iter()
                .map(|edge| ReadyInput { edge: edge.clone(), signal: arrived[&edge.id].clone() })
                .collect();
            return Some(Candidate { node: node.clone(), round_key: round_key.clone(), inputs });
        }
    }
    None
}

/// 从已到达的入边中推进包含 Relay/Merge 在内的所有确定步骤，直到没有新的就绪节点。
/// 遇到 Agent/Judge/Plugin 时只把它们入队，不在这里执行 runtime。
pub(crate) fn advance(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    now: i64,
) -> Result<(), ServiceError> {
    if state.run.status != RunStatus::Running {
        return Ok(());
    }
    let mut iterations = 0usize;
    loop {
        if state.run.status != RunStatus::Running {
            break;
        }
        let Some(candidate) = find_ready_candidate(state) else {
            break;
        };
        iterations += 1;
        if iterations > 10_000 {
            return Err(ServiceError::internal("工作流调度未收敛（可能存在无法解析的环）"));
        }
        execute_candidate(engine, state, pending, candidate, now)?;
    }
    if state.run.status == RunStatus::Running {
        finalize_status(state, now);
    }
    Ok(())
}

fn mark_blocked_by_input(
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    candidate: &Candidate,
    failure_details: Vec<String>,
    now: i64,
) {
    let node = &candidate.node;
    let round_id = candidate.round_key.round_id();
    let detail = format!("必需入边失败，节点阻塞（新 attempt 仍无法执行）：{}", failure_details.join("；"));
    // 每次求值/Continue 重算都生成新的 attempt，并在 attempts 与检查点中留下记录；
    // 持久 Failure 未被修复时不会静默变成“无进展”，而是再次留下可解释的阻塞结果。
    let attempt_id = next_attempt(state);
    let mut instance = NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Failed);
    instance.attempt_id = Some(attempt_id.clone());
    instance.blocked_by_input = true;
    instance.detail = Some(detail.clone());
    insert_instance(state, &candidate.round_key, instance);
    upsert_attempt(state, &attempt_id, &node.id, round_id.clone(), now);
    finish_attempt(state, &attempt_id, NodeRunStatus::Failed, now, Some(detail.clone()));

    let kind_and_phase = match &node.kind {
        NodeKind::Merge => Some((CheckpointKind::Merge, "merge_blocked")),
        NodeKind::Agent { .. } => Some((CheckpointKind::AgentTurn, "blocked_by_input")),
        NodeKind::Judge { .. } => Some((CheckpointKind::Judge, "blocked_by_input")),
        NodeKind::Plugin { .. } => Some((CheckpointKind::PluginResult, "blocked_by_input")),
        _ => None,
    };
    if let Some((kind, phase)) = kind_and_phase {
        pending.push(
            PendingCheckpoint::new(kind, Some(attempt_id.clone()), phase)
                .with_node(node.id.clone())
                .with_round(round_id.clone())
                .with_detail(json!({
                    "blocked": true,
                    "attempt_id": attempt_id,
                    "failures": &failure_details,
                })),
        );
    }
    state.run.status = RunStatus::Interrupted;
    state.run.reason = Some(format!("节点「{}」{detail}", node.name));
    state.run.finished_at = None;
    state.log(now, Some(node.id.clone()), round_id, Some(attempt_id), detail);
}

fn execute_candidate(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    candidate: Candidate,
    now: i64,
) -> Result<(), ServiceError> {
    let Candidate { node, round_key, inputs } = candidate;
    let round_id = round_key.round_id();

    if let Some(failures) = inputs
        .iter()
        .filter_map(|input| match &input.signal {
            FlowSignal::Failure(failure) => Some(failure.message.clone()),
            _ => None,
        })
        .next()
    {
        let details = vec![failures];
        mark_blocked_by_input(state, pending, &Candidate { node, round_key, inputs }, details, now);
        return Ok(());
    }

    let all_skipped = inputs.iter().all(|input| input.signal.is_skipped());
    if all_skipped && !matches!(node.kind, NodeKind::Merge | NodeKind::Relay) {
        let mut instance = NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Skipped);
        instance.detail = Some("全部入边均为 Skipped，本节点不执行".to_string());
        if matches!(node.kind, NodeKind::Judge { .. }) {
            instance.outputs.insert(just_flow_core::PORT_YES.to_string(), FlowSignal::Skipped);
            instance.outputs.insert(just_flow_core::PORT_NO.to_string(), FlowSignal::Skipped);
        }
        if matches!(node.kind, NodeKind::Plugin { .. }) {
            let ports: Vec<String> = state
                .node_ports
                .get(&node.id)
                .map(|ports| ports.outputs.iter().map(|port| port.name.clone()).collect())
                .unwrap_or_default();
            for port in ports {
                instance.outputs.insert(port, FlowSignal::Skipped);
            }
        }
        insert_instance(state, &round_key, instance);
        match &node.kind {
            NodeKind::Agent { .. } => {
                broadcast_from_node(
                    state,
                    &node.id,
                    just_flow_core::PORT_OUTPUT,
                    &round_key,
                    &FlowSignal::Skipped,
                );
            }
            NodeKind::Judge { .. } => {
                broadcast_from_node(
                    state,
                    &node.id,
                    just_flow_core::PORT_YES,
                    &round_key,
                    &FlowSignal::Skipped,
                );
                broadcast_from_node(
                    state,
                    &node.id,
                    just_flow_core::PORT_NO,
                    &round_key,
                    &FlowSignal::Skipped,
                );
            }
            NodeKind::Plugin { .. } => {
                broadcast_all_outputs(state, &node.id, &round_key, &FlowSignal::Skipped);
            }
            _ => {}
        }
        state.log(now, Some(node.id), round_id, None, "全部入边跳过：节点输出 Skipped");
        return Ok(());
    }

    match &node.kind {
        NodeKind::Relay => {
            let output = if inputs.len() == 1 {
                inputs[0].signal.clone()
            } else {
                let merge_inputs = merge_inputs_from_ready(state, &inputs, &round_key);
                match aggregate_merge_inputs(round_key.round_id().as_ref(), &merge_inputs) {
                    MergeOutcome::Batch { batch } => FlowSignal::Batch(batch),
                    MergeOutcome::Skipped => FlowSignal::Skipped,
                    MergeOutcome::Blocked { failures } => {
                        FlowSignal::Failure(failures.into_iter().next().unwrap_or_else(|| {
                            just_flow_core::FlowFailure::new("relay_blocked", "Relay 入边失败")
                        }))
                    }
                }
            };
            let mut instance = if matches!(output, FlowSignal::Skipped) {
                NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Skipped)
            } else {
                NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Completed)
            };
            instance.detail = Some(if inputs.len() == 1 {
                "原样透传".to_string()
            } else {
                format!("{} 条入边按边序组成批值", inputs.len())
            });
            instance.signal = Some(output.clone());
            insert_instance(state, &round_key, instance);
            broadcast_from_node(state, &node.id, just_flow_core::PORT_OUTPUT, &round_key, &output);
            state.log(now, Some(node.id.clone()), round_id, None, "Relay 透传结果");
            Ok(())
        }
        NodeKind::Merge => {
            let attempt_id = next_attempt(state);
            let merge_inputs = merge_inputs_from_ready(state, &inputs, &round_key);
            let outcome = aggregate_merge_inputs(round_key.round_id().as_ref(), &merge_inputs);
            match outcome {
                MergeOutcome::Batch { batch } => {
                    let signal = FlowSignal::Batch(batch.clone());
                    let mut instance =
                        NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Completed);
                    instance.attempt_id = Some(attempt_id.clone());
                    instance.detail =
                        Some(format!("汇合 {} 条入边，得到 {} 项批值", inputs.len(), batch.len()));
                    instance.signal = Some(signal.clone());
                    insert_instance(state, &round_key, instance);
                    upsert_attempt(state, &attempt_id, &node.id, round_id.clone(), now);
                    finish_attempt(state, &attempt_id, NodeRunStatus::Completed, now, None);
                    pending.push(
                        PendingCheckpoint::new(CheckpointKind::Merge, Some(attempt_id), "merge_completed")
                            .with_node(node.id.clone())
                            .with_round(round_id.clone())
                            .with_detail(json!({
                                "round_id": round_id,
                                "entries": batch.len(),
                                "sources": batch.entries.iter().map(|entry| {
                                    json!({"node_id": entry.source_node_id, "name": entry.source_node_name, "port": entry.source_port})
                                }).collect::<Vec<_>>(),
                            })),
                    );
                    state.log(
                        now,
                        Some(node.id.clone()),
                        round_id,
                        None,
                        format!("Merge 汇合 {} 条入边，输出 {} 项批值", inputs.len(), batch.len()),
                    );
                    broadcast_from_node(state, &node.id, just_flow_core::PORT_OUTPUT, &round_key, &signal);
                }
                MergeOutcome::Skipped => {
                    let mut instance =
                        NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Skipped);
                    instance.attempt_id = Some(attempt_id.clone());
                    instance.detail = Some("全部入边跳过，Merge 输出 Skipped".to_string());
                    instance.signal = Some(FlowSignal::Skipped);
                    insert_instance(state, &round_key, instance);
                    upsert_attempt(state, &attempt_id, &node.id, round_id.clone(), now);
                    finish_attempt(state, &attempt_id, NodeRunStatus::Skipped, now, None);
                    pending.push(
                        PendingCheckpoint::new(CheckpointKind::Merge, Some(attempt_id), "merge_skipped")
                            .with_node(node.id.clone())
                            .with_round(round_id.clone())
                            .with_detail(json!({"round_id": round_id, "skipped": inputs.len()})),
                    );
                    state.log(now, Some(node.id.clone()), round_id, None, "Merge 全部入边跳过：输出 Skipped");
                    broadcast_from_node(
                        state,
                        &node.id,
                        just_flow_core::PORT_OUTPUT,
                        &round_key,
                        &FlowSignal::Skipped,
                    );
                }
                MergeOutcome::Blocked { failures } => {
                    let details: Vec<String> =
                        failures.iter().map(|failure| failure.message.clone()).collect();
                    mark_blocked_by_input(
                        state,
                        pending,
                        &Candidate { node, round_key, inputs },
                        details,
                        now,
                    );
                }
            }
            Ok(())
        }
        NodeKind::Agent { .. } => {
            let signal = combined_signal(state, &inputs, &round_key);
            let Some(input) = agent_input_from_signal(signal) else {
                state.log(
                    now,
                    Some(node.id.clone()),
                    round_id,
                    None,
                    "代理入边没有可用的值（全部跳过或失败），不激活代理",
                );
                return Ok(());
            };
            let _ = prepare_agent_activation(engine, state, pending, &node, round_key, input, now)?;
            Ok(())
        }
        NodeKind::Judge { condition, model_ref } => {
            let signal = combined_signal(state, &inputs, &round_key);
            if !matches!(signal, FlowSignal::Value(_) | FlowSignal::Batch(_)) {
                return Ok(());
            }
            let attempt_id = next_attempt(state);
            let request = JudgeRequest {
                run_id: state.run.id.clone(),
                node_id: node.id.clone(),
                attempt_id: attempt_id.clone(),
                round_id: round_id.clone(),
                condition: condition.clone(),
                model_ref: model_ref.clone(),
                input: signal.clone(),
            };
            let mut instance = NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Running);
            instance.attempt_id = Some(attempt_id.clone());
            instance.judge_input = Some(signal);
            instance.judge_tries = 0;
            instance.detail = Some("判定已入队".to_string());
            insert_instance(state, &round_key, instance);
            upsert_attempt(state, &attempt_id, &node.id, round_id.clone(), now);
            let action_id = next_action_id(state);
            state.actions.push(ActionSlot {
                id: action_id,
                node_id: node.id.clone(),
                round_key: round_key.clone(),
                attempt_id: attempt_id.clone(),
                request: EngineAction::Judge(request),
                status: ActionStatus::Queued,
            });
            pending.push(
                PendingCheckpoint::new(
                    CheckpointKind::Judge,
                    Some(AttemptId::new(format!("{attempt_id}#queued"))),
                    "judge_queued",
                )
                .with_node(node.id.clone())
                .with_round(round_id.clone())
                .with_detail(json!({"attempt_id": attempt_id, "condition": condition})),
            );
            state.log(now, Some(node.id.clone()), round_id, Some(attempt_id), "判定步骤已入队");
            Ok(())
        }
        NodeKind::Plugin { type_id, params } => {
            let attempt_id = next_attempt(state);
            let mut request = PluginNodeRequest::new(
                state.run.id.clone(),
                node.id.clone(),
                attempt_id.clone(),
                type_id.clone(),
                params.clone(),
            );
            request.round_id = round_id.clone();
            request.inputs = plugin_inputs_from_ready(&inputs);
            let mut instance = NodeInstance::new(node.id.clone(), round_id.clone(), NodeRunStatus::Running);
            instance.attempt_id = Some(attempt_id.clone());
            instance.plugin_request = Some(request.clone());
            instance.detail = Some(format!("插件节点 {type_id} 已入队"));
            insert_instance(state, &round_key, instance);
            upsert_attempt(state, &attempt_id, &node.id, round_id.clone(), now);
            let action_id = next_action_id(state);
            state.actions.push(ActionSlot {
                id: action_id,
                node_id: node.id.clone(),
                round_key: round_key.clone(),
                attempt_id: attempt_id.clone(),
                request: EngineAction::Plugin(request),
                status: ActionStatus::Queued,
            });
            pending.push(
                PendingCheckpoint::new(
                    CheckpointKind::PluginResult,
                    Some(AttemptId::new(format!("{attempt_id}#queued"))),
                    "plugin_queued",
                )
                .with_node(node.id.clone())
                .with_round(round_id.clone())
                .with_detail(json!({"attempt_id": attempt_id, "type_id": type_id, "inputs": inputs.len()})),
            );
            state.log(
                now,
                Some(node.id.clone()),
                round_id,
                Some(attempt_id),
                format!("插件节点 {type_id} 已入队"),
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 根据目标角色实例的完成情况刷新轮次投影状态。
fn refresh_round_statuses(state: &mut RunState, now: i64) {
    for round in &mut state.rounds {
        let round_key = RoundKey::of(Some(&round.id));
        let mut all_finished = true;
        let mut status = RoundStatus::Running;
        for target in &round.targets {
            let Some(node) = state
                .effective
                .nodes
                .iter()
                .find(|node| node.name == *target && matches!(&node.kind, NodeKind::Agent { .. }))
            else {
                continue;
            };
            let Some(instance) =
                state.nodes.get(&node.id).and_then(|runtime| runtime.instances.get(&round_key))
            else {
                all_finished = false;
                continue;
            };
            match instance.status {
                NodeRunStatus::Failed => {
                    status = RoundStatus::Failed;
                    all_finished = false;
                }
                NodeRunStatus::Interrupted => {
                    status = RoundStatus::Interrupted;
                    all_finished = false;
                }
                NodeRunStatus::Completed | NodeRunStatus::Skipped => {}
                _ => all_finished = false,
            }
        }
        if all_finished {
            status = RoundStatus::Completed;
        }
        if round.status != status {
            round.status = status;
            round.updated_at = now;
        }
    }
}

/// 在所有已入队/执行中动作与运行中实例都结束时结算 Run 状态。
pub(crate) fn finalize_status(state: &mut RunState, now: i64) {
    refresh_round_statuses(state, now);
    if state.run.status != RunStatus::Running {
        return;
    }
    let has_active_actions = state
        .actions
        .iter()
        .any(|action| matches!(action.status, ActionStatus::Queued | ActionStatus::InFlight));
    let has_running_instance = state
        .nodes
        .values()
        .flat_map(|runtime| runtime.instances.values())
        .any(|instance| instance.status == NodeRunStatus::Running);
    if has_active_actions || has_running_instance {
        state.run.reason = None;
        return;
    }
    let has_failed = state
        .nodes
        .values()
        .flat_map(|runtime| runtime.instances.values())
        .any(|instance| matches!(instance.status, NodeRunStatus::Failed | NodeRunStatus::Interrupted));
    if has_failed {
        state.run.status = RunStatus::Interrupted;
        state.run.reason = Some("存在尚未恢复的失败或中断节点，Run 保持可继续的中断态".to_string());
        state.run.finished_at = None;
        return;
    }
    let has_waiting = state
        .nodes
        .values()
        .flat_map(|runtime| runtime.instances.values())
        .any(|instance| instance.status == NodeRunStatus::WaitingForUser)
        || state.actions.iter().any(|action| action.status == ActionStatus::WaitingUser);
    if has_waiting {
        state.run.status = RunStatus::WaitingForUser;
        state.run.reason = Some("等待用户回答或审批；其他独立分支仍在推进".to_string());
        state.run.finished_at = None;
        return;
    }
    if state.leader_final {
        state.run.status = RunStatus::Completed;
        state.run.reason = None;
        state.run.finished_at = Some(now);
        state.log(now, None, None, None, "Run 完成：首领已给出最终答复，已触发分支均已解析");
        return;
    }
    state.run.status = RunStatus::Interrupted;
    state.run.reason = Some("没有可执行的工作，流程无法继续（请检查连线是否把结果带回首领）".to_string());
    state.run.finished_at = None;
    state.log(now, None, None, None, "没有可执行的工作且首领尚未给出最终答复，Run 进入可继续的中断态");
}

// ---------------------------------------------------------------------------
// 代理结果交付与 Dispatch 事务提交
// ---------------------------------------------------------------------------

/// 把某代理实例已经填齐的分发草稿一次性提交为新轮次并准备目标角色的 Agent 激活。
/// 若会超过 max_rounds，则保留草稿/完成状态并把 Run 暂停在安全点。
pub(crate) fn commit_agent_dispatches(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    node_id: &NodeId,
    round_key: &RoundKey,
    now: i64,
) -> Result<(), ServiceError> {
    let Some(instance_snapshot) = get_instance(state, node_id, round_key).cloned() else {
        return Ok(());
    };
    let pending_called: BTreeSet<NodeId> = instance_snapshot
        .called_dispatches
        .difference(&instance_snapshot.committed_dispatches)
        .cloned()
        .collect();
    if pending_called.is_empty() {
        return Ok(());
    }
    let ordered: Vec<NodeId> = state
        .effective
        .nodes
        .iter()
        .filter(|node| pending_called.contains(&node.id))
        .map(|node| node.id.clone())
        .collect();
    if ordered.is_empty() {
        return Ok(());
    }

    let mut plans: Vec<(NodeId, Vec<String>, Vec<just_flow_core::DispatchSlot>)> = Vec::new();
    for dispatch_id in &ordered {
        let targets = dispatch_targets(state, dispatch_id);
        let draft = instance_snapshot
            .drafts
            .get(dispatch_id)
            .cloned()
            .unwrap_or_else(|| DispatchDraft::new(targets.clone()));
        match draft.validate_complete() {
            Ok(slots) => plans.push((dispatch_id.clone(), targets, slots)),
            Err(errors) => {
                let message =
                    errors.iter().map(|error| error.message().to_string()).collect::<Vec<_>>().join("；");
                if let Some(instance) = get_instance_mut(state, node_id, round_key) {
                    instance.status = NodeRunStatus::Interrupted;
                    instance.detail = Some(format!("分发草稿未填齐：{message}"));
                }
                state.run.status = RunStatus::Interrupted;
                state.run.reason =
                    Some(format!("节点「{}」分发草稿未填齐：{message}", state.node_name(node_id)));
                state.run.finished_at = None;
                state.log(
                    now,
                    Some(node_id.clone()),
                    None,
                    instance_snapshot.attempt_id.clone(),
                    format!("分发草稿未填齐，不向任何目标发送：{message}"),
                );
                return Ok(());
            }
        }
    }

    let needed = u32::try_from(plans.len()).unwrap_or(u32::MAX);
    let current = u32::try_from(state.rounds.len()).unwrap_or(u32::MAX);
    if current.saturating_add(needed) > state.run.max_rounds {
        let reason =
            format!("已达到最大轮次上限（{} 轮），暂停在安全点；未发送新的分发", state.run.max_rounds);
        state.run.status = RunStatus::Paused;
        state.run.reason = Some(reason.clone());
        state.run.finished_at = None;
        if let Some(instance) = get_instance_mut(state, node_id, round_key) {
            instance.detail = Some(reason.clone());
        }
        state.log(now, Some(node_id.clone()), None, instance_snapshot.attempt_id.clone(), reason);
        return Ok(());
    }

    let caller_attempt = instance_snapshot.attempt_id.clone().unwrap_or_default();
    for (dispatch_id, targets, slots) in plans {
        let ordinal = u32::try_from(state.rounds.len()).unwrap_or(u32::MAX - 1) + 1;
        let round_id = RoundId::new(format!("{}:r{}:{}", state.run.id, ordinal, dispatch_id));
        let mut round = Round::new(round_id.clone(), ordinal, dispatch_id.clone(), targets.clone(), now);
        round.status = RoundStatus::Running;
        round.updated_at = now;
        state.rounds.push(round);
        state.run.round = ordinal;

        let dispatch_attempt = AttemptId::new(format!("{caller_attempt}:dispatch:{dispatch_id}"));
        let mut dispatch_instance =
            NodeInstance::new(dispatch_id.clone(), Some(round_id.clone()), NodeRunStatus::Completed);
        dispatch_instance.attempt_id = Some(dispatch_attempt.clone());
        dispatch_instance.detail = Some(format!("已分发至：{}", targets.join("、")));
        let target_round_key = RoundKey::of(Some(&round_id));
        insert_instance(state, &target_round_key, dispatch_instance);

        state.log(
            now,
            Some(dispatch_id.clone()),
            Some(round_id.clone()),
            Some(dispatch_attempt.clone()),
            format!("分发第 {ordinal} 轮：向 {} 个目标一次性交付提示词", targets.len()),
        );

        let prompt_by_target: BTreeMap<String, String> =
            slots.iter().map(|slot| (slot.target.clone(), slot.prompt.clone())).collect();
        let detail_prompts: Vec<Value> = targets
            .iter()
            .map(|target| {
                json!({"target": target, "prompt": prompt_by_target.get(target).cloned().unwrap_or_default()})
            })
            .collect();
        pending.push(
            PendingCheckpoint::new(
                CheckpointKind::Dispatch,
                Some(dispatch_attempt.clone()),
                "dispatch_committed",
            )
            .with_node(dispatch_id.clone())
            .with_round(Some(round_id.clone()))
            .with_detail(json!({
                "round_id": round_id,
                "ordinal": ordinal,
                "targets": targets,
                "prompts": detail_prompts,
            })),
        );

        for target_name in &targets {
            let Some(target_node) = state
                .effective
                .nodes
                .iter()
                .find(|candidate| {
                    candidate.name == *target_name && matches!(&candidate.kind, NodeKind::Agent { .. })
                })
                .cloned()
            else {
                state.log(
                    now,
                    Some(dispatch_id.clone()),
                    Some(round_id.clone()),
                    Some(dispatch_attempt.clone()),
                    format!("目标「{target_name}」已在有效图中被屏蔽，跳过本次激活"),
                );
                continue;
            };
            let target_key = RoundKey::of(Some(&round_id));
            if get_instance(state, &target_node.id, &target_key).is_some() {
                continue;
            }
            let prompt = prompt_by_target.get(target_name).cloned().unwrap_or_default();
            let _ = prepare_agent_activation(
                engine,
                state,
                pending,
                &target_node,
                target_key,
                AgentInput::DispatchPrompt { prompt },
                now,
            )?;
        }
        if let Some(instance) = get_instance_mut(state, node_id, round_key) {
            instance.committed_dispatches.insert(dispatch_id.clone());
        }
    }
    let run_is_running = state.run.status == RunStatus::Running;
    if let Some(instance) = get_instance_mut(state, node_id, round_key) {
        match instance.status {
            NodeRunStatus::Completed if run_is_running => {
                instance.detail = Some("代理回合完成，分发已提交".to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Continue 时补提交“代理回合已完成但因暂停/上限尚未提交”的分发草稿。
pub(crate) fn resume_pending_dispatch_commits(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    now: i64,
) -> Result<(), ServiceError> {
    let mut guard = 0usize;
    loop {
        if state.run.status != RunStatus::Running {
            break;
        }
        guard += 1;
        if guard > 10_000 {
            return Err(ServiceError::internal("恢复分发提交未收敛"));
        }
        let mut target: Option<(NodeId, RoundKey)> = None;
        'outer: for (node_id, runtime) in &state.nodes {
            for (round_key, instance) in &runtime.instances {
                if instance.status != NodeRunStatus::Completed {
                    continue;
                }
                let is_agent = state
                    .snapshot_node(node_id)
                    .is_some_and(|node| matches!(&node.kind, NodeKind::Agent { .. }));
                if is_agent
                    && instance
                        .called_dispatches
                        .iter()
                        .any(|dispatch_id| !instance.committed_dispatches.contains(dispatch_id))
                {
                    target = Some((node_id.clone(), round_key.clone()));
                    break 'outer;
                }
            }
        }
        let Some((node_id, round_key)) = target else {
            break;
        };
        let before = state.actions.len();
        commit_agent_dispatches(engine, state, pending, &node_id, &round_key, now)?;
        if state.run.status != RunStatus::Running {
            break;
        }
        // 防止异常数据导致无进展循环。
        if state.actions.len() == before
            && get_instance(state, &node_id, &round_key).is_some_and(|instance| {
                instance
                    .called_dispatches
                    .iter()
                    .any(|dispatch_id| !instance.committed_dispatches.contains(dispatch_id))
            })
        {
            break;
        }
    }
    Ok(())
}

/// 处理一次代理回合结果（或交互回答后的继续结果）。返回是否真的消费了这个尝试。
pub(crate) fn deliver_agent(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    attempt_id: &AttemptId,
    outcome: Result<AgentTurnOutcome, ServiceError>,
    now: i64,
) -> Result<bool, ServiceError> {
    let Some(index) = state.actions.iter().position(|action| {
        action.attempt_id == *attempt_id
            && action.status == ActionStatus::InFlight
            && matches!(action.request, EngineAction::Agent(_))
    }) else {
        return Ok(false);
    };
    let action = state.actions[index].clone();
    let EngineAction::Agent(request) = &action.request else {
        return Ok(false);
    };
    let node_id = request.node_id.clone();
    let round_key = action.round_key.clone();
    let round_id = request.round_id.clone();

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            let reason = format!("{}：{}", error.code(), error.message());
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Interrupted, now, Some(reason.clone()));
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Interrupted;
                instance.waiting = None;
                instance.detail = Some(format!("代理回合错误：{reason}"));
            }
            state.run.status = RunStatus::Interrupted;
            state.run.reason = Some(format!("节点「{}」代理回合错误：{reason}", state.node_name(&node_id)));
            state.run.finished_at = None;
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("代理回合出错：{reason}；保留已完成状态，可继续"),
            );
            pending.push(
                PendingCheckpoint::new(CheckpointKind::AgentTurn, Some(attempt_id.clone()), "agent_error")
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"reason": reason})),
            );
            return Ok(true);
        }
    };

    match outcome {
        AgentTurnOutcome::Interrupted { reason } => {
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Interrupted, now, Some(reason.clone()));
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Interrupted;
                instance.waiting = None;
                instance.detail = Some(format!("代理回合被中断：{reason}"));
            }
            state.run.status = RunStatus::Interrupted;
            state.run.reason = Some(format!("节点「{}」代理回合被中断：{reason}", state.node_name(&node_id)));
            state.run.finished_at = None;
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("代理回合未到终态：{reason}；保留已完成状态，可继续"),
            );
            pending.push(
                PendingCheckpoint::new(
                    CheckpointKind::AgentTurn,
                    Some(attempt_id.clone()),
                    "agent_interrupted",
                )
                .with_node(node_id)
                .with_round(round_id)
                .with_detail(json!({"reason": reason})),
            );
            Ok(true)
        }
        AgentTurnOutcome::WaitingForUser { interaction_id, prompt } => {
            state.actions[index].status = ActionStatus::WaitingUser;
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::WaitingForUser;
                instance.waiting = Some(WaitingForUserState {
                    interaction_id: interaction_id.clone(),
                    prompt: prompt.clone(),
                });
                instance.detail = Some(format!("等待用户回答/审批：{prompt}"));
                instance.attempt_id = Some(attempt_id.clone());
            }
            set_attempt_status(state, attempt_id, NodeRunStatus::WaitingForUser, now);
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("代理回合等待用户（{interaction_id}）：{prompt}"),
            );
            let wait_seq = next_wait_seq(state);
            pending.push(
                PendingCheckpoint::new(
                    CheckpointKind::AgentTurn,
                    Some(AttemptId::new(format!("{attempt_id}#waiting:{wait_seq}"))),
                    "waiting_user",
                )
                .with_node(node_id)
                .with_round(round_id)
                .with_detail(json!({"interaction_id": interaction_id, "prompt": prompt})),
            );
            Ok(true)
        }
        AgentTurnOutcome::Completed { output } => {
            let called_set: BTreeSet<NodeId> = get_instance(state, &node_id, &round_key)
                .map(|instance| instance.called_dispatches.clone())
                .unwrap_or_default();
            if !called_set.is_empty() {
                let mut errors: Vec<String> = Vec::new();
                for dispatch_id in &called_set {
                    let targets = dispatch_targets(state, dispatch_id);
                    let draft = get_instance(state, &node_id, &round_key)
                        .and_then(|instance| instance.drafts.get(dispatch_id))
                        .cloned()
                        .unwrap_or_else(|| DispatchDraft::new(targets));
                    if let Err(draft_errors) = draft.validate_complete() {
                        errors.extend(draft_errors.iter().map(|error| error.message().to_string()));
                    }
                }
                if !errors.is_empty() {
                    let message = errors.join("；");
                    state.actions[index].status = ActionStatus::Done;
                    finish_attempt(state, attempt_id, NodeRunStatus::Interrupted, now, Some(message.clone()));
                    if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                        instance.status = NodeRunStatus::Interrupted;
                        instance.waiting = None;
                        instance.signal = Some(FlowSignal::Value(output.clone()));
                        instance.detail = Some(format!("分发未填齐，已保留草稿：{message}"));
                    }
                    state.run.status = RunStatus::Interrupted;
                    state.run.reason = Some(format!(
                        "节点「{}」调用了分发但回合结束时仍缺发：{message}",
                        state.node_name(&node_id)
                    ));
                    state.run.finished_at = None;
                    state.log(
                        now,
                        Some(node_id.clone()),
                        round_id.clone(),
                        Some(attempt_id.clone()),
                        format!("分发草稿未填齐，不向任何目标发送：{message}"),
                    );
                    pending.push(
                        PendingCheckpoint::new(
                            CheckpointKind::AgentTurn,
                            Some(attempt_id.clone()),
                            "dispatch_incomplete",
                        )
                        .with_node(node_id)
                        .with_round(round_id)
                        .with_detail(json!({"missing_errors": errors, "output": output})),
                    );
                    return Ok(true);
                }

                state.actions[index].status = ActionStatus::Done;
                finish_attempt(state, attempt_id, NodeRunStatus::Completed, now, None);
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.status = NodeRunStatus::Completed;
                    instance.waiting = None;
                    instance.signal = Some(FlowSignal::Value(output.clone()));
                    instance.detail = Some("代理回合完成，分发待提交".to_string());
                }
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(attempt_id.clone()),
                    "代理回合完成，分发草稿已填齐",
                );
                pending.push(
                    PendingCheckpoint::new(CheckpointKind::AgentTurn, Some(attempt_id.clone()), "completed")
                        .with_node(node_id.clone())
                        .with_round(round_id)
                        .with_detail(json!({"output": output, "dispatches": called_set})),
                );
                if state.run.status != RunStatus::Running || state.pause_pending {
                    if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                        instance.detail = Some("代理回合完成；分发提交等待 Continue 后执行".to_string());
                    }
                    return Ok(true);
                }
                commit_agent_dispatches(engine, state, pending, &node_id, &round_key, now)?;
                return Ok(true);
            }

            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Completed, now, None);
            let has_dispatch_tools = get_instance(state, &node_id, &round_key)
                .is_some_and(|instance| !instance.dispatch_tools.is_empty());
            let is_leader = node_id == state.leader_id;
            if is_leader {
                state.leader_final = true;
                state.final_answer = Some(FinalAnswer {
                    node_id: node_id.clone(),
                    round: round_id.clone(),
                    value: output.clone(),
                });
            }
            let should_broadcast = !is_leader || !has_dispatch_tools;
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Completed;
                instance.waiting = None;
                instance.signal = Some(FlowSignal::Value(output.clone()));
                instance.detail = Some(if is_leader {
                    "首领最终答复".to_string()
                } else {
                    "代理回合完成".to_string()
                });
            }
            if should_broadcast {
                broadcast_from_node(
                    state,
                    &node_id,
                    just_flow_core::PORT_OUTPUT,
                    &round_key,
                    &FlowSignal::Value(output.clone()),
                );
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.output_broadcast = true;
                }
            }
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                if is_leader {
                    "首领给出最终答复；等待已触发分支解析后完成".to_string()
                } else if should_broadcast {
                    "代理回合完成，输出按有效图广播".to_string()
                } else {
                    "代理回合完成（未广播输出）".to_string()
                },
            );
            pending.push(
                PendingCheckpoint::new(CheckpointKind::AgentTurn, Some(attempt_id.clone()), "completed")
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({
                        "output": output,
                        "leader_final": is_leader,
                        "broadcast": should_broadcast,
                    })),
            );
            Ok(true)
        }
    }
}

// ---------------------------------------------------------------------------
// 判定、插件与用户交互
// ---------------------------------------------------------------------------

/// 处理一次判定结果；无效结果最多重试一次，第二次失败使 Run 可继续中断，绝不默认 No。
pub(crate) fn deliver_judge(
    _engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    attempt_id: &AttemptId,
    outcome: Result<JudgeVerdict, ServiceError>,
    now: i64,
) -> Result<bool, ServiceError> {
    let Some(index) = state.actions.iter().position(|action| {
        action.attempt_id == *attempt_id
            && action.status == ActionStatus::InFlight
            && matches!(action.request, EngineAction::Judge(_))
    }) else {
        return Ok(false);
    };
    let action = state.actions[index].clone();
    let EngineAction::Judge(request) = &action.request else {
        return Ok(false);
    };
    let node_id = request.node_id.clone();
    let round_key = action.round_key.clone();
    let round_id = request.round_id.clone();

    match outcome {
        Ok(verdict) => {
            let choose_yes = verdict.verdict == JudgeVerdictValue::Yes;
            let yes_signal = if choose_yes { request.input.clone() } else { FlowSignal::Skipped };
            let no_signal = if choose_yes { FlowSignal::Skipped } else { request.input.clone() };
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Completed, now, None);
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Completed;
                instance.attempt_id = Some(attempt_id.clone());
                instance.waiting = None;
                instance.outputs.clear();
                instance.outputs.insert(just_flow_core::PORT_YES.to_string(), yes_signal.clone());
                instance.outputs.insert(just_flow_core::PORT_NO.to_string(), no_signal.clone());
                instance.detail = Some(format!("判定 {}：{}", verdict.verdict.as_str(), verdict.reason));
            }
            broadcast_from_node(state, &node_id, just_flow_core::PORT_YES, &round_key, &yes_signal);
            broadcast_from_node(state, &node_id, just_flow_core::PORT_NO, &round_key, &no_signal);
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("判定结果 {}：{}", verdict.verdict.as_str(), verdict.reason),
            );
            pending.push(
                PendingCheckpoint::new(CheckpointKind::Judge, Some(attempt_id.clone()), "completed")
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({
                        "verdict": verdict.verdict.as_str(),
                        "reason": verdict.reason,
                        "input": request.input,
                        "yes": yes_signal,
                        "no": no_signal,
                    })),
            );
            Ok(true)
        }
        Err(error) => {
            let message = format!("{}：{}", error.code(), error.message());
            let tries =
                get_instance(state, &node_id, &round_key).map(|instance| instance.judge_tries).unwrap_or(0);
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Failed, now, Some(message.clone()));
            if tries == 0 {
                let retry_attempt = next_attempt(state);
                let mut retry_request = request.clone();
                retry_request.attempt_id = retry_attempt.clone();
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.judge_tries = 1;
                    instance.attempt_id = Some(retry_attempt.clone());
                    instance.status = NodeRunStatus::Running;
                    instance.detail = Some(format!("判定输出无效，重试一次：{message}"));
                }
                upsert_attempt(state, &retry_attempt, &node_id, round_id.clone(), now);
                let action_id = next_action_id(state);
                state.actions.push(ActionSlot {
                    id: action_id,
                    node_id: node_id.clone(),
                    round_key: round_key.clone(),
                    attempt_id: retry_attempt.clone(),
                    request: EngineAction::Judge(retry_request),
                    status: ActionStatus::Queued,
                });
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(attempt_id.clone()),
                    format!("判定结果无效，将重试一次：{message}"),
                );
                pending.push(
                    PendingCheckpoint::new(CheckpointKind::Judge, Some(attempt_id.clone()), "invalid_try")
                        .with_node(node_id)
                        .with_round(round_id)
                        .with_detail(json!({
                            "error": message,
                            "retry_attempt_id": retry_attempt,
                            "max_retries": 1,
                        })),
                );
            } else {
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.judge_tries = 2;
                    instance.attempt_id = Some(attempt_id.clone());
                    instance.status = NodeRunStatus::Failed;
                    instance.detail = Some(format!("判定失败（无效结果已重试一次）：{message}"));
                }
                state.run.status = RunStatus::Interrupted;
                state.run.reason = Some(format!("节点「{}」判定失败：{message}", state.node_name(&node_id)));
                state.run.finished_at = None;
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(attempt_id.clone()),
                    format!("判定重试后仍失败：{message}；不默认 No，Run 进入可继续中断"),
                );
                pending.push(
                    PendingCheckpoint::new(CheckpointKind::Judge, Some(attempt_id.clone()), "failed")
                        .with_node(node_id)
                        .with_round(round_id)
                        .with_detail(json!({"error": message, "retries": 1})),
                );
            }
            Ok(true)
        }
    }
}

fn validate_plugin_result(
    state: &RunState,
    node_id: &NodeId,
    result: &PluginNodeResult,
) -> Result<BTreeMap<String, FlowSignal>, ServiceError> {
    let declared: BTreeSet<String> = state
        .node_ports
        .get(node_id)
        .map(|ports| ports.outputs.iter().map(|port| port.name.clone()).collect())
        .unwrap_or_default();
    let mut outputs = BTreeMap::new();
    for output in &result.outputs {
        if !declared.contains(&output.port) {
            return Err(ServiceError::invalid_input(format!("插件返回了未声明的输出端口 `{}`", output.port)));
        }
        if outputs.insert(output.port.clone(), output.signal.clone()).is_some() {
            return Err(ServiceError::invalid_input(format!("插件重复返回输出端口 `{}`", output.port)));
        }
    }
    for port in declared {
        outputs.entry(port).or_insert(FlowSignal::Skipped);
    }
    Ok(outputs)
}

/// 处理一次插件节点结果。失败/未声明端口使节点失败且 Run 可继续，重试保持同一 attempt_id。
pub(crate) fn deliver_plugin(
    _engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    attempt_id: &AttemptId,
    outcome: Result<PluginNodeResult, ServiceError>,
    now: i64,
) -> Result<bool, ServiceError> {
    let Some(index) = state.actions.iter().position(|action| {
        action.attempt_id == *attempt_id
            && action.status == ActionStatus::InFlight
            && matches!(action.request, EngineAction::Plugin(_))
    }) else {
        return Ok(false);
    };
    let action = state.actions[index].clone();
    let EngineAction::Plugin(request) = &action.request else {
        return Ok(false);
    };
    let node_id = request.node_id.clone();
    let round_key = action.round_key.clone();
    let round_id = request.round_id.clone();
    let normalized = outcome.and_then(|result| validate_plugin_result(state, &node_id, &result));

    match normalized {
        Ok(outputs) => {
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Completed, now, None);
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Completed;
                instance.attempt_id = Some(attempt_id.clone());
                instance.outputs = outputs.clone();
                instance.signal = None;
                instance.detail = Some(format!("插件节点 {} 完成", request.type_id));
            }
            let declared: Vec<String> = state
                .node_ports
                .get(&node_id)
                .map(|ports| ports.outputs.iter().map(|port| port.name.clone()).collect())
                .unwrap_or_default();
            for port in &declared {
                let signal = outputs.get(port).cloned().unwrap_or(FlowSignal::Skipped);
                broadcast_from_node(state, &node_id, port, &round_key, &signal);
            }
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("插件节点 {} 返回 {} 个输出", request.type_id, outputs.len()),
            );
            pending.push(
                PendingCheckpoint::new(CheckpointKind::PluginResult, Some(attempt_id.clone()), "completed")
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"type_id": request.type_id, "outputs": outputs})),
            );
            Ok(true)
        }
        Err(error) => {
            let message = format!("{}：{}", error.code(), error.message());
            state.actions[index].status = ActionStatus::Done;
            finish_attempt(state, attempt_id, NodeRunStatus::Failed, now, Some(message.clone()));
            if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                instance.status = NodeRunStatus::Failed;
                instance.attempt_id = Some(attempt_id.clone());
                instance.plugin_request = Some(request.clone());
                instance.detail = Some(format!("插件调用失败：{message}"));
            }
            state.run.status = RunStatus::Interrupted;
            state.run.reason = Some(format!("节点「{}」插件调用失败：{message}", state.node_name(&node_id)));
            state.run.finished_at = None;
            state.log(
                now,
                Some(node_id.clone()),
                round_id.clone(),
                Some(attempt_id.clone()),
                format!("插件调用失败：{message}；可继续并按同一 attempt 幂等键重试"),
            );
            let claim_seq = state.next_claim_seq;
            pending.push(
                PendingCheckpoint::new(
                    CheckpointKind::PluginResult,
                    Some(AttemptId::new(format!("{attempt_id}#failure:{claim_seq}"))),
                    "failed",
                )
                .with_node(node_id)
                .with_round(round_id)
                .with_detail(json!({"error": message, "retry_attempt_id": attempt_id})),
            );
            Ok(true)
        }
    }
}

/// 用户回答审批/追问后，网关继续同一会话得到的回合结果；不发送“继续”文本。
pub(crate) fn deliver_user_interaction(
    engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    interaction_id: &str,
    outcome: Result<AgentTurnOutcome, ServiceError>,
    now: i64,
) -> Result<bool, ServiceError> {
    let mut target: Option<(NodeId, RoundKey, AttemptId)> = None;
    'outer: for (node_id, runtime) in &state.nodes {
        for (round_key, instance) in &runtime.instances {
            if let Some(attempt_id) = instance
                .waiting
                .as_ref()
                .filter(|waiting| waiting.interaction_id == interaction_id)
                .and_then(|_| instance.attempt_id.clone())
            {
                target = Some((node_id.clone(), round_key.clone(), attempt_id));
                break 'outer;
            }
        }
    }
    let Some((node_id, round_key, attempt_id)) = target else {
        return Ok(false);
    };
    let Some(index) = state.actions.iter().position(|action| {
        action.node_id == node_id
            && action.round_key == round_key
            && action.attempt_id == attempt_id
            && action.status == ActionStatus::WaitingUser
            && matches!(action.request, EngineAction::Agent(_))
    }) else {
        return Ok(false);
    };
    state.actions[index].status = ActionStatus::InFlight;
    deliver_agent(engine, state, pending, &attempt_id, outcome, now)
}

// ---------------------------------------------------------------------------
// Continue：按“已完成/中断/等待/未开始”分类恢复
// ---------------------------------------------------------------------------

/// 只在用户 Continue（Run 已是 Running）时调用：把中断的在途/失败尝试重新排队。
pub(crate) fn requeue_after_interrupt(
    _engine: &Engine,
    state: &mut RunState,
    pending: &mut Vec<PendingCheckpoint>,
    now: i64,
) -> Result<(), ServiceError> {
    state.next_continue_seq = state.next_continue_seq.saturating_add(1);
    let continue_seq = state.next_continue_seq;

    // 1) 已经被认领但结果缺失的动作：Agent 发继续；Judge 重算；Plugin 复用幂等键。
    let in_flight_indices: Vec<usize> = state
        .actions
        .iter()
        .enumerate()
        .filter(|(_, action)| action.status == ActionStatus::InFlight)
        .map(|(index, _)| index)
        .collect();
    for index in in_flight_indices {
        let action = state.actions[index].clone();
        let node_id = action.node_id.clone();
        let round_key = action.round_key.clone();
        let round_id = round_key.round_id();
        match &action.request {
            EngineAction::Agent(request) => {
                let Some(instance) = get_instance(state, &node_id, &round_key) else {
                    state.actions[index].status = ActionStatus::Done;
                    continue;
                };
                let hidden_context = instance.hidden_context.clone();
                let dispatch_tools = instance.dispatch_tools.clone();
                let new_attempt = next_attempt(state);
                finish_attempt(
                    state,
                    &request.attempt_id,
                    NodeRunStatus::Interrupted,
                    now,
                    Some("中断后由继续回合接续".to_string()),
                );
                let mut continuation = AgentTurnRequest::continue_interrupted(
                    state.run.id.clone(),
                    node_id.clone(),
                    request.conversation_id.clone(),
                    new_attempt.clone(),
                );
                continuation.round_id = request.round_id.clone();
                continuation.hidden_context = hidden_context;
                continuation.dispatch_tools = dispatch_tools;
                state.actions[index].request = EngineAction::Agent(continuation);
                state.actions[index].attempt_id = new_attempt.clone();
                state.actions[index].status = ActionStatus::Queued;
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.attempt_id = Some(new_attempt.clone());
                    instance.status = NodeRunStatus::Running;
                    instance.waiting = None;
                    instance.agent_turn_started = true;
                    instance.needs_full_restart = false;
                    instance.detail = Some("已请求继续被中断的代理回合".to_string());
                }
                upsert_attempt(state, &new_attempt, &node_id, round_id.clone(), now);
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(new_attempt.clone()),
                    "继续被中断的代理回合：同一对话追加用户消息「继续」，不重发原任务",
                );
                pending.push(
                    PendingCheckpoint::new(
                        CheckpointKind::PromptDelivery,
                        Some(new_attempt.clone()),
                        "continue_interrupted",
                    )
                    .with_node(node_id.clone())
                    .with_round(round_id)
                    .with_detail(json!({
                        "continue_message": "继续",
                        "previous_attempt_id": request.attempt_id,
                        "conversation_id": request.conversation_id,
                    })),
                );
            }
            EngineAction::Judge(request) => {
                let new_attempt = next_attempt(state);
                finish_attempt(
                    state,
                    &request.attempt_id,
                    NodeRunStatus::Interrupted,
                    now,
                    Some("中断后重算判定步骤".to_string()),
                );
                let mut retry = request.clone();
                retry.attempt_id = new_attempt.clone();
                state.actions[index].request = EngineAction::Judge(retry);
                state.actions[index].attempt_id = new_attempt.clone();
                state.actions[index].status = ActionStatus::Queued;
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.attempt_id = Some(new_attempt.clone());
                    instance.judge_tries = 0;
                    instance.status = NodeRunStatus::Running;
                    instance.detail = Some("已重新排队判定步骤".to_string());
                }
                upsert_attempt(state, &new_attempt, &node_id, round_id.clone(), now);
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(new_attempt.clone()),
                    "判定步骤没有对话可继续，从持久化输入重算",
                );
                pending.push(
                    PendingCheckpoint::new(
                        CheckpointKind::Judge,
                        Some(AttemptId::new(format!("{new_attempt}#queued:{continue_seq}"))),
                        "retry_queued",
                    )
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"previous_attempt_id": request.attempt_id})),
                );
            }
            EngineAction::Plugin(request) => {
                state.actions[index].status = ActionStatus::Queued;
                if let Some(instance) = get_instance_mut(state, &node_id, &round_key) {
                    instance.attempt_id = Some(request.attempt_id.clone());
                    instance.plugin_request = Some(request.clone());
                    instance.status = NodeRunStatus::Running;
                    instance.detail = Some("插件调用中断，继续后按同一 attempt 重试".to_string());
                }
                upsert_attempt(state, &request.attempt_id, &node_id, round_id.clone(), now);
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(request.attempt_id.clone()),
                    "插件调用中断：继续后复用同一 attempt 幂等键重试",
                );
                pending.push(
                    PendingCheckpoint::new(
                        CheckpointKind::PluginResult,
                        Some(AttemptId::new(format!("{}#retry:{continue_seq}", request.attempt_id))),
                        "retry_queued",
                    )
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"attempt_id": request.attempt_id})),
                );
            }
        }
    }

    // 2) 已经返回失败/中断、但没有未完成动作的节点实例。
    let mut repair_keys: Vec<(NodeId, RoundKey)> = Vec::new();
    for (node_id, runtime) in &state.nodes {
        for (round_key, instance) in &runtime.instances {
            if matches!(instance.status, NodeRunStatus::Failed | NodeRunStatus::Interrupted) {
                repair_keys.push((node_id.clone(), round_key.clone()));
            }
        }
    }
    for (node_id, round_key) in repair_keys {
        let has_open_action = state.actions.iter().any(|action| {
            action.node_id == node_id
                && action.round_key == round_key
                && matches!(
                    action.status,
                    ActionStatus::Queued | ActionStatus::InFlight | ActionStatus::WaitingUser
                )
        });
        if has_open_action {
            continue;
        }
        let Some(node_def) = state.snapshot_node(&node_id).cloned() else {
            continue;
        };
        let Some(instance) = get_instance(state, &node_id, &round_key).cloned() else {
            continue;
        };
        if instance.blocked_by_input {
            // 移除阻塞实例但保留 arrivals；advance 会用当前持久化入边重新求值，
            // 成功则推进，仍被同一 Failure 阻塞则生成新 attempt 与新阻塞记录。
            if let Some(runtime) = state.nodes.get_mut(&node_id) {
                runtime.instances.remove(&round_key);
            }
            continue;
        }
        let round_id = round_key.round_id();
        match &node_def.kind {
            NodeKind::Agent { conversation_id } => {
                if instance.waiting.is_some() {
                    continue;
                }
                if instance.needs_full_restart {
                    let Some(input) = instance.input.clone() else {
                        continue;
                    };
                    if let Some(runtime) = state.nodes.get_mut(&node_id) {
                        runtime.instances.remove(&round_key);
                    }
                    let _ =
                        prepare_agent_activation(_engine, state, pending, &node_def, round_key, input, now)?;
                } else if instance.agent_turn_started {
                    let previous_attempt = instance.attempt_id.clone();
                    let new_attempt = next_attempt(state);
                    if let Some(previous) = &previous_attempt {
                        finish_attempt(
                            state,
                            previous,
                            NodeRunStatus::Interrupted,
                            now,
                            Some("中断后继续".to_string()),
                        );
                    }
                    let mut continuation = AgentTurnRequest::continue_interrupted(
                        state.run.id.clone(),
                        node_id.clone(),
                        conversation_id.clone(),
                        new_attempt.clone(),
                    );
                    continuation.round_id = round_id.clone();
                    continuation.hidden_context = instance.hidden_context.clone();
                    continuation.dispatch_tools = instance.dispatch_tools.clone();
                    let action_id = next_action_id(state);
                    state.actions.push(ActionSlot {
                        id: action_id,
                        node_id: node_id.clone(),
                        round_key: round_key.clone(),
                        attempt_id: new_attempt.clone(),
                        request: EngineAction::Agent(continuation),
                        status: ActionStatus::Queued,
                    });
                    if let Some(instance_mut) = get_instance_mut(state, &node_id, &round_key) {
                        instance_mut.attempt_id = Some(new_attempt.clone());
                        instance_mut.status = NodeRunStatus::Running;
                        instance_mut.waiting = None;
                        instance_mut.agent_turn_started = true;
                        instance_mut.needs_full_restart = false;
                        instance_mut.detail = Some("已请求继续被中断的代理回合".to_string());
                    }
                    upsert_attempt(state, &new_attempt, &node_id, round_id.clone(), now);
                    state.log(
                        now,
                        Some(node_id.clone()),
                        round_id.clone(),
                        Some(new_attempt.clone()),
                        "继续被中断的代理回合：保留草稿并追加「继续」用户消息",
                    );
                    pending.push(
                        PendingCheckpoint::new(
                            CheckpointKind::PromptDelivery,
                            Some(new_attempt.clone()),
                            "continue_interrupted",
                        )
                        .with_node(node_id)
                        .with_round(round_id)
                        .with_detail(json!({
                            "continue_message": "继续",
                            "previous_attempt_id": previous_attempt,
                            "conversation_id": conversation_id,
                        })),
                    );
                }
            }
            NodeKind::Judge { condition, model_ref } => {
                let Some(input) = instance.judge_input.clone() else {
                    continue;
                };
                if let Some(previous) = &instance.attempt_id {
                    finish_attempt(state, previous, NodeRunStatus::Failed, now, None);
                }
                let new_attempt = next_attempt(state);
                let request = JudgeRequest {
                    run_id: state.run.id.clone(),
                    node_id: node_id.clone(),
                    attempt_id: new_attempt.clone(),
                    round_id: round_id.clone(),
                    condition: condition.clone(),
                    model_ref: model_ref.clone(),
                    input,
                };
                let action_id = next_action_id(state);
                state.actions.push(ActionSlot {
                    id: action_id,
                    node_id: node_id.clone(),
                    round_key: round_key.clone(),
                    attempt_id: new_attempt.clone(),
                    request: EngineAction::Judge(request),
                    status: ActionStatus::Queued,
                });
                if let Some(instance_mut) = get_instance_mut(state, &node_id, &round_key) {
                    instance_mut.attempt_id = Some(new_attempt.clone());
                    instance_mut.judge_tries = 0;
                    instance_mut.status = NodeRunStatus::Running;
                    instance_mut.detail = Some("已重新排队判定".to_string());
                }
                upsert_attempt(state, &new_attempt, &node_id, round_id.clone(), now);
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(new_attempt.clone()),
                    "判定失败后继续：从持久化输入重新判定（最多重试一次）",
                );
                pending.push(
                    PendingCheckpoint::new(
                        CheckpointKind::Judge,
                        Some(AttemptId::new(format!("{new_attempt}#queued:{continue_seq}"))),
                        "retry_queued",
                    )
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"attempt_id": new_attempt})),
                );
            }
            NodeKind::Plugin { .. } => {
                let Some(request) = instance.plugin_request.clone() else {
                    continue;
                };
                let action_id = next_action_id(state);
                state.actions.push(ActionSlot {
                    id: action_id,
                    node_id: node_id.clone(),
                    round_key: round_key.clone(),
                    attempt_id: request.attempt_id.clone(),
                    request: EngineAction::Plugin(request.clone()),
                    status: ActionStatus::Queued,
                });
                if let Some(instance_mut) = get_instance_mut(state, &node_id, &round_key) {
                    instance_mut.attempt_id = Some(request.attempt_id.clone());
                    instance_mut.status = NodeRunStatus::Running;
                    instance_mut.detail = Some("插件失败后继续：复用同一 attempt 重试".to_string());
                }
                upsert_attempt(state, &request.attempt_id, &node_id, round_id.clone(), now);
                state.log(
                    now,
                    Some(node_id.clone()),
                    round_id.clone(),
                    Some(request.attempt_id.clone()),
                    "插件失败后继续：复用同一 attempt 幂等键",
                );
                pending.push(
                    PendingCheckpoint::new(
                        CheckpointKind::PluginResult,
                        Some(AttemptId::new(format!("{}#retry:{continue_seq}", request.attempt_id))),
                        "retry_queued",
                    )
                    .with_node(node_id)
                    .with_round(round_id)
                    .with_detail(json!({"attempt_id": request.attempt_id})),
                );
            }
            _ => {}
        }
    }
    Ok(())
}
