//! just-flow-engine 集成测试：用内存 repository 与脚本化 runtime fake 驱动真实状态机。

#![allow(clippy::cmp_owned, clippy::bool_assert_comparison)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use just_contracts::{Clock, ServiceError};
use just_flow_core::*;
use just_flow_engine::{
    DispatchCall, Engine, EngineAction, FlowDriver, LoaderFileReader, RunProjection, StartRequest,
};

// ---------------------------------------------------------------------------
// 共享 fake：repository / clock / agent / judge / plugin
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RepoInner {
    graphs: HashMap<String, WorkflowDocument>,
    runs: HashMap<RunId, Run>,
    checkpoints: Vec<Checkpoint>,
}

#[derive(Clone, Default)]
struct SharedRepo(Rc<RefCell<RepoInner>>);

impl SharedRepo {
    fn checkpoints(&self, run_id: &RunId) -> Vec<Checkpoint> {
        let mut list: Vec<Checkpoint> = self
            .0
            .borrow()
            .checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.run_id == *run_id)
            .cloned()
            .collect();
        list.sort_by_key(|checkpoint| checkpoint.sequence);
        list
    }

    fn checkpoint_count(&self, run_id: &RunId) -> usize {
        self.checkpoints(run_id).len()
    }

    fn stored_run(&self, run_id: &RunId) -> Option<Run> {
        self.0.borrow().runs.get(run_id).cloned()
    }
}

impl FlowRepository for SharedRepo {
    fn load_graph(&self, workspace_id: &str) -> Result<Option<WorkflowDocument>, ServiceError> {
        Ok(self.0.borrow().graphs.get(workspace_id).cloned())
    }

    fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> Result<u64, ServiceError> {
        let mut inner = self.0.borrow_mut();
        let current = inner.graphs.get(workspace_id).map(|doc| doc.revision).unwrap_or(0);
        if current != expected_revision {
            return Err(ServiceError::conflict(format!(
                "地图 revision 冲突：期望 {expected_revision}，当前 {current}"
            )));
        }
        let new_revision = expected_revision + 1;
        let mut saved = document.clone();
        saved.revision = new_revision;
        inner.graphs.insert(workspace_id.to_string(), saved);
        Ok(new_revision)
    }

    fn load_run(&self, run_id: &RunId) -> Result<Option<Run>, ServiceError> {
        Ok(self.0.borrow().runs.get(run_id).cloned())
    }

    fn active_run(&self, workspace_id: &str) -> Result<Option<Run>, ServiceError> {
        Ok(self
            .0
            .borrow()
            .runs
            .values()
            .find(|run| run.workspace_id == workspace_id && run.is_active())
            .cloned())
    }

    fn create_run(&mut self, run: Run) -> Result<(), ServiceError> {
        let mut inner = self.0.borrow_mut();
        if inner.runs.contains_key(&run.id) {
            return Err(ServiceError::conflict(format!("Run `{}` 已存在", run.id)));
        }
        if inner
            .runs
            .values()
            .any(|existing| existing.workspace_id == run.workspace_id && existing.is_active())
        {
            return Err(ServiceError::conflict("该工作区已有活跃 Run"));
        }
        inner.runs.insert(run.id.clone(), run);
        Ok(())
    }

    fn save_run(&mut self, run: &Run) -> Result<(), ServiceError> {
        self.0.borrow_mut().runs.insert(run.id.clone(), run.clone());
        Ok(())
    }

    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), ServiceError> {
        let mut inner = self.0.borrow_mut();
        if let Some(attempt_id) = &checkpoint.attempt_id {
            let exists = inner.checkpoints.iter().any(|existing| {
                existing.run_id == checkpoint.run_id
                    && existing.kind == checkpoint.kind
                    && existing.attempt_id.as_ref() == Some(attempt_id)
            });
            if exists {
                // 幂等：与 core fake 一致，返回 Ok 且不新增、不覆盖。
                return Ok(());
            }
        }
        inner.checkpoints.push(checkpoint);
        Ok(())
    }

    fn load_checkpoints(&self, run_id: &RunId) -> Result<Vec<Checkpoint>, ServiceError> {
        Ok(self.checkpoints(run_id))
    }
}

#[derive(Clone)]
struct TestClock(Arc<AtomicI64>);

impl TestClock {
    fn new(start: i64) -> Self {
        Self(Arc::new(AtomicI64::new(start)))
    }

    fn advance(&self, delta: i64) {
        self.0.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

type AgentResponder = Box<dyn FnMut(&AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError>>;

struct FakeAgent {
    calls: Rc<RefCell<Vec<AgentTurnRequest>>>,
    responder: AgentResponder,
}

impl FakeAgent {
    fn new<F>(responder: F) -> Self
    where
        F: FnMut(&AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError> + 'static,
    {
        Self { calls: Rc::new(RefCell::new(Vec::new())), responder: Box::new(responder) }
    }

    fn with_log<F>(log: Rc<RefCell<Vec<AgentTurnRequest>>>, responder: F) -> Self
    where
        F: FnMut(&AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError> + 'static,
    {
        Self { calls: log, responder: Box::new(responder) }
    }

    fn calls(&self) -> Vec<AgentTurnRequest> {
        self.calls.borrow().clone()
    }

    fn call_count(&self) -> usize {
        self.calls.borrow().len()
    }
}

impl AgentRuntime for FakeAgent {
    fn execute_turn(&mut self, request: &AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError> {
        self.calls.borrow_mut().push(request.clone());
        (self.responder)(request)
    }
}

type JudgeResponder = Box<dyn FnMut(&JudgeRequest) -> Result<JudgeVerdict, ServiceError>>;

struct FakeJudge {
    calls: Rc<RefCell<Vec<JudgeRequest>>>,
    responder: JudgeResponder,
}

impl FakeJudge {
    fn new<F>(responder: F) -> Self
    where
        F: FnMut(&JudgeRequest) -> Result<JudgeVerdict, ServiceError> + 'static,
    {
        Self { calls: Rc::new(RefCell::new(Vec::new())), responder: Box::new(responder) }
    }
}

impl JudgeRuntime for FakeJudge {
    fn judge(&mut self, request: &JudgeRequest) -> Result<JudgeVerdict, ServiceError> {
        self.calls.borrow_mut().push(request.clone());
        (self.responder)(request)
    }
}

type PluginResponder = Box<dyn FnMut(&PluginNodeRequest) -> Result<PluginNodeResult, ServiceError>>;

struct FakePlugin {
    calls: Rc<RefCell<Vec<PluginNodeRequest>>>,
    responder: PluginResponder,
}

impl FakePlugin {
    fn new<F>(responder: F) -> Self
    where
        F: FnMut(&PluginNodeRequest) -> Result<PluginNodeResult, ServiceError> + 'static,
    {
        Self { calls: Rc::new(RefCell::new(Vec::new())), responder: Box::new(responder) }
    }

    fn calls(&self) -> Vec<PluginNodeRequest> {
        self.calls.borrow().clone()
    }
}

impl PluginRuntime for FakePlugin {
    fn invoke(&mut self, request: &PluginNodeRequest) -> Result<PluginNodeResult, ServiceError> {
        self.calls.borrow_mut().push(request.clone());
        (self.responder)(request)
    }
}

fn completed(text: &str) -> Result<AgentTurnOutcome, ServiceError> {
    Ok(AgentTurnOutcome::Completed { output: FlowValue::text(text) })
}

// ---------------------------------------------------------------------------
// 图构造小工具
// ---------------------------------------------------------------------------

fn node_agent(id: &str, name: &str, conversation: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::agent(conversation))
}

fn node_dispatch(id: &str, name: &str, targets: &[&str]) -> FlowNode {
    FlowNode::new(id, name, NodeKind::dispatch(targets.iter().copied()))
}

fn node_merge(id: &str, name: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::merge())
}

fn node_judge(id: &str, name: &str, condition: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::judge(condition))
}

fn node_loader(id: &str, name: &str, config: LoaderConfig) -> FlowNode {
    FlowNode::new(id, name, NodeKind::loader(config))
}

fn node_plugin(id: &str, name: &str, type_id: &str, params: serde_json::Value) -> FlowNode {
    FlowNode::new(id, name, NodeKind::plugin(type_id, params))
}

fn link(id: &str, from_node: &str, from_port: &str, to_node: &str, to_port: &str) -> FlowEdge {
    FlowEdge::new(id, PortRef::new(from_node, from_port), PortRef::new(to_node, to_port))
}

fn base_leader_roles_graph() -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_agent("role1", "研究员", "conv-role-1"),
        node_agent("role2", "写作者", "conv-role-2"),
        node_dispatch("dispatch", "分发", &["研究员", "写作者"]),
        node_merge("merge", "汇合"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "dispatch", "input"),
        link("e2", "dispatch", "研究员", "role1", "input"),
        link("e3", "dispatch", "写作者", "role2", "input"),
        link("e4", "role1", "output", "merge", "input"),
        link("e5", "role2", "output", "merge", "input"),
        link("e6", "merge", "output", "leader", "input"),
    ];
    doc.set_leader("leader");
    doc
}

fn setup_engine(
    doc: &WorkflowDocument,
    agent: &mut FakeAgent,
    judge: &mut FakeJudge,
    plugin: &mut FakePlugin,
) -> (SharedRepo, TestClock, Engine, RunId) {
    setup_engine_with_registry(doc, NodeTypeRegistry::builtin(), agent, judge, plugin)
}

fn setup_engine_with_registry(
    doc: &WorkflowDocument,
    registry: NodeTypeRegistry,
    _agent: &mut FakeAgent,
    _judge: &mut FakeJudge,
    _plugin: &mut FakePlugin,
) -> (SharedRepo, TestClock, Engine, RunId) {
    let repo = SharedRepo::default();
    let mut repo_writer = repo.clone();
    repo_writer.save_graph("ws", 0, doc).unwrap();
    let clock = TestClock::new(1_000);
    let engine = Engine::with_node_types(Box::new(repo.clone()), Box::new(clock.clone()), registry);
    let run_id = RunId::from("run-1");
    (repo, clock, engine, run_id)
}

fn start(engine: &mut Engine, run_id: &RunId) -> RunProjection {
    engine.start(StartRequest::new(run_id.clone(), "ws", "按计划开始")).unwrap()
}

fn claim_agent(engine: &mut Engine, run_id: &RunId) -> AgentTurnRequest {
    match engine.claim_next_action(run_id).unwrap().expect("应当有排队动作") {
        EngineAction::Agent(request) => request,
        other => panic!("期望 Agent 动作，实际为 {other:?}"),
    }
}

fn claim_judge(engine: &mut Engine, run_id: &RunId) -> JudgeRequest {
    match engine.claim_next_action(run_id).unwrap().expect("应当有排队动作") {
        EngineAction::Judge(request) => request,
        other => panic!("期望 Judge 动作，实际为 {other:?}"),
    }
}

fn claim_plugin(engine: &mut Engine, run_id: &RunId) -> PluginNodeRequest {
    match engine.claim_next_action(run_id).unwrap().expect("应当有排队动作") {
        EngineAction::Plugin(request) => request,
        other => panic!("期望 Plugin 动作，实际为 {other:?}"),
    }
}

fn node_status(projection: &RunProjection, node_id: &str) -> NodeRunStatus {
    projection.nodes.iter().find(|node| node.node_id == NodeId::from(node_id)).expect("节点存在").status
}

fn node_detail(projection: &RunProjection, node_id: &str) -> String {
    projection
        .nodes
        .iter()
        .find(|node| node.node_id == NodeId::from(node_id))
        .and_then(|node| node.detail.clone())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 1. 首领 + 两角色、两轮分发后完成
// ---------------------------------------------------------------------------

#[test]
fn leader_two_roles_two_rounds_then_final_answer_completes() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    let projection = start(&mut engine, &run_id);
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Running);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Idle);
    assert!(agent.calls().is_empty(), "start 只准备首领动作，不直接调用 runtime");

    // 第一轮：首领 claim 后先触发未知目标/重复填槽错误，再补齐两个目标。
    let req1 = claim_agent(&mut engine, &run_id);
    assert_eq!(req1.node_id, NodeId::from("leader"));
    assert_eq!(req1.dispatch_tools.len(), 1);
    assert_eq!(req1.dispatch_tools[0].targets, vec!["研究员".to_string(), "写作者".to_string()]);
    assert!(req1.hidden_context.is_empty());

    let unknown = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req1.attempt_id.clone(),
            "dispatch",
            "不存在",
            "x",
        ))
        .unwrap_err();
    assert!(unknown.iter().any(|error| error.code() == "invalid_input"));
    assert!(repo.checkpoint_count(&run_id) >= 1);

    let ack1 = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req1.attempt_id.clone(),
            "dispatch",
            "研究员",
            "请研究主题 A",
        ))
        .unwrap();
    assert_eq!(ack1.remaining_targets, vec!["写作者".to_string()]);
    assert!(!ack1.complete);
    let duplicate = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req1.attempt_id.clone(),
            "dispatch",
            "研究员",
            "重复填槽",
        ))
        .unwrap_err();
    assert!(duplicate.iter().any(|error| error.code() == "conflict"));
    assert!(agent.calls().is_empty(), "草稿阶段不能调用任何角色");

    let ack2 = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req1.attempt_id.clone(),
            "dispatch",
            "写作者",
            "请写作主题 B",
        ))
        .unwrap();
    assert!(ack2.complete);
    assert!(agent.calls().is_empty(), "回合尚未结束，不能提前交付目标提示词");

    let out1 = agent.execute_turn(&req1).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &req1.attempt_id, Ok(out1)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 2, "两个角色应各自收到一条一次性提示词");
    assert_eq!(projection.rounds.len(), 1);
    assert_eq!(projection.rounds[0].ordinal, 1);
    assert_eq!(projection.rounds[0].status, RoundStatus::Running);
    assert_eq!(node_status(&projection, "dispatch"), NodeRunStatus::Completed);

    // 第一轮两个角色
    let role1_round1 = claim_agent(&mut engine, &run_id);
    assert_eq!(role1_round1.node_id, NodeId::from("role1"));
    assert_eq!(role1_round1.input, Some(AgentInput::DispatchPrompt { prompt: "请研究主题 A".to_string() }));
    let role1_round1_attempt = role1_round1.attempt_id.clone();
    let out = agent.execute_turn(&role1_round1).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1_round1_attempt, Ok(out)).unwrap();

    let role2_round1 = claim_agent(&mut engine, &run_id);
    assert_eq!(role2_round1.node_id, NodeId::from("role2"));
    assert_eq!(role2_round1.input, Some(AgentInput::DispatchPrompt { prompt: "请写作主题 B".to_string() }));
    let role2_round1_attempt = role2_round1.attempt_id.clone();
    let out = agent.execute_turn(&role2_round1).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role2_round1_attempt, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1, "Merge 完成后应触发首领处理第一轮结果");
    assert_eq!(projection.rounds[0].status, RoundStatus::Completed);

    // 第二轮：首领收到带来源的 FlowBatch，再次分发两个角色。
    let req2 = claim_agent(&mut engine, &run_id);
    assert_eq!(req2.node_id, NodeId::from("leader"));
    let Some(AgentInput::Batch { batch }) = req2.input.clone() else {
        panic!("第二轮首领输入应为 FlowBatch，实际 {:?}", req2.input);
    };
    assert_eq!(batch.entries.len(), 2);
    assert_eq!(batch.entries[0].source_node_name, "研究员");
    assert_eq!(batch.entries[1].source_node_name, "写作者");
    assert_eq!(batch.entries[0].value.text, "reply-from-role1");
    assert_eq!(batch.entries[1].value.text, "reply-from-role2");

    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req2.attempt_id.clone(),
            "dispatch",
            "写作者",
            "第二轮写作者提示词",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req2.attempt_id.clone(),
            "dispatch",
            "研究员",
            "第二轮研究员提示词",
        ))
        .unwrap();
    let out2 = agent.execute_turn(&req2).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &req2.attempt_id, Ok(out2)).unwrap();
    assert_eq!(projection.rounds.len(), 2);
    assert_eq!(projection.run.round, 2);
    assert_eq!(projection.queued_actions, 2);

    let role1_round2 = claim_agent(&mut engine, &run_id);
    assert_eq!(
        role1_round2.input,
        Some(AgentInput::DispatchPrompt { prompt: "第二轮研究员提示词".to_string() })
    );
    let out = agent.execute_turn(&role1_round2).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1_round2.attempt_id, Ok(out)).unwrap();
    let role2_round2 = claim_agent(&mut engine, &run_id);
    assert_eq!(
        role2_round2.input,
        Some(AgentInput::DispatchPrompt { prompt: "第二轮写作者提示词".to_string() })
    );
    let out = agent.execute_turn(&role2_round2).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role2_round2.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.queued_actions, 1);

    // 首领不再分发，给最终答复 -> Completed。
    let req3 = claim_agent(&mut engine, &run_id);
    let out3 = agent.execute_turn(&req3).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &req3.attempt_id, Ok(out3)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("reply-from-leader"));
    assert_eq!(projection.run.round, 2);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(projection.in_flight_actions, 0);
    assert_eq!(agent.call_count(), 7, "首领 3 次 + 两名角色各 2 次");
    assert_eq!(projection.rounds.len(), 2);
    assert!(projection.rounds.iter().all(|round| round.status == RoundStatus::Completed));
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Completed);

    // 检查点种类覆盖：Loader 无、但 AgentTurn/Dispatch/PromptDelivery/Merge 都有。
    let kinds: Vec<CheckpointKind> =
        repo.checkpoints(&run_id).iter().map(|checkpoint| checkpoint.kind).collect();
    assert!(kinds.contains(&CheckpointKind::AgentTurn));
    assert!(kinds.contains(&CheckpointKind::Dispatch));
    assert!(kinds.contains(&CheckpointKind::PromptDelivery));
    assert!(kinds.contains(&CheckpointKind::Merge));
    // 重复回调不能增加调用或改变完成态。
    let calls_before = agent.call_count();
    let projection =
        engine.deliver_agent_outcome(&run_id, &req3.attempt_id, completed("重复最终答复")).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), calls_before);
    let options = engine.claim_next_action(&run_id).unwrap();
    assert!(options.is_none());
}

// ---------------------------------------------------------------------------
// 2. 无 Dispatch：普通输出广播并等待已触发分支
// ---------------------------------------------------------------------------

fn no_dispatch_broadcast_graph() -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_agent("role_a", "甲", "conv-a"),
        node_agent("role_b", "乙", "conv-b"),
        node_merge("merge", "汇合"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "role_a", "input"),
        link("e2", "leader", "output", "role_b", "input"),
        link("e3", "role_a", "output", "merge", "input"),
        link("e4", "role_b", "output", "merge", "input"),
        link("e5", "merge", "output", "leader", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn leader_without_dispatch_broadcasts_output_then_completes_after_branches() {
    let doc = no_dispatch_broadcast_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_request = claim_agent(&mut engine, &run_id);
    assert!(leader_request.dispatch_tools.is_empty(), "无 Dispatch 节点时不暴露分发工具");
    assert_eq!(leader_request.input, Some(AgentInput::StartInstruction { text: "按计划开始".to_string() }));

    let out = agent.execute_turn(&leader_request).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_request.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running, "已触发分支未解析完不能提前完成");
    assert_eq!(projection.queued_actions, 2, "首领普通输出应广播给两条出边的两个下游");
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("reply-from-leader"));
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);

    let req_a = claim_agent(&mut engine, &run_id);
    assert_eq!(req_a.node_id, NodeId::from("role_a"));
    assert_eq!(
        req_a.input,
        Some(AgentInput::Value { value: FlowValue::text("reply-from-leader") }),
        "广播给下游的是首领输出值"
    );
    let out_a = agent.execute_turn(&req_a).unwrap();
    engine.deliver_agent_outcome(&run_id, &req_a.attempt_id, Ok(out_a)).unwrap();

    let req_b = claim_agent(&mut engine, &run_id);
    assert_eq!(req_b.node_id, NodeId::from("role_b"));
    assert_eq!(req_b.input, Some(AgentInput::Value { value: FlowValue::text("reply-from-leader") }));
    let out_b = agent.execute_turn(&req_b).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &req_b.attempt_id, Ok(out_b)).unwrap();

    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("reply-from-leader"));
    assert_eq!(projection.rounds.len(), 0, "无 Dispatch 时没有分发轮次");
    assert_eq!(agent.call_count(), 3, "首领 + 两个下游各一次");
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Completed);
    let merge_results: Vec<String> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::Merge)
        .map(|checkpoint| checkpoint.payload["detail"]["entries"].as_u64().unwrap_or(0).to_string())
        .collect();
    assert_eq!(merge_results, vec!["2".to_string()]);
}

// ---------------------------------------------------------------------------
// 3. Dispatch 漏发 -> Interrupted + 保留草稿；Continue 只发继续并可补齐
// ---------------------------------------------------------------------------

#[test]
fn dispatch_missing_target_interrupts_and_continue_preserves_draft() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let req1 = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            req1.attempt_id.clone(),
            "dispatch",
            "研究员",
            "第一轮研究任务",
        ))
        .unwrap();
    let out1 = agent.execute_turn(&req1).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &req1.attempt_id, Ok(out1)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(projection.queued_actions, 0, "缺发时不得向任何目标发送");
    assert!(projection.rounds.is_empty());
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Interrupted);
    assert!(node_detail(&projection, "leader").contains("未填齐"));
    let detail = projection.run.reason.clone().unwrap_or_default();
    assert!(detail.contains("仍缺发") || detail.contains("未填齐"), "reason={detail}");
    assert_eq!(agent.call_count(), 1);
    let checkpoints = repo.checkpoints(&run_id);
    assert!(checkpoints.iter().any(|checkpoint| {
        checkpoint.kind == CheckpointKind::AgentTurn && checkpoint.payload["phase"] == "dispatch_incomplete"
    }));
    // 已填的草稿在状态快照中仍可取回。
    let last = checkpoints.last().unwrap();
    let state = &last.payload["state"];
    let draft = &state["nodes"]["leader"]["instances"][""]["drafts"]["dispatch"];
    assert_eq!(draft["slots"][0]["target"], "研究员");
    assert_eq!(draft["slots"][0]["prompt"], "第一轮研究任务");

    // Continue：同一对话收到“继续”；重复 Continue 不增加动作。
    let projection = engine.continue_run(&run_id).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1);
    let projection = engine.continue_run(&run_id).unwrap();
    assert_eq!(projection.queued_actions, 1, "重复 Continue 必须幂等");
    assert_eq!(agent.call_count(), 1, "Continue 本身不直接调用 runtime");

    let continued = claim_agent(&mut engine, &run_id);
    assert_eq!(continued.node_id, NodeId::from("leader"));
    assert!(continued.continue_interrupted);
    assert!(continued.input.is_none(), "继续回合不重发原启动说明");
    assert_eq!(continued.conversation_id, ConversationId::from("conv-leader"));
    assert_eq!(continued.dispatch_tools.len(), 1);
    assert_eq!(continued.attempt_id == req1.attempt_id, false);

    // 已填过“研究员”必须仍被判重；补齐“写作者”后完成本轮。
    let duplicate = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            continued.attempt_id.clone(),
            "dispatch",
            "研究员",
            "不应覆盖旧草稿",
        ))
        .unwrap_err();
    assert!(duplicate.iter().any(|error| error.code() == "conflict"));
    let missing = engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            continued.attempt_id.clone(),
            "dispatch",
            "写作者",
            "第一轮写作任务",
        ))
        .unwrap();
    assert!(missing.complete);
    let out2 = agent.execute_turn(&continued).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &continued.attempt_id, Ok(out2)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.rounds.len(), 1);
    assert_eq!(projection.queued_actions, 2);
    assert_eq!(agent.call_count(), 2, "首领被中断后多一次继续回合，目标角色尚未被调用");

    let prompt_deliveries: Vec<_> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::PromptDelivery)
        .collect();
    assert!(prompt_deliveries.iter().any(|checkpoint| {
        checkpoint.payload["phase"] == "continue_interrupted"
            && checkpoint.payload["detail"]["continue_message"] == "继续"
            && checkpoint.payload["detail"]["previous_attempt_id"] == req1.attempt_id.to_string()
    }));

    // 正常收尾：两个角色返回 -> Merge -> 首领最终答复。
    let role1 = claim_agent(&mut engine, &run_id);
    assert_eq!(role1.input, Some(AgentInput::DispatchPrompt { prompt: "第一轮研究任务".to_string() }));
    let out = agent.execute_turn(&role1).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1.attempt_id, Ok(out)).unwrap();
    let role2 = claim_agent(&mut engine, &run_id);
    assert_eq!(role2.input, Some(AgentInput::DispatchPrompt { prompt: "第一轮写作任务".to_string() }));
    let out = agent.execute_turn(&role2).unwrap();
    engine.deliver_agent_outcome(&run_id, &role2.attempt_id, Ok(out)).unwrap();
    let final_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&final_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &final_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 5, "首领 3 次（含一次继续）+ 两名角色各 1 次");
}

// ---------------------------------------------------------------------------
// 4. Pause 安全点 / Stop / 再次运行新 Run
// ---------------------------------------------------------------------------

#[test]
fn pause_stops_new_work_but_accepts_inflight_turn_then_continue_resumes_once() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);

    let paused = engine.pause(&run_id).unwrap();
    assert_eq!(paused.run.status, RunStatus::Running, "已发起首领回合未结束时还没有到安全点");
    assert!(
        paused.run.reason.as_deref().unwrap_or_default().contains("暂停请求"),
        "reason={:?}",
        paused.run.reason
    );
    assert!(engine.claim_next_action(&run_id).unwrap().is_none(), "暂停请求后不再签发新动作");
    let paused_again = engine.pause(&run_id).unwrap();
    assert_eq!(paused_again.run.status, RunStatus::Running);
    assert_eq!(paused_again.run.reason, paused.run.reason, "重复暂停请求幂等");

    // 已发起的首领回合并未因暂停被丢弃：仍可收结果、填草稿、落检查点，但不启动下游。
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "暂停期间填的提示词",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "暂停期间第二提示词",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(
        projection.run.status,
        RunStatus::Paused,
        "在途首领回合结束并检查点后到达安全点，才切换为 Paused"
    );
    assert_eq!(projection.run.reason.as_deref(), Some("用户暂停"));
    assert_eq!(projection.queued_actions, 0, "暂停时不得把新轮次目标动作暴露给调度");
    assert!(projection.rounds.is_empty(), "暂停安全点前不提交新分发");
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert_eq!(agent.call_count(), 1);

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 2, "继续只提交暂停前已完成回合填齐的分发");
    assert_eq!(resumed.rounds.len(), 1);
    assert_eq!(agent.call_count(), 1, "Continue 不重调已完成的首领");
    assert!(engine.continue_run(&run_id).unwrap().queued_actions == 2, "重复 Continue 不新增动作");

    let role1 = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&role1).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1.attempt_id, Ok(out)).unwrap();
    let role2 = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&role2).unwrap();
    engine.deliver_agent_outcome(&run_id, &role2.attempt_id, Ok(out)).unwrap();
    let final_req = claim_agent(&mut engine, &run_id);
    assert_eq!(final_req.attempt_id == leader_req.attempt_id, false);
    let out = agent.execute_turn(&final_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &final_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 4, "首领 2 次 + 两名角色各 1 次");

    // Completed 之后继续应明确拒绝，不再调度。
    let err = engine.continue_run(&run_id).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(repo.stored_run(&run_id).unwrap().status, RunStatus::Completed);
}

#[test]
fn stop_is_terminal_ignores_late_callbacks_and_allows_new_run_afterwards() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);
    clock.advance(10);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let stopped = engine.stop(&run_id).unwrap();
    assert_eq!(stopped.run.status, RunStatus::Stopped);
    assert!(stopped.run.finished_at.is_some());
    assert_eq!(stopped.run.reason.as_deref(), Some("用户停止"));
    assert_eq!(stopped.queued_actions, 0, "终态投影过滤排队动作");
    assert_eq!(stopped.in_flight_actions, 0, "终态投影过滤在途动作");
    assert!(stopped.waiting_interactions.is_empty());
    assert_eq!(node_status(&stopped, "leader"), NodeRunStatus::Interrupted, "停止后未完成节点不再显示运行中");
    assert!(node_detail(&stopped, "leader").contains("用户停止"));
    assert!(engine.claim_next_action(&run_id).unwrap().is_none());
    assert_eq!(engine.stop(&run_id).unwrap().run.status, RunStatus::Stopped, "重复停止幂等");
    let err = engine.continue_run(&run_id).unwrap_err();
    assert_eq!(err.code(), "invalid_input");

    // 迟到回调被忽略，不改变终态、不再产生下游。
    let projection =
        engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, completed("迟到的答案")).unwrap();
    assert_eq!(projection.run.status, RunStatus::Stopped);
    assert!(projection.final_answer.is_none());
    assert_eq!(projection.queued_actions, 0);

    // 停止后同一地图可启动新 Run；活跃期间第二条 Start 被 repository 唯一约束拒绝。
    let repo2 = repo.clone();
    let new_run = RunId::from("run-2");
    let projection = engine.start(StartRequest::new(new_run.clone(), "ws", "重新开始")).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(repo2.stored_run(&run_id).unwrap().status, RunStatus::Stopped);
    let conflict = engine.start(StartRequest::new("run-3", "ws", "不应并行")).unwrap_err();
    assert_eq!(conflict.code(), "conflict");
}

// ---------------------------------------------------------------------------
// 5. 断点继续：只对被中断对话发“继续”，已完成对话调用次数不增
// ---------------------------------------------------------------------------

#[test]
fn continue_after_role_interrupted_only_sends_continue_to_that_conversation() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "研究任务",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "写作任务",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    // 研究员正常完成（已完成对话，后续不得再被调用）。
    let role1_req = claim_agent(&mut engine, &run_id);
    let role1_attempt = role1_req.attempt_id.clone();
    let out = agent.execute_turn(&role1_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1_attempt, Ok(out)).unwrap();

    // 写作者回合中断：保留已完成状态，Run 进入 Interrupted。
    let role2_req = claim_agent(&mut engine, &run_id);
    let role2_old_attempt = role2_req.attempt_id.clone();
    let _ignored = agent.execute_turn(&role2_req); // fake 记录第一次调用
    let interrupted = AgentTurnOutcome::Interrupted { reason: "连接中断".to_string() };
    let projection = engine.deliver_agent_outcome(&run_id, &role2_old_attempt, Ok(interrupted)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Interrupted);
    assert_eq!(agent.call_count(), 3, "首领 1 + 研究员 1 + 写作者首次 1");
    clock.advance(5);
    let checkpoints_before_continue = repo.checkpoint_count(&run_id);

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1, "只为被中断的写作者准备继续回合");
    assert_eq!(agent.call_count(), 3, "Continue 本身不调用任何 runtime");
    assert_eq!(
        resumed.nodes.iter().find(|n| n.node_id == NodeId::from("role1")).map(|n| n.status),
        Some(NodeRunStatus::Completed)
    );
    let repeated = engine.continue_run(&run_id).unwrap();
    assert_eq!(repeated.queued_actions, 1, "重复 Continue 幂等");
    assert_eq!(agent.call_count(), 3);

    let continuation = claim_agent(&mut engine, &run_id);
    assert_eq!(continuation.node_id, NodeId::from("role2"));
    assert!(continuation.continue_interrupted);
    assert!(continuation.input.is_none(), "继续回合不得重发原提示词");
    assert_eq!(continuation.conversation_id, ConversationId::from("conv-role-2"));
    assert_eq!(continuation.round_id, role2_req.round_id);
    assert_eq!(continuation.attempt_id == role2_old_attempt, false);
    // 继续消息本身不进入 input，而是由 continue_interrupted 语义交给网关发用户消息“继续”。
    let continue_checkpoint = repo
        .checkpoints(&run_id)
        .into_iter()
        .find(|checkpoint| checkpoint.payload["phase"] == "continue_interrupted")
        .expect("应有继续检查点");
    assert_eq!(continue_checkpoint.payload["detail"]["continue_message"], "继续");
    assert_eq!(continue_checkpoint.payload["detail"]["previous_attempt_id"], role2_old_attempt.to_string());
    assert_eq!(continue_checkpoint.payload["detail"]["conversation_id"], "conv-role-2");
    assert!(repo.checkpoint_count(&run_id) > checkpoints_before_continue);

    let out = agent.execute_turn(&continuation).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1, "写作者继续完成后经 Merge 唤醒首领");

    let leader_second = claim_agent(&mut engine, &run_id);
    assert_eq!(leader_second.node_id, NodeId::from("leader"));
    assert!(!leader_second.continue_interrupted, "已完成的首领不是继续回合，而是收到汇合批值");
    let Some(AgentInput::Batch { batch }) = leader_second.input.clone() else {
        panic!("首领第二轮应收到 FlowBatch");
    };
    assert_eq!(batch.entries.len(), 2);
    let out = agent.execute_turn(&leader_second).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_second.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);

    // 调用次数：首领 2 次、研究员恰好 1 次、写作者恰好 2 次（一次中断 + 一次继续）。
    let calls = agent.calls();
    assert_eq!(calls.len(), 5);
    let researcher_calls = calls.iter().filter(|request| request.node_id == NodeId::from("role1")).count();
    assert_eq!(researcher_calls, 1);
    let writer_calls: Vec<&AgentTurnRequest> =
        calls.iter().filter(|request| request.node_id == NodeId::from("role2")).collect();
    assert_eq!(writer_calls.len(), 2);
    assert!(!writer_calls[0].continue_interrupted);
    assert!(writer_calls[1].continue_interrupted);
    assert_eq!(writer_calls[1].attempt_id, continuation.attempt_id);
    assert_eq!(writer_calls[1].conversation_id, writer_calls[0].conversation_id);
    assert_eq!(
        calls.iter().filter(|request| request.continue_interrupted).count(),
        1,
        "全流程只对写作者发一次继续"
    );
}

// ---------------------------------------------------------------------------
// 6. Judge：yes/no 单出口、另一口 Skipped；无效最多重试一次，绝不默认 no
// ---------------------------------------------------------------------------

fn judge_branch_graph() -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_judge("judge", "判断", "内容是否合格？"),
        node_agent("yes_role", "合格分支", "conv-yes"),
        node_agent("no_role", "不合格分支", "conv-no"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "judge", "input"),
        link("e2", "judge", "yes", "yes_role", "input"),
        link("e3", "judge", "no", "no_role", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn judge_yes_and_no_route_only_one_port_to_original_value_and_skip_other() {
    for (verdict, chosen, other) in
        [(JudgeVerdictValue::Yes, "yes_role", "no_role"), (JudgeVerdictValue::No, "no_role", "yes_role")]
    {
        let doc = judge_branch_graph();
        let original = FlowValue::text("待判断内容").with_json(serde_json::json!({"score": 1}));
        let leader_value = original.clone();
        let mut agent = FakeAgent::new(move |request| {
            if request.node_id == NodeId::from("leader") {
                Ok(AgentTurnOutcome::Completed { output: leader_value.clone() })
            } else {
                completed("分支完成")
            }
        });
        let expected_verdict = verdict;
        let mut judge = FakeJudge::new(move |request| {
            assert!(matches!(request.input, FlowSignal::Value(_)), "Judge 输入应为原值信号");
            Ok(JudgeVerdict::new(expected_verdict, "理由说明"))
        });
        let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
        let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

        start(&mut engine, &run_id);
        let leader_req = claim_agent(&mut engine, &run_id);
        let out = agent.execute_turn(&leader_req).unwrap();
        let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
        assert_eq!(projection.run.status, RunStatus::Running);
        assert_eq!(projection.queued_actions, 1, "应只排队 Judge，未选分支不能运行");

        let judge_request = claim_judge(&mut engine, &run_id);
        assert_eq!(judge_request.condition, "内容是否合格？");
        assert!(judge_request.model_ref.is_none());
        assert_eq!(judge_request.input, FlowSignal::Value(original.clone()));
        let verdict_value = match verdict {
            JudgeVerdictValue::Yes => "yes",
            JudgeVerdictValue::No => "no",
        };
        let projection = engine
            .deliver_judge_outcome(
                &run_id,
                &judge_request.attempt_id,
                Ok(JudgeVerdict::new(verdict, "理由说明")),
            )
            .unwrap();
        assert_eq!(projection.run.status, RunStatus::Running);
        assert_eq!(projection.queued_actions, 1, "只有选中出口的下游被触发");
        assert_eq!(node_status(&projection, chosen), NodeRunStatus::Running);
        assert_eq!(node_status(&projection, other), NodeRunStatus::Skipped, "另一出口应收到 Skipped");
        assert_eq!(agent.call_count(), 1, "未选分支不得调用 AgentRuntime");

        let chosen_req = claim_agent(&mut engine, &run_id);
        assert_eq!(chosen_req.node_id, NodeId::from(chosen));
        assert_eq!(
            chosen_req.input,
            Some(AgentInput::Value { value: original.clone() }),
            "选中出口收到的是原值副本（含 json）"
        );
        let out = agent.execute_turn(&chosen_req).unwrap();
        let projection = engine.deliver_agent_outcome(&run_id, &chosen_req.attempt_id, Ok(out)).unwrap();
        assert_eq!(projection.run.status, RunStatus::Completed);
        assert_eq!(node_status(&projection, chosen), NodeRunStatus::Completed);
        assert_eq!(node_status(&projection, other), NodeRunStatus::Skipped);
        assert_eq!(agent.call_count(), 2, "首领 + 选中分支");
        let judge_cp = repo
            .checkpoints(&run_id)
            .into_iter()
            .find(|checkpoint| {
                checkpoint.kind == CheckpointKind::Judge && checkpoint.payload["phase"] == "completed"
            })
            .expect("应有 Judge 完成检查点");
        assert_eq!(judge_cp.payload["detail"]["verdict"], verdict_value);
        assert_eq!(judge_cp.payload["detail"]["reason"], "理由说明");
    }
}

#[test]
fn judge_invalid_result_retries_once_then_succeeds_without_defaulting_to_no() {
    let doc = judge_branch_graph();
    let mut agent = FakeAgent::new(|_| completed("分支完成"));
    let judge_attempts = Rc::new(Cell::new(0usize));
    let attempts_for_fake = judge_attempts.clone();
    let mut judge = FakeJudge::new(move |_| {
        let call = attempts_for_fake.get();
        attempts_for_fake.set(call + 1);
        if call == 0 {
            Err(ServiceError::invalid_input("判断结果不是合法 JSON"))
        } else {
            Ok(JudgeVerdict::new(JudgeVerdictValue::No, "第二次输出有效"))
        }
    });
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    let first_judge = claim_judge(&mut engine, &run_id);
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &first_judge.attempt_id,
            Err(ServiceError::invalid_input("不是 JSON")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running, "无效一次只是重试，不是失败，也不能默认 no");
    assert_eq!(projection.queued_actions, 1, "应排队一次重试");
    assert_eq!(node_status(&projection, "judge"), NodeRunStatus::Running);
    assert_eq!(projection.queued_actions, 1);
    assert_ne!(projection.run.status, RunStatus::Completed, "无效一次不能直接结束或选分支");

    let second_judge = claim_judge(&mut engine, &run_id);
    assert_eq!(second_judge.node_id, first_judge.node_id);
    assert_eq!(second_judge.condition, first_judge.condition);
    assert_eq!(second_judge.input, first_judge.input, "重试仍是同一原值");
    assert_ne!(second_judge.attempt_id, first_judge.attempt_id);

    // 手动重试中 fake 的调用次数会随 execute 增加；这里直接把第二次结果交给引擎。
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &second_judge.attempt_id,
            Ok(JudgeVerdict::new(JudgeVerdictValue::No, "第二次输出有效")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(node_status(&projection, "no_role"), NodeRunStatus::Running);
    assert_eq!(node_status(&projection, "yes_role"), NodeRunStatus::Skipped);
    assert_eq!(agent.call_count(), 1, "尚未调用任何角色");

    let no_req = claim_agent(&mut engine, &run_id);
    assert_eq!(no_req.node_id, NodeId::from("no_role"));
    let out = agent.execute_turn(&no_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &no_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    let judge_phases: Vec<String> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::Judge)
        .filter_map(|checkpoint| checkpoint.payload["phase"].as_str().map(str::to_string))
        .collect();
    assert!(judge_phases.contains(&"invalid_try".to_string()), "phases={judge_phases:?}");
    assert!(judge_phases.contains(&"completed".to_string()), "phases={judge_phases:?}");
}

#[test]
fn judge_two_invalid_results_interrupt_run_not_default_no_and_continue_rejudges() {
    let doc = judge_branch_graph();
    let mut agent = FakeAgent::new(|_| completed("分支完成"));
    let judge_attempts = Rc::new(Cell::new(0usize));
    let attempts_for_fake = judge_attempts.clone();
    let mut judge = FakeJudge::new(move |_| {
        let call = attempts_for_fake.get();
        attempts_for_fake.set(call + 1);
        if call < 2 {
            Err(ServiceError::invalid_input(format!("无效输出 #{}", call + 1)))
        } else {
            Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "继续后的有效输出"))
        }
    });
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    let first_judge = claim_judge(&mut engine, &run_id);
    let _ = judge.judge(&first_judge); // fake 记录第 1 次真实调用（返回无效）
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &first_judge.attempt_id,
            Err(ServiceError::invalid_input("第一次无效")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);

    let second_judge = claim_judge(&mut engine, &run_id);
    let _ = judge.judge(&second_judge); // 第 2 次真实调用（仍无效）
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &second_judge.attempt_id,
            Err(ServiceError::invalid_input("第二次仍无效")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "judge"), NodeRunStatus::Failed);
    assert_eq!(node_status(&projection, "no_role"), NodeRunStatus::Idle, "绝不默认 no 触发分支");
    assert_eq!(node_status(&projection, "yes_role"), NodeRunStatus::Idle);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(agent.call_count(), 1, "只有首领被调用，判断无效不静默分支");

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1, "Continue 从持久化输入重算判定步骤");
    assert_eq!(agent.call_count(), 1);
    let third_judge = claim_judge(&mut engine, &run_id);
    assert_eq!(third_judge.input, first_judge.input);
    assert_eq!(third_judge.condition, first_judge.condition);
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &third_judge.attempt_id,
            Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "继续后的有效输出")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(node_status(&projection, "yes_role"), NodeRunStatus::Running);
    assert_eq!(node_status(&projection, "no_role"), NodeRunStatus::Skipped);
    let yes_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&yes_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &yes_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(judge_attempts.get(), 2, "重试后的失败留待 Continue，继续后由 fake 第 3 次给有效值");
    let judge_cps = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::Judge)
        .count();
    assert!(judge_cps >= 3, "queued/invalid/failed 等 Judge 生命周期检查点都存在");
}

// ---------------------------------------------------------------------------
// 7. Plugin：失败可继续，重试复用同一 attempt 幂等键
// ---------------------------------------------------------------------------

fn plugin_descriptor(type_id: &str, outputs: &[&str]) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        type_id: NodeTypeId::from(type_id),
        name: "测试插件".to_string(),
        description: "测试用插件节点".to_string(),
        category: NodeCategory::Plugin,
        inputs: vec![PortDescriptor::new("input", PortDataType::Flow)],
        outputs: outputs.iter().map(|port| PortDescriptor::new(*port, PortDataType::Flow)).collect(),
        params_schema: serde_json::json!({"type": "object"}),
        bypassable: false,
    }
}

fn plugin_graph(type_id: &str) -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_plugin("plugin", "转换插件", type_id, serde_json::json!({"suffix": "!"})),
        node_agent("role", "使用结果", "conv-role"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "plugin", "input"),
        link("e2", "plugin", "output", "role", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn plugin_failure_interrupts_and_continue_reuses_same_attempt_idempotency_key() {
    let registry = {
        let mut registry = NodeTypeRegistry::builtin();
        registry.register(plugin_descriptor("demo.upper", &["output"])).unwrap();
        registry
    };
    let doc = plugin_graph("demo.upper");
    let mut agent = FakeAgent::new(|request| {
        if request.node_id == NodeId::from("leader") {
            completed("交给插件的内容")
        } else {
            completed("消费了插件输出")
        }
    });
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let plugin_should_fail = Rc::new(Cell::new(true));
    let failure_flag = plugin_should_fail.clone();
    let mut plugin = FakePlugin::new(move |request| {
        if failure_flag.replace(false) {
            Err(ServiceError::unavailable("模拟插件进程超时"))
        } else {
            let mut text = request
                .inputs
                .iter()
                .flat_map(|input| input.values.iter())
                .filter_map(|signal| signal.as_value().map(|value| value.text.clone()))
                .collect::<Vec<_>>()
                .join("");
            text.push('!');
            Ok(PluginNodeResult {
                outputs: vec![PluginPortOutput {
                    port: "output".to_string(),
                    signal: FlowSignal::Value(FlowValue::text(text)),
                }],
            })
        }
    });
    let (repo, _clock, mut engine, run_id) =
        setup_engine_with_registry(&doc, registry, &mut agent, &mut judge, &mut plugin);
    assert_eq!(agent.call_count(), 0);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1);

    let first_plugin_req = claim_plugin(&mut engine, &run_id);
    assert_eq!(first_plugin_req.type_id, NodeTypeId::from("demo.upper"));
    assert_eq!(first_plugin_req.params, serde_json::json!({"suffix": "!"}));
    assert_eq!(first_plugin_req.inputs.len(), 1);
    assert_eq!(first_plugin_req.inputs[0].port, "input");
    assert_eq!(first_plugin_req.inputs[0].values, vec![FlowSignal::Value(FlowValue::text("交给插件的内容"))]);
    let first_attempt = first_plugin_req.attempt_id.clone();
    // 第一次真实调用返回错误。
    let failure = plugin.invoke(&first_plugin_req);
    let projection = engine.deliver_plugin_outcome(&run_id, &first_attempt, failure).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "plugin"), NodeRunStatus::Failed);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(agent.call_count(), 1, "插件失败不得调用下游角色");

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1);
    let repeated = engine.continue_run(&run_id).unwrap();
    assert_eq!(repeated.queued_actions, 1, "重复 Continue 不重复排队插件");
    let second_plugin_req = claim_plugin(&mut engine, &run_id);
    assert_eq!(second_plugin_req.attempt_id, first_attempt, "重试必须复用稳定 attempt 幂等键");
    assert_eq!(second_plugin_req.inputs, first_plugin_req.inputs);
    let result = plugin.invoke(&second_plugin_req).unwrap();
    assert_eq!(result.outputs.len(), 1);
    let projection =
        engine.deliver_plugin_outcome(&run_id, &second_plugin_req.attempt_id, Ok(result)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(node_status(&projection, "plugin"), NodeRunStatus::Completed);
    assert_eq!(projection.queued_actions, 1, "插件成功后才触发下游 Agent");

    let role_req = claim_agent(&mut engine, &run_id);
    assert_eq!(
        role_req.input,
        Some(AgentInput::Value { value: FlowValue::text("交给插件的内容!") }),
        "下游收到插件声明的输出端口值"
    );
    let out = agent.execute_turn(&role_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(plugin.calls().len(), 2, "fake 只记录两次真实调用，attempt_id 相同");
    assert_eq!(plugin.calls()[0].attempt_id, first_attempt);
    assert_eq!(plugin.calls()[1].attempt_id, first_attempt);
    // 已完成的插件结果重复交付是 no-op，不重调 runtime、不重复下游。
    let duplicate = engine
        .deliver_plugin_outcome(&run_id, &second_plugin_req.attempt_id, Ok(PluginNodeResult::default()))
        .unwrap();
    assert_eq!(duplicate.run.status, RunStatus::Completed);
    assert_eq!(plugin.calls().len(), 2);
    assert_eq!(duplicate.queued_actions, 0);
    let plugin_cps = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::PluginResult)
        .collect::<Vec<_>>();
    assert!(plugin_cps.iter().any(|checkpoint| checkpoint.payload["phase"] == "failed"));
    assert!(plugin_cps.iter().any(|checkpoint| checkpoint.payload["phase"] == "completed"));
}

// ---------------------------------------------------------------------------
// 8. Loader：边序注入、隐藏上下文、文件每次激活重新读取、失败可继续
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FakeFileReader {
    content: Rc<RefCell<String>>,
    reads: Rc<RefCell<Vec<String>>>,
    fail_next: Rc<Cell<bool>>,
}

impl FakeFileReader {
    fn new(content: &str) -> Self {
        Self {
            content: Rc::new(RefCell::new(content.to_string())),
            reads: Rc::new(RefCell::new(Vec::new())),
            fail_next: Rc::new(Cell::new(false)),
        }
    }

    fn set_content(&self, content: &str) {
        *self.content.borrow_mut() = content.to_string();
    }

    fn set_fail_next(&self, fail: bool) {
        self.fail_next.set(fail);
    }

    fn read_count(&self) -> usize {
        self.reads.borrow().len()
    }
}

impl LoaderFileReader for FakeFileReader {
    fn read_utf8(&self, path: &std::path::Path) -> Result<String, ServiceError> {
        self.reads.borrow_mut().push(path.display().to_string());
        if self.fail_next.replace(false) {
            Err(ServiceError::invalid_input(format!(
                "读取 Loader 文件 \"{}\" 失败：模拟 IO 错误",
                path.display()
            )))
        } else {
            Ok(self.content.borrow().clone())
        }
    }
}

fn loader_graph() -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_agent("role", "角色", "conv-role"),
        node_dispatch("dispatch", "分发", &["角色"]),
        node_merge("merge", "汇合"),
        node_loader("lp", "提示词", LoaderConfig::prompt("系统提示词第一段")),
        node_loader("lf", "文件", LoaderConfig::file("notes.md")),
        node_loader("ls", "技能", LoaderConfig::skill("skill.demo")),
        node_loader("lm", "MCP", LoaderConfig::mcp("mcp.demo")),
    ];
    // 故意让 context 边按固定顺序靠前，验证按边序（而不是节点顺序）注入。
    doc.edges = vec![
        link("ctx1", "lp", "context", "leader", "context"),
        link("ctx2", "lf", "context", "leader", "context"),
        link("ctx3", "ls", "context", "leader", "context"),
        link("ctx4", "lm", "context", "leader", "context"),
        link("e1", "leader", "output", "dispatch", "input"),
        link("e2", "dispatch", "角色", "role", "input"),
        link("e3", "role", "output", "merge", "input"),
        link("e4", "merge", "output", "leader", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn loaders_inject_in_edge_order_as_hidden_context_and_reread_file_each_activation() {
    let doc = loader_graph();
    let mut agent = FakeAgent::new(|request| {
        if request.node_id == NodeId::from("leader") {
            completed("首领回合")
        } else {
            completed("角色回合")
        }
    });
    let repo = SharedRepo::default();
    repo.clone().save_graph("ws", 0, &doc).unwrap();
    let clock = TestClock::new(1_000);
    let reader = FakeFileReader::new("文件版本一");
    let engine = Engine::new(Box::new(repo.clone()), Box::new(clock.clone()))
        .with_file_reader(Box::new(reader.clone()));
    let run_id = RunId::from("run-loader");
    let mut engine = engine;
    let started = engine
        .start(StartRequest::new(run_id.clone(), "ws", "按计划开始").with_workspace_root("/workspace"))
        .unwrap();
    assert_eq!(started.run.status, RunStatus::Running);
    assert_eq!(reader.read_count(), 1, "首领首次激活前读取一次文件");
    assert_eq!(node_status(&started, "lp"), NodeRunStatus::Completed);
    assert_eq!(node_status(&started, "lf"), NodeRunStatus::Completed);

    let leader_req1 = claim_agent(&mut engine, &run_id);
    assert_eq!(leader_req1.input, Some(AgentInput::StartInstruction { text: "按计划开始".to_string() }));
    let contributions = &leader_req1.hidden_context;
    assert_eq!(contributions.len(), 4);
    assert_eq!(
        contributions[0],
        ContextContribution::Prompt {
            loader_node_id: NodeId::from("lp"),
            text: "系统提示词第一段".to_string()
        }
    );
    assert!(matches!(&contributions[1], ContextContribution::File { loader_node_id, path, text }
        if loader_node_id == &NodeId::from("lf") && !path.is_empty() && text == "文件版本一"));
    assert_eq!(
        contributions[2],
        ContextContribution::Skill { loader_node_id: NodeId::from("ls"), skill_id: "skill.demo".to_string() }
    );
    assert_eq!(
        contributions[3],
        ContextContribution::Mcp { loader_node_id: NodeId::from("lm"), mcp_id: "mcp.demo".to_string() }
    );
    let start_input = leader_req1.input.clone().unwrap();
    assert!(
        matches!(start_input, AgentInput::StartInstruction { .. }),
        "用户输入仍只是启动说明，Loader 不写入用户气泡"
    );

    let loader_cps: Vec<_> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::LoaderContribution)
        .collect();
    assert_eq!(loader_cps.len(), 4, "每个 Loader 贡献都要单独快照");
    assert_eq!(
        loader_cps
            .iter()
            .map(|checkpoint| checkpoint.node_id.clone().unwrap().to_string())
            .collect::<Vec<_>>(),
        vec!["lp", "lf", "ls", "lm"],
        "快照顺序与 context 边序一致"
    );
    assert_eq!(loader_cps[1].payload["detail"]["snapshot_text"], "文件版本一");
    assert_eq!(loader_cps[1].payload["phase"], "loader_contribution");

    // 首领第一轮分发；改动文件内容后，下一轮首领激活必须读到新内容。
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req1.attempt_id.clone(),
            "dispatch",
            "角色",
            "给角色的任务",
        ))
        .unwrap();
    reader.set_content("文件版本二");
    let out = agent.execute_turn(&leader_req1).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req1.attempt_id, Ok(out)).unwrap();
    let role_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role_req.node_id, NodeId::from("role"));
    assert!(role_req.hidden_context.is_empty(), "未连到角色的 Loader 不应注入角色");
    assert_eq!(role_req.input, Some(AgentInput::DispatchPrompt { prompt: "给角色的任务".to_string() }));
    assert_eq!(reader.read_count(), 1, "角色激活不读取只连到首领的 File Loader");
    let out = agent.execute_turn(&role_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &role_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(reader.read_count(), 2, "角色返回、汇合后首领第二次激活重新读取了文件");

    let leader_req2 = claim_agent(&mut engine, &run_id);
    assert!(
        matches!(leader_req2.input, Some(AgentInput::Batch { .. })),
        "第二轮首领收到汇合批值而非 Loader 文本"
    );
    let contributions2 = &leader_req2.hidden_context;
    assert_eq!(contributions2.len(), 4);
    assert_eq!(contributions2[0].loader_node_id(), &NodeId::from("lp"));
    assert_eq!(contributions2[1].loader_node_id(), &NodeId::from("lf"));
    assert_eq!(contributions2[2].loader_node_id(), &NodeId::from("ls"));
    assert_eq!(contributions2[3].loader_node_id(), &NodeId::from("lm"));
    assert!(matches!(&contributions2[1], ContextContribution::File { text, .. } if text == "文件版本二"));
    let latest_cps: Vec<_> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| {
            checkpoint.kind == CheckpointKind::LoaderContribution
                && checkpoint.payload["detail"]["agent_attempt_id"] == leader_req2.attempt_id.to_string()
        })
        .collect();
    assert_eq!(latest_cps.len(), 4);
    assert_eq!(latest_cps[1].payload["detail"]["snapshot_text"], "文件版本二", "快照保留当时全文供回看");

    let out = agent.execute_turn(&leader_req2).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req2.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 3, "首领 2 次 + 角色 1 次");
    // 所有 Loader 快照都不是用户消息：三个 Agent 回合的 input 只包含启动说明/分发提示词/汇合批值。
    let calls = agent.calls();
    assert!(matches!(calls[0].input, Some(AgentInput::StartInstruction { .. })));
    assert!(matches!(calls[1].input, Some(AgentInput::DispatchPrompt { .. })));
    assert!(matches!(calls[2].input, Some(AgentInput::Batch { .. })));
}

#[test]
fn loader_file_failure_interrupts_before_agent_call_and_continue_restarts_from_persisted_input() {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_loader("lf", "文件", LoaderConfig::file("missing.md")),
    ];
    doc.edges = vec![link("ctx", "lf", "context", "leader", "context")];
    doc.set_leader("leader");
    let mut agent = FakeAgent::new(|_| completed("恢复后的答复"));
    let repo = SharedRepo::default();
    repo.clone().save_graph("ws", 0, &doc).unwrap();
    let clock = TestClock::new(2_000);
    let reader = FakeFileReader::new("稍后可读的内容");
    reader.set_fail_next(true);
    let mut engine = Engine::new(Box::new(repo.clone()), Box::new(clock.clone()))
        .with_file_reader(Box::new(reader.clone()));
    let run_id = RunId::from("run-loader-fail");
    let projection = engine
        .start(StartRequest::new(run_id.clone(), "ws", "原始启动说明").with_workspace_root("/workspace"))
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(projection.in_flight_actions, 0);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Failed);
    assert_eq!(node_status(&projection, "lf"), NodeRunStatus::Failed);
    assert!(node_detail(&projection, "leader").contains("Loader 准备失败"));
    assert!(projection.run.reason.as_deref().unwrap_or_default().contains("读取"));
    assert_eq!(agent.call_count(), 0, "Loader 准备失败前绝不能调用 AgentRuntime");
    let phases: Vec<String> = repo
        .checkpoints(&run_id)
        .into_iter()
        .filter(|checkpoint| checkpoint.kind == CheckpointKind::LoaderContribution)
        .filter_map(|checkpoint| checkpoint.payload["phase"].as_str().map(str::to_string))
        .collect();
    assert_eq!(phases, vec!["loader_failed".to_string()]);

    // 文件恢复可读后 Continue：没有对话被调用过，所以应重跑完整激活（不是“继续”回合）。
    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1);
    assert_eq!(agent.call_count(), 0);
    let leader_req = claim_agent(&mut engine, &run_id);
    assert!(!leader_req.continue_interrupted, "从未发起过代理回合的步骤应从持久化输入重算");
    assert_eq!(
        leader_req.input,
        Some(AgentInput::StartInstruction { text: "原始启动说明".to_string() }),
        "重算沿用原启动说明"
    );
    assert_eq!(
        leader_req.hidden_context,
        vec![ContextContribution::File {
            loader_node_id: NodeId::from("lf"),
            path: leader_req
                .hidden_context
                .first()
                .and_then(|contribution| match contribution {
                    ContextContribution::File { path, .. } => Some(path.clone()),
                    _ => None,
                })
                .unwrap(),
            text: "稍后可读的内容".to_string(),
        }]
    );
    let out = agent.execute_turn(&leader_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.run.reason, None);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "lf"), NodeRunStatus::Completed);
    assert_eq!(agent.call_count(), 1);
    assert!(repo.checkpoints(&run_id).iter().any(|checkpoint| {
        checkpoint.kind == CheckpointKind::LoaderContribution
            && checkpoint.payload["phase"] == "loader_contribution"
    }));
}

// ---------------------------------------------------------------------------
// 9. Merge：乱序完成仍按边序、Skipped 不入批、全跳过输出 Skipped、失败入边阻塞
// ---------------------------------------------------------------------------

#[test]
fn merge_preserves_edge_order_when_roles_finish_out_of_order() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| {
        if request.node_id == NodeId::from("role1") {
            completed("研究员结果")
        } else if request.node_id == NodeId::from("role2") {
            completed("写作者结果")
        } else {
            completed("首领最终答复")
        }
    });
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "研究",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "写作",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    // 两个动作都先认领，再故意让写作者（边序靠后）先返回；批值仍必须按计划中的边序：研究员在前。
    let role1 = claim_agent(&mut engine, &run_id);
    assert_eq!(role1.node_id, NodeId::from("role1"));
    let role2 = claim_agent(&mut engine, &run_id);
    assert_eq!(role2.node_id, NodeId::from("role2"));
    let out = agent.execute_turn(&role2).unwrap();
    engine.deliver_agent_outcome(&run_id, &role2.attempt_id, Ok(out)).unwrap();
    let out = agent.execute_turn(&role1).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role1.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.queued_actions, 1);

    let next_leader = claim_agent(&mut engine, &run_id);
    let Some(AgentInput::Batch { batch }) = next_leader.input.clone() else {
        panic!("Merge 输出应为 FlowBatch");
    };
    assert_eq!(
        batch.entries.iter().map(|entry| entry.source_node_name.as_str()).collect::<Vec<_>>(),
        vec!["研究员", "写作者"],
        "来源顺序由汇合输入边顺序决定，不受角色完成先后影响"
    );
    assert_eq!(batch.entries[0].source_port, "output");
    assert_eq!(batch.entries[0].value.text, "研究员结果");
    assert_eq!(batch.entries[1].value.text, "写作者结果");
    assert_eq!(projection.rounds[0].status, RoundStatus::Completed);
}

fn judge_merge_sink_graph() -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_judge("judge", "判断", "是否通过？"),
        node_merge("merge", "汇合"),
        node_agent("sink", "汇总读者", "conv-sink"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "judge", "input"),
        link("e2", "judge", "yes", "merge", "input"),
        link("e3", "judge", "no", "merge", "input"),
        link("e4", "merge", "output", "sink", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn merge_skips_skipped_edge_excludes_it_from_batch_and_outputs_other_value() {
    let doc = judge_merge_sink_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::No, "不通过")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    let judge_req = claim_judge(&mut engine, &run_id);
    let original = judge_req.input.clone();
    let projection = engine
        .deliver_judge_outcome(
            &run_id,
            &judge_req.attempt_id,
            Ok(JudgeVerdict::new(JudgeVerdictValue::No, "不通过")),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Completed);
    assert_eq!(projection.queued_actions, 1, "Merge 输出 Batch 并触发 sink，而不是永久等待 yes 出口");

    let sink_req = claim_agent(&mut engine, &run_id);
    let Some(AgentInput::Batch { batch }) = sink_req.input.clone() else {
        panic!("sink 应收到 Merge 输出的 FlowBatch");
    };
    let FlowSignal::Value(original_value) = original else {
        panic!("judge 输入应为 Value");
    };
    assert_eq!(batch.entries.len(), 1, "Skipped 的 yes 入边不得进入批值");
    assert_eq!(batch.entries[0].source_port, "no");
    assert_eq!(batch.entries[0].value, original_value);
    let merge_cp = repo
        .checkpoints(&run_id)
        .into_iter()
        .find(|checkpoint| {
            checkpoint.kind == CheckpointKind::Merge && checkpoint.payload["phase"] == "merge_completed"
        })
        .expect("应有 Merge 完成检查点");
    assert_eq!(merge_cp.payload["detail"]["entries"], 1);
    assert_eq!(merge_cp.payload["detail"]["sources"][0]["port"], "no");
    let out = agent.execute_turn(&sink_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &sink_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
}

fn plugin_split_graph(type_id: &str) -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_plugin("plugin", "分叉插件", type_id, serde_json::json!({})),
        node_merge("merge", "汇合"),
        node_agent("sink", "汇总读者", "conv-sink"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "plugin", "input"),
        link("e2", "plugin", "a", "merge", "input"),
        link("e3", "plugin", "b", "merge", "input"),
        link("e4", "merge", "output", "sink", "input"),
    ];
    doc.set_leader("leader");
    doc
}

#[test]
fn merge_all_skipped_outputs_skipped_and_downstream_agent_is_skipped_without_runtime_call() {
    let mut registry = NodeTypeRegistry::builtin();
    registry.register(plugin_descriptor("demo.pair", &["a", "b"])).unwrap();
    let doc = plugin_split_graph("demo.pair");
    let mut agent = FakeAgent::new(|_| completed("不应被调用"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default())); // 未返回任何输出 -> 两边 Skipped
    let (repo, _clock, mut engine, run_id) =
        setup_engine_with_registry(&doc, registry, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    let plugin_req = claim_plugin(&mut engine, &run_id);
    let out = plugin.invoke(&plugin_req).unwrap();
    let projection = engine.deliver_plugin_outcome(&run_id, &plugin_req.attempt_id, Ok(out)).unwrap();

    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(node_status(&projection, "plugin"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Skipped);
    assert_eq!(node_status(&projection, "sink"), NodeRunStatus::Skipped);
    assert_eq!(agent.call_count(), 1, "只有首领被调用；全跳过下游不调用 AgentRuntime");
    assert_eq!(projection.queued_actions, 0);
    let merge_cp = repo
        .checkpoints(&run_id)
        .into_iter()
        .find(|checkpoint| checkpoint.kind == CheckpointKind::Merge)
        .expect("应有 Merge 检查点");
    assert_eq!(merge_cp.payload["phase"], "merge_skipped");
    let plugin_cp = repo
        .checkpoints(&run_id)
        .into_iter()
        .find(|checkpoint| {
            checkpoint.kind == CheckpointKind::PluginResult && checkpoint.payload["phase"] == "completed"
        })
        .expect("应有 Plugin 完成检查点");
    assert_eq!(plugin_cp.payload["detail"]["outputs"]["a"]["kind"], "skipped");
    assert_eq!(plugin_cp.payload["detail"]["outputs"]["b"]["kind"], "skipped");
}

#[test]
fn merge_failure_input_blocks_merge_and_interrupts_run_without_batch_or_downstream_call() {
    let mut registry = NodeTypeRegistry::builtin();
    registry.register(plugin_descriptor("demo.split", &["a", "b"])).unwrap();
    let doc = plugin_split_graph("demo.split");
    let mut agent = FakeAgent::new(|_| completed("不应被调用"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| {
        Ok(PluginNodeResult {
            outputs: vec![
                PluginPortOutput {
                    port: "a".to_string(),
                    signal: FlowSignal::Value(FlowValue::text("好的输入")),
                },
                PluginPortOutput {
                    port: "b".to_string(),
                    signal: FlowSignal::Failure(FlowFailure::new("upstream_failed", "上游节点输出失败")),
                },
            ],
        })
    });
    let (repo, _clock, mut engine, run_id) =
        setup_engine_with_registry(&doc, registry, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    let plugin_req = claim_plugin(&mut engine, &run_id);
    let out = plugin.invoke(&plugin_req).unwrap();
    let projection = engine.deliver_plugin_outcome(&run_id, &plugin_req.attempt_id, Ok(out)).unwrap();

    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Failed, "失败入边使 Merge 阻塞失败");
    assert!(node_detail(&projection, "merge").contains("必需入边失败"));
    assert_eq!(node_status(&projection, "sink"), NodeRunStatus::Idle, "Merge 不输出，下游不执行");
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(agent.call_count(), 1, "只有首领；sink Agent 未被调用");
    assert_ne!(projection.run.status, RunStatus::Completed);
    assert!(projection.run.reason.as_deref().unwrap_or_default().contains("阻塞"));
    let merge_cp = repo
        .checkpoints(&run_id)
        .into_iter()
        .find(|checkpoint| checkpoint.kind == CheckpointKind::Merge)
        .expect("失败也应留 Merge 检查点");
    assert_eq!(merge_cp.payload["phase"], "merge_blocked");
    assert!(
        merge_cp.payload["detail"]["failures"].as_array().is_some_and(|failures| failures
            .iter()
            .any(|failure| failure.as_str() == Some("上游节点输出失败")))
    );
}

// ---------------------------------------------------------------------------
// 10. Bypass 与屏蔽节点（§2.3）
// ---------------------------------------------------------------------------

#[test]
fn disabled_relay_bypasses_passthrough_and_removed_dispatch_merge_judge_do_not_wait_or_output() {
    let mut doc = WorkflowDocument::new();
    let relay = FlowNode::new("relay", "中继", NodeKind::relay()).with_enabled(false);
    let dispatch = FlowNode::new("dispatch", "分发", NodeKind::dispatch(["角色"])).with_enabled(false);
    let merge = FlowNode::new("merge", "汇合", NodeKind::merge()).with_enabled(false);
    let judge = FlowNode::new("judge", "判断", NodeKind::judge("条件")).with_enabled(false);
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        relay,
        node_agent("role", "角色", "conv-role"),
        dispatch,
        merge,
        judge,
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "relay", "input"),
        link("e2", "relay", "output", "role", "input"),
        link("e3", "role", "output", "merge", "input"),
        link("e4", "merge", "output", "leader", "input"),
        link("e5", "leader", "output", "dispatch", "input"),
    ];
    doc.set_leader("leader");
    let mut agent = FakeAgent::new(|_| completed("完成"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    let started = start(&mut engine, &run_id);
    assert_eq!(started.run.status, RunStatus::Running);
    assert_eq!(node_status(&started, "relay"), NodeRunStatus::Bypassed);
    assert_eq!(node_status(&started, "dispatch"), NodeRunStatus::Skipped);
    assert_eq!(node_status(&started, "merge"), NodeRunStatus::Skipped);
    assert_eq!(node_status(&started, "judge"), NodeRunStatus::Skipped);
    assert_eq!(node_status(&started, "role"), NodeRunStatus::Idle);
    assert_eq!(node_status(&started, "leader"), NodeRunStatus::Running);

    let leader_req = claim_agent(&mut engine, &run_id);
    assert!(leader_req.dispatch_tools.is_empty(), "被屏蔽的 Dispatch 绝不能暴露为工具");
    let out = agent.execute_turn(&leader_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1, "旁路后的有效边把首领输出直接送到角色");

    let role_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role_req.node_id, NodeId::from("role"));
    assert_eq!(
        role_req.input,
        Some(AgentInput::Value { value: FlowValue::text("完成") }),
        "Relay 被旁路后上游值原样到达角色，不产生额外输出或等待"
    );
    let out = agent.execute_turn(&role_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed, "角色输出通向被屏蔽 Merge 的边不应阻塞完成");
    assert_eq!(agent.call_count(), 2, "只有首领与角色被调用；屏蔽节点不执行");
    assert_eq!(projection.rounds.len(), 0);
    let kinds: Vec<CheckpointKind> =
        repo.checkpoints(&run_id).iter().map(|checkpoint| checkpoint.kind).collect();
    assert!(!kinds.contains(&CheckpointKind::Merge));
    assert!(!kinds.contains(&CheckpointKind::Judge));
    assert!(!kinds.contains(&CheckpointKind::Dispatch));
}

// ---------------------------------------------------------------------------
// 11. WaitingForUser 只阻塞节点与下游；独立分支继续；用户回答后恢复
// ---------------------------------------------------------------------------

#[test]
fn waiting_for_user_blocks_only_its_node_and_downstream_while_other_branches_continue() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| {
        if request.node_id == NodeId::from("role1") && !request.continue_interrupted {
            Ok(AgentTurnOutcome::WaitingForUser {
                interaction_id: "ask-1".to_string(),
                prompt: "是否允许写入文件？".to_string(),
            })
        } else if request.node_id == NodeId::from("leader") {
            completed("首领回合")
        } else {
            completed(&format!("reply-from-{}", request.node_id))
        }
    });
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "研究任务",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "写作任务",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    // role1 等待审批。
    let role1_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role1_req.node_id, NodeId::from("role1"));
    let role1_attempt = role1_req.attempt_id.clone();
    let waiting = agent.execute_turn(&role1_req).unwrap();
    assert!(matches!(waiting, AgentTurnOutcome::WaitingForUser { .. }));
    let projection = engine.deliver_agent_outcome(&run_id, &role1_attempt, Ok(waiting)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running, "另一独立分支仍可继续，不能把整图停住");
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::WaitingForUser);
    assert_eq!(projection.waiting_interactions.len(), 1);
    assert_eq!(projection.waiting_interactions[0].interaction_id, "ask-1");
    assert_eq!(projection.waiting_interactions[0].prompt, "是否允许写入文件？");
    assert_eq!(projection.queued_actions, 1, "role2 的动作仍可被认领");
    assert_eq!(agent.call_count(), 2, "首领 + role1；role1 尚未完成");
    // 迟到的普通回合结果不能越过 WaitingForUser（必须由用户交互恢复）。
    let late = engine.deliver_agent_outcome(&run_id, &role1_attempt, completed("迟到的完成")).unwrap();
    assert_eq!(late.run.status, RunStatus::Running);
    assert_eq!(late.waiting_interactions.len(), 1, "等待交互不被普通迟到回调解除");
    assert_eq!(agent.call_count(), 2);
    assert_eq!(late.queued_actions, 1);

    // role2 独立完成。
    let role2_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role2_req.node_id, NodeId::from("role2"));
    let out = agent.execute_turn(&role2_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role2_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::WaitingForUser, "只剩等待交互时 Run 投影为等待用户");
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::WaitingForUser);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(projection.final_answer, None);
    assert_eq!(
        node_status(&projection, "merge"),
        NodeRunStatus::WaitingInput,
        "Merge 等 role1 的 Skipped/值，不能提前汇合"
    );
    assert!(!projection.logs.is_empty());

    // 用户回答后的继续结果由网关交付；引擎不再调用 runtime，只解除等待并恢复调度。
    let calls_before_answer = agent.call_count();
    let projection = engine
        .deliver_user_interaction(
            &run_id,
            "ask-1",
            Ok(AgentTurnOutcome::Completed { output: FlowValue::text("已批准，写入完成") }),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(agent.call_count(), calls_before_answer, "引擎不重复调用已等待的 runtime");
    assert!(projection.waiting_interactions.is_empty());
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Completed);
    assert_eq!(projection.queued_actions, 1, "Merge 收齐两个角色后唤醒首领");

    let leader_next = claim_agent(&mut engine, &run_id);
    let Some(AgentInput::Batch { batch }) = leader_next.input.clone() else {
        panic!("首领应收到两角色批值");
    };
    assert_eq!(batch.entries[0].value.text, "已批准，写入完成");
    assert_eq!(batch.entries[1].value.text, "reply-from-role2");
    let out = agent.execute_turn(&leader_next).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_next.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 4, "首领 2 + role1 1 + role2 1");

    // 重复回答/过期 interaction_id 无副作用。
    let duplicate = engine
        .deliver_user_interaction(
            &run_id,
            "ask-1",
            Ok(AgentTurnOutcome::Completed { output: FlowValue::text("重复回答") }),
        )
        .unwrap();
    assert_eq!(duplicate.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 4);
    assert_eq!(duplicate.queued_actions, 0);
    assert!(
        agent.calls().iter().all(|request| !request.continue_interrupted),
        "等待用户不等于回合中断，绝不能用继续语义"
    );
}

// ---------------------------------------------------------------------------
// 12. 轮次上限：默认 32、可配置、安全点暂停并显示原因、不静默截断
// ---------------------------------------------------------------------------

#[test]
fn round_cap_pauses_at_safe_point_with_reason_and_does_not_deliver_extra_round() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    let started =
        engine.start(StartRequest::new(run_id.clone(), "ws", "按计划开始").with_max_rounds(1)).unwrap();
    assert_eq!(started.run.max_rounds, 1);
    // 默认值单独验证。
    let default_doc = base_leader_roles_graph();
    let repo_default = SharedRepo::default();
    repo_default.clone().save_graph("ws-default", 0, &default_doc).unwrap();
    let mut default_engine = Engine::new(Box::new(repo_default.clone()), Box::new(TestClock::new(1)));
    let default_projection =
        default_engine.start(StartRequest::new("run-default", "ws-default", "默认上限")).unwrap();
    assert_eq!(default_projection.run.max_rounds, 32);

    // 第一轮正常分发并完成。
    let leader1 = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader1.attempt_id.clone(),
            "dispatch",
            "研究员",
            "r1",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader1.attempt_id.clone(),
            "dispatch",
            "写作者",
            "w1",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader1).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader1.attempt_id, Ok(out)).unwrap();
    for _ in 0..2 {
        let role = claim_agent(&mut engine, &run_id);
        let out = agent.execute_turn(&role).unwrap();
        engine.deliver_agent_outcome(&run_id, &role.attempt_id, Ok(out)).unwrap();
    }
    let leader2 = claim_agent(&mut engine, &run_id);
    assert_eq!(leader2.node_id, NodeId::from("leader"));

    // 首领尝试开启第二轮：填齐了工具草稿，但超过上限 -> 安全点暂停，不向任何目标发送。
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader2.attempt_id.clone(),
            "dispatch",
            "研究员",
            "r2",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader2.attempt_id.clone(),
            "dispatch",
            "写作者",
            "w2",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader2).unwrap();
    let calls_after_round1 = agent.call_count();
    assert_eq!(calls_after_round1, 4, "第一轮首领 + 两角色 + 尝试第二轮的首领");
    let projection = engine.deliver_agent_outcome(&run_id, &leader2.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Paused);
    let reason = projection.run.reason.clone().unwrap_or_default();
    assert!(reason.contains("最大轮次上限"), "reason={reason}");
    assert!(reason.contains('1'), "原因应包含上限值，reason={reason}");
    assert_eq!(projection.rounds.len(), 1, "不得创建/投递第 2 轮");
    assert_eq!(projection.queued_actions, 0, "不得静默截断成空轮次，也不得排队角色动作");
    assert_eq!(agent.call_count(), calls_after_round1, "不得调用任何角色尝试第 2 轮");
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert!(
        node_detail(&projection, "leader").contains("上限")
            || node_detail(&projection, "leader").contains("暂停")
    );
    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Paused, "上限未调整时继续仍停在安全点，不会偷偷多跑一轮");
    assert!(resumed.run.reason.as_deref().unwrap_or_default().contains("最大轮次上限"));
    assert_eq!(resumed.rounds.len(), 1);
    assert_eq!(resumed.queued_actions, 0);
    assert_eq!(agent.call_count(), calls_after_round1);
}

#[test]
fn final_answer_after_last_allowed_round_still_completes_at_limit() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);
    engine.start(StartRequest::new(run_id.clone(), "ws", "按计划开始").with_max_rounds(1)).unwrap();
    let leader1 = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader1.attempt_id.clone(),
            "dispatch",
            "研究员",
            "r1",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader1.attempt_id.clone(),
            "dispatch",
            "写作者",
            "w1",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader1).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader1.attempt_id, Ok(out)).unwrap();
    for _ in 0..2 {
        let role = claim_agent(&mut engine, &run_id);
        let out = agent.execute_turn(&role).unwrap();
        engine.deliver_agent_outcome(&run_id, &role.attempt_id, Ok(out)).unwrap();
    }
    // 第 1 轮已到上限；首领不再分发而是给最终答复，这是收尾而不是新一轮。
    let final_req = claim_agent(&mut engine, &run_id);
    assert!(final_req.input.is_some());
    let out = agent.execute_turn(&final_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &final_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.rounds.len(), 1);
    assert!(projection.final_answer.is_some());
    assert_eq!(agent.call_count(), 4, "首领 2 次（分发 + 收尾）+ 两角色各 1 次");
}

// ---------------------------------------------------------------------------
// 13. 应用重启恢复：未结束 Run 可继续；不自动重跑；中断对话收到继续
// ---------------------------------------------------------------------------

#[test]
fn restart_marks_inflight_run_interrupted_and_continue_sends_one_continuation() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-after-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, clock, mut old_engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    // 启动并认领首领回合后模拟应用崩溃（丢弃 Engine；repository 是唯一持久状态）。
    start(&mut old_engine, &run_id);
    let crashed_leader_req = claim_agent(&mut old_engine, &run_id);
    let crashed_attempt = crashed_leader_req.attempt_id.clone();
    drop(old_engine);

    let mut engine = Engine::new(Box::new(repo.clone()), Box::new(clock.clone()));
    let before = engine.projection(&run_id).unwrap();
    assert_eq!(before.run.status, RunStatus::Running);
    assert_eq!(before.in_flight_actions, 1);

    // 重新打开后必须由调用方显式恢复，且不会自动签发动作。
    let recovered = engine.recover_after_restart(&run_id).unwrap();
    assert_eq!(recovered.run.status, RunStatus::Interrupted);
    assert!(recovered.run.reason.as_deref().unwrap_or_default().contains("上次关闭"));
    assert!(engine.claim_next_action(&run_id).unwrap().is_none(), "未点继续前绝不后台自动执行");
    assert_eq!(agent.call_count(), 0, "恢复不得直接调用 runtime");
    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1, "只为中断的代理准备一个继续动作");
    let repeated = engine.continue_run(&run_id).unwrap();
    assert_eq!(repeated.queued_actions, 1, "重复 Continue 不增加继续动作");
    let projection = engine.projection(&run_id).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);

    let continuation = claim_agent(&mut engine, &run_id);
    assert!(continuation.continue_interrupted);
    assert!(continuation.input.is_none());
    assert_eq!(continuation.node_id, NodeId::from("leader"));
    assert_eq!(continuation.conversation_id, crashed_leader_req.conversation_id);
    assert_eq!(continuation.dispatch_tools.len(), 1, "继续回合仍需保留分发工具");
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            continuation.attempt_id.clone(),
            "dispatch",
            "研究员",
            "重启后研究",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            continuation.attempt_id.clone(),
            "dispatch",
            "写作者",
            "重启后写作",
        ))
        .unwrap();
    let out = agent.execute_turn(&continuation).unwrap();
    engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
    let role1 = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&role1).unwrap();
    engine.deliver_agent_outcome(&run_id, &role1.attempt_id, Ok(out)).unwrap();
    let role2 = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&role2).unwrap();
    engine.deliver_agent_outcome(&run_id, &role2.attempt_id, Ok(out)).unwrap();
    let final_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&final_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &final_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    let calls = agent.calls();
    assert_eq!(calls.len(), 4, "首领继续 1 + 两角色各 1 + 首领最终 1；崩溃前动作未真正执行，不算调用");
    assert!(calls[0].continue_interrupted);
    assert_ne!(calls[0].attempt_id, crashed_attempt);
    assert_eq!(calls.iter().filter(|request| request.continue_interrupted).count(), 1);
    assert!(repo.checkpoints(&run_id).iter().any(|checkpoint| {
        checkpoint.payload["phase"] == "continue_interrupted"
            && checkpoint.payload["detail"]["continue_message"] == "继续"
    }));
}

// ---------------------------------------------------------------------------
// 14. FlowDriver 同步驱动器与注入的 runtime trait 对象
// ---------------------------------------------------------------------------

#[test]
fn flow_driver_injects_runtime_ports_and_runs_no_dispatch_graph_to_completion() {
    let doc = no_dispatch_broadcast_graph();
    let repo = SharedRepo::default();
    repo.clone().save_graph("ws", 0, &doc).unwrap();
    let clock = TestClock::new(5_000);
    let engine = Engine::new(Box::new(repo.clone()), Box::new(clock));
    let log = Rc::new(RefCell::new(Vec::new()));
    let agent = FakeAgent::with_log(log.clone(), |request| completed(&format!("driver-{}", request.node_id)));
    let judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let mut driver = FlowDriver::new(engine, Box::new(agent), Box::new(judge), Box::new(plugin));
    let run_id = RunId::from("run-driver");
    let projection = driver.start(StartRequest::new(run_id.clone(), "ws", "由驱动器执行")).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(log.borrow().len(), 3, "首领 + 两个普通下游都被 Driver 通过 AgentRuntime 调用");
    assert_eq!(log.borrow()[0].node_id, NodeId::from("leader"));
    assert!(log.borrow()[0].dispatch_tools.is_empty());
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("driver-leader"));
    // 驱动器在静止后再次 drain 不得重复调用。
    let again = driver.drain(&run_id).unwrap();
    assert_eq!(again.run.status, RunStatus::Completed);
    assert_eq!(log.borrow().len(), 3);
}

// ---------------------------------------------------------------------------
// 15. 代理运行时错误、Start 校验/幂等、无在途暂停立即生效
// ---------------------------------------------------------------------------

#[test]
fn agent_runtime_error_interrupts_and_continue_is_continuation_not_retry_of_prompt() {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![node_agent("leader", "首领", "conv-leader")];
    doc.set_leader("leader");
    let mut agent = FakeAgent::new(|_| completed("恢复后的最终答复"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    assert_eq!(
        engine.projection_for_workspace("ws").unwrap().unwrap().run.id,
        run_id,
        "活跃 Run 可通过工作区查询"
    );
    let first = claim_agent(&mut engine, &run_id);
    let first_attempt = first.attempt_id.clone();
    let projection = engine
        .deliver_agent_outcome(&run_id, &first_attempt, Err(ServiceError::unavailable("模拟桥接层故障")))
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Interrupted);
    assert!(node_detail(&projection, "leader").contains("模拟桥接层故障"));
    assert!(projection.run.reason.as_deref().unwrap_or_default().contains("模拟桥接层故障"));
    assert_eq!(agent.call_count(), 0);
    let old_attempt = projection
        .attempts
        .iter()
        .find(|attempt| attempt.attempt_id == first_attempt)
        .expect("首次尝试应被记录");
    assert_eq!(old_attempt.status, NodeRunStatus::Interrupted);

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1);
    let continuation = claim_agent(&mut engine, &run_id);
    assert!(continuation.continue_interrupted, "错误中断的代理对话也应收到“继续”而非重发任务");
    assert!(continuation.input.is_none());
    assert_eq!(continuation.conversation_id, first.conversation_id);
    assert_ne!(continuation.attempt_id, first_attempt);
    let out = agent.execute_turn(&continuation).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("恢复后的最终答复"));
    assert_eq!(agent.call_count(), 1, "只真正执行了继续回合，原启动输入从未重发");
    assert!(agent.calls()[0].continue_interrupted);
    assert!(engine.projection_for_workspace("ws").unwrap().is_none(), "终态后不再占用工作区活跃 Run");
    assert_eq!(repo.stored_run(&run_id).unwrap().status, RunStatus::Completed);
}

#[test]
fn start_validates_graph_rejects_zero_rounds_and_is_idempotent_for_same_run_id() {
    let repo = SharedRepo::default();
    let clock = TestClock::new(1_000);
    let mut engine = Engine::new(Box::new(repo.clone()), Box::new(clock));

    // 1) 没有地图。
    let missing = engine.start(StartRequest::new("run-none", "ws-empty", "启动")).unwrap_err();
    assert_eq!(missing.code(), "not_found");
    assert!(repo.stored_run(&RunId::from("run-none")).is_none());

    // 2) 无效图：dispatch 目标不存在；返回中文诊断且不创建 Run。
    let mut bad = WorkflowDocument::new();
    bad.nodes =
        vec![node_agent("leader", "首领", "conv-leader"), node_dispatch("dispatch", "分发", &["幽灵"])];
    bad.edges = vec![link("e1", "leader", "output", "dispatch", "input")];
    bad.set_leader("leader");
    repo.clone().save_graph("ws-bad", 0, &bad).unwrap();
    let invalid = engine.start(StartRequest::new("run-bad", "ws-bad", "启动")).unwrap_err();
    assert_eq!(invalid.code(), "invalid_input");
    assert!(invalid.message().contains("工作流图校验失败"), "message={}", invalid.message());
    assert!(invalid.message().contains("dispatch_target_not_found"));
    assert!(repo.stored_run(&RunId::from("run-bad")).is_none());
    assert!(repo.active_run("ws-bad").unwrap().is_none());

    // 3) 有效图：正常启动；同一 run_id 重复 start 幂等，不新增检查点/动作/调用。
    let good = base_leader_roles_graph();
    repo.clone().save_graph("ws", 0, &good).unwrap();
    let first = engine.start(StartRequest::new("run-idem", "ws", "启动一次")).unwrap();
    let checkpoints_after_first = repo.checkpoint_count(&RunId::from("run-idem"));
    assert!(checkpoints_after_first >= 1);
    assert_eq!(first.queued_actions, 1);
    let again = engine.start(StartRequest::new("run-idem", "ws", "重复启动不应重触发")).unwrap();
    assert_eq!(again.queued_actions, 1);
    assert_eq!(again.run.status, RunStatus::Running);
    assert_eq!(
        repo.checkpoint_count(&RunId::from("run-idem")),
        checkpoints_after_first,
        "幂等 start 不再写检查点"
    );
    let cross_workspace = engine.start(StartRequest::new("run-idem", "ws-bad", "换工作区")).unwrap_err();
    assert_eq!(cross_workspace.code(), "conflict");

    // 4) max_rounds=0 拒绝，不留下任何 Run。
    let zero = engine.start(StartRequest::new("run-zero", "ws", "上限为零").with_max_rounds(0)).unwrap_err();
    assert_eq!(zero.code(), "invalid_input");
    assert!(repo.stored_run(&RunId::from("run-zero")).is_none());
}

#[test]
fn pause_without_inflight_work_is_immediate_and_continue_resumes_queued_action_once() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    // 首领动作尚未被认领（Queued，不构成已发起调用的在途工作）-> 立即 Paused。
    let paused = engine.pause(&run_id).unwrap();
    assert_eq!(paused.run.status, RunStatus::Paused);
    assert_eq!(paused.run.reason.as_deref(), Some("用户暂停"));
    assert_eq!(paused.queued_actions, 1, "已生成的 Queued 动作保留到 Continue");
    assert!(engine.claim_next_action(&run_id).unwrap().is_none());

    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1, "Continue 不复制 Queued 动作");
    assert_eq!(agent.call_count(), 0);
    let leader = claim_agent(&mut engine, &run_id);
    assert_eq!(leader.node_id, NodeId::from("leader"));
    assert!(!leader.continue_interrupted, "未发起的 Queued 回合不是继续回合");
    let out = agent.execute_turn(&leader).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed, "首领唯一回合无分发且无下游 -> 完成");
    assert_eq!(agent.call_count(), 1);
}

#[test]
fn enabled_relay_passes_value_through_unchanged_without_extra_checkpoint_kind() {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        node_agent("leader", "首领", "conv-leader"),
        node_relay_enabled(),
        node_agent("role", "角色", "conv-role"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "relay", "input"),
        link("e2", "relay", "output", "role", "input"),
    ];
    doc.set_leader("leader");
    let original = FlowValue::text("原样透传的值").with_json(serde_json::json!({"k": "v"}));
    let leader_value = original.clone();
    let mut agent = FakeAgent::new(move |request| {
        if request.node_id == NodeId::from("leader") {
            Ok(AgentTurnOutcome::Completed { output: leader_value.clone() })
        } else {
            completed("角色完成")
        }
    });
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(
        node_status(&projection, "relay"),
        NodeRunStatus::Completed,
        "启用的 Relay 在有效图中同步透传"
    );
    assert_eq!(projection.queued_actions, 1, "Relay 透传后触发下游角色");
    let role_req = claim_agent(&mut engine, &run_id);
    assert_eq!(
        role_req.input,
        Some(AgentInput::Value { value: original.clone() }),
        "Relay 不改值、不丢 json 与来源值"
    );
    let out = agent.execute_turn(&role_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(agent.call_count(), 2);
}

fn node_relay_enabled() -> FlowNode {
    FlowNode::new("relay", "中继", NodeKind::relay())
}

#[test]
fn graph_edits_after_start_only_affect_later_runs_not_current_snapshot() {
    let doc = base_leader_roles_graph();
    let repo = SharedRepo::default();
    repo.clone().save_graph("ws", 0, &doc).unwrap();
    let clock = TestClock::new(1_000);
    let mut engine = Engine::new(Box::new(repo.clone()), Box::new(clock));
    let run_id = RunId::from("run-snapshot");
    let started = engine.start(StartRequest::new(run_id.clone(), "ws", "按计划开始")).unwrap();
    let original_snapshot = repo.load_graph("ws").unwrap().unwrap();
    assert!(started.nodes.iter().any(|node| node.node_id == NodeId::from("dispatch")));

    // 编辑地图：换成无 Dispatch 的广播图，revision 递增；只应影响之后的 Run。
    let edited = no_dispatch_broadcast_graph();
    repo.clone().save_graph("ws", 1, &edited).unwrap();
    assert_eq!(repo.load_graph("ws").unwrap().unwrap().revision, 2);

    let still = engine.projection(&run_id).unwrap();
    assert!(
        still.nodes.iter().any(|node| node.node_id == NodeId::from("dispatch")),
        "进行中的 Run 使用启动快照"
    );
    assert_eq!(still.run.snapshot, original_snapshot);
    let leader_req = claim_agent(&mut engine, &run_id);
    assert_eq!(leader_req.dispatch_tools.len(), 1, "仍暴露旧快照里的分发工具");

    // 停止旧 Run 后新 Run 才加载编辑后的地图。
    engine.stop(&run_id).unwrap();
    let new_id = RunId::from("run-after-edit");
    let new_run = engine.start(StartRequest::new(new_id.clone(), "ws", "按新图开始")).unwrap();
    assert!(!new_run.nodes.iter().any(|node| node.node_id == NodeId::from("dispatch")));
    assert_eq!(new_run.run.snapshot, repo.load_graph("ws").unwrap().unwrap());
    let new_req = claim_agent(&mut engine, &new_id);
    assert!(new_req.dispatch_tools.is_empty(), "新 Run 按编辑后的无 Dispatch 图执行");
}

// ---------------------------------------------------------------------------
// 16. 返修回归：Interrupted 期间的迟到完成结果必须保留，Continue 只继续真正中断的节点
// ---------------------------------------------------------------------------

#[test]
fn interrupted_accepts_late_completed_sibling_and_continue_only_recontinues_interrupted_role() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "研究任务",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "写作任务",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    // 两个角色动作都在途后，先让 role1 中断。
    let role1_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role1_req.node_id, NodeId::from("role1"));
    let role2_req = claim_agent(&mut engine, &run_id);
    assert_eq!(role2_req.node_id, NodeId::from("role2"));
    let _ignored = agent.execute_turn(&role1_req); // 记录 role1 第一次调用
    let projection = engine
        .deliver_agent_outcome(
            &run_id,
            &role1_req.attempt_id,
            Ok(AgentTurnOutcome::Interrupted { reason: "role1 断线".to_string() }),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Interrupted);
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Running);
    assert_eq!(projection.in_flight_actions, 1, "role2 仍在途");

    // role2 在 Run 已是 Interrupted 时完成：必须被接受、记录，且不能把 Run 改回 Running。
    let role2_out = agent.execute_turn(&role2_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &role2_req.attempt_id, Ok(role2_out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted, "迟到完成不得自动把 Run 拉回 Running");
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Completed, "在途兄弟完成结果必须被保留");
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Interrupted);
    assert_eq!(projection.queued_actions, 0, "不调用 advance，因此不因迟到结果推进 Merge/首领");
    assert_eq!(projection.in_flight_actions, 0);
    assert_eq!(
        node_status(&projection, "merge"),
        NodeRunStatus::WaitingInput,
        "role2 的迟到结果只累积到 arrivals，Merge 尚未执行，等 Continue 后求值"
    );
    let role2_attempt_state = projection
        .attempts
        .iter()
        .find(|attempt| attempt.attempt_id == role2_req.attempt_id)
        .expect("role2 attempt 记录");
    assert_eq!(role2_attempt_state.status, NodeRunStatus::Completed);
    assert!(repo.checkpoints(&run_id).iter().any(|checkpoint| {
        checkpoint.kind == CheckpointKind::AgentTurn
            && checkpoint.attempt_id.as_ref() == Some(&role2_req.attempt_id)
            && checkpoint.payload["phase"] == "completed"
    }));
    assert_eq!(agent.call_count(), 3, "首领 1 + role1 首次 1 + role2 迟到完成 1");

    // Continue 只为仍中断的 role1 生成继续回合；role2 已完成，绝不重调。
    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1, "只有 role1 应收到继续动作");
    assert_eq!(agent.call_count(), 3, "Continue 不重调 role2 或 leader");
    let continuation = claim_agent(&mut engine, &run_id);
    assert_eq!(continuation.node_id, NodeId::from("role1"));
    assert!(continuation.continue_interrupted);
    assert!(continuation.input.is_none());
    assert_eq!(continuation.conversation_id, role1_req.conversation_id);

    let out = agent.execute_turn(&continuation).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1, "Merge 收齐 role1 继续结果与 role2 迟到完成结果后唤醒首领");
    let leader_final_req = claim_agent(&mut engine, &run_id);
    let Some(AgentInput::Batch { batch }) = leader_final_req.input.clone() else {
        panic!("首领应收到包含两个角色的 FlowBatch");
    };
    assert_eq!(batch.entries.len(), 2);
    assert_eq!(batch.entries[0].source_node_name, "研究员");
    assert_eq!(batch.entries[0].value.text, "reply-from-role1");
    assert_eq!(batch.entries[1].source_node_name, "写作者");
    assert_eq!(batch.entries[1].value.text, "reply-from-role2", "role2 的迟到结果必须进入 Merge");
    let out = agent.execute_turn(&leader_final_req).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_final_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.waiting_interactions.len(), 0);

    let calls = agent.calls();
    assert_eq!(calls.len(), 5, "首领 2 + role1 2 + role2 1");
    let role2_calls = calls.iter().filter(|request| request.node_id == NodeId::from("role2")).count();
    assert_eq!(role2_calls, 1, "已完成对话 role2 的调用次数不得增加");
    let role1_calls: Vec<&AgentTurnRequest> =
        calls.iter().filter(|request| request.node_id == NodeId::from("role1")).collect();
    assert_eq!(role1_calls.len(), 2);
    assert!(role1_calls[1].continue_interrupted);
    assert_eq!(
        calls.iter().filter(|request| request.continue_interrupted).count(),
        1,
        "全流程只有 role1 收到继续"
    );
}

// ---------------------------------------------------------------------------
// 17. 返修回归：失败的 Dispatch 工具调用也算调用过，回合结束必须 dispatch_incomplete
// ---------------------------------------------------------------------------

#[test]
fn failed_dispatch_tool_calls_are_remembered_and_force_dispatch_incomplete_until_filled() {
    for (case_index, (bad_target, bad_prompt)) in
        [("幽灵", "随便一个提示词"), ("研究员", "   ")].into_iter().enumerate()
    {
        let doc = base_leader_roles_graph();
        let mut agent = FakeAgent::new(|request| completed(&format!("reply-from-{}", request.node_id)));
        let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
        let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
        let (repo, _clock, mut engine, _) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);
        let run_id = RunId::from(format!("run-failed-dispatch-{case_index}"));

        start(&mut engine, &run_id);
        let leader_req = claim_agent(&mut engine, &run_id);
        let errors = engine
            .submit_dispatch_call(DispatchCall::new(
                run_id.clone(),
                "leader",
                leader_req.attempt_id.clone(),
                "dispatch",
                bad_target,
                bad_prompt,
            ))
            .unwrap_err();
        assert!(errors.iter().any(|error| error.code() == "invalid_input"), "errors={errors:?}");
        assert!(
            repo.checkpoints(&run_id).iter().any(|checkpoint| {
                checkpoint.kind == CheckpointKind::Dispatch && checkpoint.payload["phase"] == "draft_rejected"
            }),
            "失败调用本身也必须有持久记录"
        );

        // 没有任何成功填槽，首领直接给 Completed：仍必须进入 dispatch_incomplete。
        let out = agent.execute_turn(&leader_req).unwrap();
        let projection = engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
        assert_eq!(
            projection.run.status,
            RunStatus::Interrupted,
            "case={case_index}：失败调用不能被当作没调用过分发"
        );
        assert_eq!(projection.queued_actions, 0);
        assert!(projection.rounds.is_empty());
        assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Interrupted);
        assert!(
            node_detail(&projection, "leader").contains("未填齐")
                || node_detail(&projection, "leader").contains("缺发")
        );
        assert_eq!(agent.call_count(), 1);
        let incomplete = repo
            .checkpoints(&run_id)
            .into_iter()
            .rev()
            .find(|checkpoint| checkpoint.payload["phase"] == "dispatch_incomplete")
            .expect("必须写 dispatch_incomplete 检查点");
        let state = &incomplete.payload["state"];
        let called = state["nodes"]["leader"]["instances"][""]["called_dispatches"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            called.iter().any(|value| value.as_str() == Some("dispatch")),
            "失败调用过的 Dispatch 节点必须在状态中标记为 called；state={state}"
        );
        let draft = &state["nodes"]["leader"]["instances"][""]["drafts"]["dispatch"];
        assert_eq!(draft["slots"].as_array().map(Vec::len), Some(0), "失败调用不得写入槽");

        // Continue 后仍保留调用信号与可纠正草稿，补齐两个目标即可正常提交。
        let resumed = engine.continue_run(&run_id).unwrap();
        assert_eq!(resumed.run.status, RunStatus::Running);
        assert_eq!(resumed.queued_actions, 1);
        let continuation = claim_agent(&mut engine, &run_id);
        assert!(continuation.continue_interrupted);
        assert!(
            continuation
                .dispatch_tools
                .iter()
                .any(|binding| binding.dispatch_node_id == NodeId::from("dispatch"))
        );
        engine
            .submit_dispatch_call(DispatchCall::new(
                run_id.clone(),
                "leader",
                continuation.attempt_id.clone(),
                "dispatch",
                "研究员",
                "补齐研究",
            ))
            .unwrap();
        engine
            .submit_dispatch_call(DispatchCall::new(
                run_id.clone(),
                "leader",
                continuation.attempt_id.clone(),
                "dispatch",
                "写作者",
                "补齐写作",
            ))
            .unwrap();
        let out = agent.execute_turn(&continuation).unwrap();
        let projection = engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
        assert_eq!(projection.run.status, RunStatus::Running);
        assert_eq!(projection.rounds.len(), 1);
        assert_eq!(projection.queued_actions, 2, "补齐后一次性交付两个目标");
        // 正常收尾到 Completed，证明不是永久中断。
        for _ in 0..2 {
            let role = claim_agent(&mut engine, &run_id);
            let out = agent.execute_turn(&role).unwrap();
            engine.deliver_agent_outcome(&run_id, &role.attempt_id, Ok(out)).unwrap();
        }
        let final_req = claim_agent(&mut engine, &run_id);
        let out = agent.execute_turn(&final_req).unwrap();
        let projection = engine.deliver_agent_outcome(&run_id, &final_req.attempt_id, Ok(out)).unwrap();
        assert_eq!(projection.run.status, RunStatus::Completed);
    }
}

// ---------------------------------------------------------------------------
// 18. 返修回归：持久 Failure 阻塞的 Merge / 下游 Agent 在 Continue 时重算并留新记录
// ---------------------------------------------------------------------------

#[test]
fn merge_blocked_by_persistent_failure_recomputes_with_new_attempt_and_record_on_every_continue() {
    let mut registry = NodeTypeRegistry::builtin();
    registry.register(plugin_descriptor("demo.split", &["a", "b"])).unwrap();
    let doc = plugin_split_graph("demo.split");
    let mut agent = FakeAgent::new(|_| completed("不应被调用"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| {
        Ok(PluginNodeResult {
            outputs: vec![
                PluginPortOutput {
                    port: "a".to_string(),
                    signal: FlowSignal::Value(FlowValue::text("有效但无关的输入")),
                },
                PluginPortOutput {
                    port: "b".to_string(),
                    signal: FlowSignal::Failure(FlowFailure::new("persistent_failure", "上游输出持久失败")),
                },
            ],
        })
    });
    let (repo, _clock, mut engine, run_id) =
        setup_engine_with_registry(&doc, registry, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    let plugin_req = claim_plugin(&mut engine, &run_id);
    let out = plugin.invoke(&plugin_req).unwrap();
    let projection = engine.deliver_plugin_outcome(&run_id, &plugin_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "merge"), NodeRunStatus::Failed);
    assert_eq!(projection.queued_actions, 0);

    let merge_checkpoints = |repo: &SharedRepo| {
        repo.checkpoints(&run_id)
            .into_iter()
            .filter(|checkpoint| checkpoint.kind == CheckpointKind::Merge)
            .collect::<Vec<_>>()
    };
    let first_cps = merge_checkpoints(&repo);
    assert_eq!(first_cps.len(), 1);
    let first_attempt = first_cps[0].attempt_id.clone().expect("Merge 阻塞也应有新 attempt");
    let first_logs = projection.logs.len();
    let merge_attempts = projection
        .attempts
        .iter()
        .filter(|attempt| attempt.node_id == NodeId::from("merge") && attempt.status == NodeRunStatus::Failed)
        .count();
    assert_eq!(merge_attempts, 1);

    // 第一次 Continue：移除被阻塞实例后从持久 arrivals 重新 aggregate；同一 Failure 仍在，
    // 必须生成新 attempt + 新 Merge 检查点 + 新日志，而不是无声零进展。
    let second = engine.continue_run(&run_id).unwrap();
    assert_eq!(second.run.status, RunStatus::Interrupted, "再次阻塞后仍应诚实返回 Interrupted");
    assert!(
        second.run.reason.as_deref().unwrap_or_default().contains("阻塞"),
        "reason={:?}",
        second.run.reason
    );
    assert_eq!(node_status(&second, "merge"), NodeRunStatus::Failed);
    assert_eq!(node_status(&second, "sink"), NodeRunStatus::Idle);
    assert_eq!(second.queued_actions, 0);
    assert_eq!(agent.call_count(), 1, "仍被阻塞，不能调用任何 Agent/下游");
    assert!(second.logs.len() > first_logs, "重算必须追加可解释日志");
    assert!(
        second
            .logs
            .last()
            .is_some_and(|log| log.message.contains("阻塞") || log.message.contains("必需入边失败"))
    );
    let second_cps = merge_checkpoints(&repo);
    assert_eq!(second_cps.len(), 2, "重算必须写新的 Merge 阻塞检查点");
    assert_eq!(second_cps[1].payload["phase"], "merge_blocked");
    let second_attempt = second_cps[1].attempt_id.clone().expect("新 Merge attempt");
    assert_ne!(second_attempt, first_attempt, "重算必须生成新 attempt，不能复用旧键被 repository 去重");
    assert_eq!(
        second
            .attempts
            .iter()
            .filter(
                |attempt| attempt.node_id == NodeId::from("merge") && attempt.status == NodeRunStatus::Failed
            )
            .count(),
        2
    );

    // 第二次 Continue：同样重算并再留新记录（不静默、不假装成功）。
    let third = engine.continue_run(&run_id).unwrap();
    assert_eq!(third.run.status, RunStatus::Interrupted);
    assert_eq!(agent.call_count(), 1);
    let third_cps = merge_checkpoints(&repo);
    assert_eq!(third_cps.len(), 3);
    let third_attempt = third_cps[2].attempt_id.clone().expect("第三次 Merge attempt");
    assert_ne!(third_attempt, second_attempt);
    assert!(third.logs.len() > second.logs.len());
    assert_eq!(plugin.calls().len(), 1, "持久 Failure 来自已完成的 Plugin，不应重调 Plugin");
}

#[test]
fn blocked_downstream_agent_recomputes_with_new_attempt_and_checkpoint_on_continue() {
    let mut registry = NodeTypeRegistry::builtin();
    registry.register(plugin_descriptor("demo.upper", &["output"])).unwrap();
    let doc = plugin_graph("demo.upper");
    let mut agent = FakeAgent::new(|_| completed("不应被调用"));
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| {
        Ok(PluginNodeResult {
            outputs: vec![PluginPortOutput {
                port: "output".to_string(),
                signal: FlowSignal::Failure(FlowFailure::new("persistent_failure", "插件输出持久失败")),
            }],
        })
    });
    let (repo, _clock, mut engine, run_id) =
        setup_engine_with_registry(&doc, registry, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();
    let plugin_req = claim_plugin(&mut engine, &run_id);
    let out = plugin.invoke(&plugin_req).unwrap();
    let projection = engine.deliver_plugin_outcome(&run_id, &plugin_req.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "role"), NodeRunStatus::Failed);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(agent.call_count(), 1, "role 被 Failure 阻塞，不得调用 AgentRuntime");
    assert_eq!(node_detail(&projection, "role").contains("阻塞"), true);
    let blocked_cps = |repo: &SharedRepo| {
        repo.checkpoints(&run_id)
            .into_iter()
            .filter(|checkpoint| {
                checkpoint.kind == CheckpointKind::AgentTurn
                    && checkpoint.payload["phase"] == "blocked_by_input"
            })
            .collect::<Vec<_>>()
    };
    let first_cps = blocked_cps(&repo);
    assert_eq!(first_cps.len(), 1, "下游 Agent 首次阻塞就应有新 attempt + blocked_by_input 检查点");
    let first_attempt = first_cps[0].attempt_id.clone().expect("blocked Agent attempt");
    assert_eq!(first_cps[0].node_id.as_ref().map(|id| id.as_str()), Some("role"));
    let first_logs = projection.logs.len();

    let second = engine.continue_run(&run_id).unwrap();
    assert_eq!(second.run.status, RunStatus::Interrupted);
    assert!(second.run.reason.as_deref().unwrap_or_default().contains("阻塞"));
    assert_eq!(node_status(&second, "role"), NodeRunStatus::Failed);
    assert_eq!(agent.call_count(), 1, "重算仍被同一 Failure 阻塞，不能调用 AgentRuntime");
    assert_eq!(plugin.calls().len(), 1);
    assert_eq!(second.queued_actions, 0);
    assert!(second.logs.len() > first_logs);
    let second_cps = blocked_cps(&repo);
    assert_eq!(second_cps.len(), 2, "Continue 必须追加新的 blocked_by_input 检查点");
    let second_attempt = second_cps[1].attempt_id.clone().expect("新 blocked Agent attempt");
    assert_ne!(second_attempt, first_attempt, "重算生成新 attempt");
    assert_eq!(
        second
            .attempts
            .iter()
            .filter(
                |attempt| attempt.node_id == NodeId::from("role") && attempt.status == NodeRunStatus::Failed
            )
            .count(),
        2
    );
}

// ---------------------------------------------------------------------------
// 19. 返修回归（非阻断顺手修）：Interrupted 时交付用户交互返回 Conflict；等待节点跨 Continue 保留
// ---------------------------------------------------------------------------

#[test]
fn user_interaction_while_interrupted_returns_conflict_and_waiting_node_survives_continue() {
    let doc = base_leader_roles_graph();
    let mut agent = FakeAgent::new(|request| {
        if request.node_id == NodeId::from("role1") && !request.continue_interrupted {
            Ok(AgentTurnOutcome::WaitingForUser {
                interaction_id: "ask-1".to_string(),
                prompt: "请确认是否继续写入".to_string(),
            })
        } else {
            completed(&format!("reply-from-{}", request.node_id))
        }
    });
    let mut judge = FakeJudge::new(|_| Ok(JudgeVerdict::new(JudgeVerdictValue::Yes, "ok")));
    let mut plugin = FakePlugin::new(|_| Ok(PluginNodeResult::default()));
    let (_repo, _clock, mut engine, run_id) = setup_engine(&doc, &mut agent, &mut judge, &mut plugin);

    start(&mut engine, &run_id);
    let leader_req = claim_agent(&mut engine, &run_id);
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "研究员",
            "研究任务",
        ))
        .unwrap();
    engine
        .submit_dispatch_call(DispatchCall::new(
            run_id.clone(),
            "leader",
            leader_req.attempt_id.clone(),
            "dispatch",
            "写作者",
            "写作任务",
        ))
        .unwrap();
    let out = agent.execute_turn(&leader_req).unwrap();
    engine.deliver_agent_outcome(&run_id, &leader_req.attempt_id, Ok(out)).unwrap();

    let role1_req = claim_agent(&mut engine, &run_id);
    let out = agent.execute_turn(&role1_req).unwrap();
    assert!(matches!(out, AgentTurnOutcome::WaitingForUser { .. }));
    engine.deliver_agent_outcome(&run_id, &role1_req.attempt_id, Ok(out)).unwrap();
    let role2_req = claim_agent(&mut engine, &run_id);
    let _ignored = agent.execute_turn(&role2_req); // 记录 role2 首次调用；下面直接交付中断
    let projection = engine
        .deliver_agent_outcome(
            &run_id,
            &role2_req.attempt_id,
            Ok(AgentTurnOutcome::Interrupted { reason: "role2 断线".to_string() }),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::WaitingForUser);
    assert_eq!(projection.waiting_interactions.len(), 1);

    // 等待交互不能越过 Interrupted 被静默接受，也不能静默丢弃：明确返回 Conflict。
    let calls_before = agent.call_count();
    let error = engine
        .deliver_user_interaction(
            &run_id,
            "ask-1",
            Ok(AgentTurnOutcome::Completed { output: FlowValue::text("不应在中断态被接受") }),
        )
        .unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert!(error.message().contains("中断"), "message={}", error.message());
    let still_interrupted = engine.projection(&run_id).unwrap();
    assert_eq!(still_interrupted.run.status, RunStatus::Interrupted);
    assert_eq!(still_interrupted.waiting_interactions.len(), 1, "等待点仍保留，可在恢复后回答");
    assert_eq!(node_status(&still_interrupted, "role1"), NodeRunStatus::WaitingForUser);
    assert_eq!(agent.call_count(), calls_before);

    // Continue 只恢复被中断的 role2；role1 的等待节点跨 Continue 保留，不能发继续。
    let resumed = engine.continue_run(&run_id).unwrap();
    assert_eq!(resumed.run.status, RunStatus::Running);
    assert_eq!(resumed.queued_actions, 1);
    assert_eq!(node_status(&resumed, "role1"), NodeRunStatus::WaitingForUser);
    assert_eq!(resumed.waiting_interactions.len(), 1);
    let continuation = claim_agent(&mut engine, &run_id);
    assert_eq!(continuation.node_id, NodeId::from("role2"));
    assert!(continuation.continue_interrupted);
    let out = agent.execute_turn(&continuation).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &continuation.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::WaitingForUser, "role2 完成但 role1 仍在等待用户");
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::WaitingForUser);

    // 恢复后用户回答被接受，等待节点完成，Merge 才能唤醒首领并收尾。
    let projection = engine
        .deliver_user_interaction(
            &run_id,
            "ask-1",
            Ok(AgentTurnOutcome::Completed { output: FlowValue::text("用户已批准") }),
        )
        .unwrap();
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 1);
    assert!(projection.waiting_interactions.is_empty());
    let leader_final = claim_agent(&mut engine, &run_id);
    let Some(AgentInput::Batch { batch }) = leader_final.input.clone() else {
        panic!("首领应收到两个角色的批值");
    };
    assert_eq!(batch.entries[0].source_node_name, "研究员");
    assert_eq!(batch.entries[0].value.text, "用户已批准");
    assert_eq!(batch.entries[1].source_node_name, "写作者");
    assert_eq!(batch.entries[1].value.text, "reply-from-role2");
    let out = agent.execute_turn(&leader_final).unwrap();
    let projection = engine.deliver_agent_outcome(&run_id, &leader_final.attempt_id, Ok(out)).unwrap();
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert!(
        agent
            .calls()
            .iter()
            .all(|request| !(request.node_id == NodeId::from("role1") && request.continue_interrupted))
    );
}
