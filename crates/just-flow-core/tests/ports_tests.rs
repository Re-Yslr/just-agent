mod common;

use std::collections::{HashMap, VecDeque};

use just_flow_core::*;
use serde_json::json;

#[derive(Default)]
struct MemoryRepository {
    graphs: HashMap<String, WorkflowDocument>,
    runs: HashMap<RunId, Run>,
    checkpoints: Vec<Checkpoint>,
}

impl FlowRepository for MemoryRepository {
    fn load_graph(&self, workspace_id: &str) -> Result<Option<WorkflowDocument>, ServiceError> {
        Ok(self.graphs.get(workspace_id).cloned())
    }

    fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> Result<u64, ServiceError> {
        let current = self.graphs.get(workspace_id).map(|doc| doc.revision).unwrap_or(0);
        if current != expected_revision {
            return Err(ServiceError::conflict(format!(
                "地图 revision 冲突：期望 {expected_revision}，当前 {current}"
            )));
        }
        let new_revision = expected_revision + 1;
        let mut saved = document.clone();
        saved.revision = new_revision;
        self.graphs.insert(workspace_id.to_string(), saved);
        Ok(new_revision)
    }

    fn load_run(&self, run_id: &RunId) -> Result<Option<Run>, ServiceError> {
        Ok(self.runs.get(run_id).cloned())
    }

    fn active_run(&self, workspace_id: &str) -> Result<Option<Run>, ServiceError> {
        Ok(self.runs.values().find(|run| run.workspace_id == workspace_id && run.is_active()).cloned())
    }

    fn create_run(&mut self, run: Run) -> Result<(), ServiceError> {
        if self.active_run(&run.workspace_id)?.is_some() {
            return Err(ServiceError::conflict("该工作区已有活跃 Run"));
        }
        self.runs.insert(run.id.clone(), run);
        Ok(())
    }

    fn save_run(&mut self, run: &Run) -> Result<(), ServiceError> {
        self.runs.insert(run.id.clone(), run.clone());
        Ok(())
    }

    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), ServiceError> {
        if let Some(attempt_id) = &checkpoint.attempt_id {
            let exists = self.checkpoints.iter().any(|existing| {
                existing.run_id == checkpoint.run_id
                    && existing.kind == checkpoint.kind
                    && existing.attempt_id.as_ref() == Some(attempt_id)
            });
            if exists {
                return Ok(());
            }
        }
        self.checkpoints.push(checkpoint);
        Ok(())
    }

    fn load_checkpoints(&self, run_id: &RunId) -> Result<Vec<Checkpoint>, ServiceError> {
        let mut list: Vec<Checkpoint> =
            self.checkpoints.iter().filter(|checkpoint| &checkpoint.run_id == run_id).cloned().collect();
        list.sort_by_key(|checkpoint| checkpoint.sequence);
        Ok(list)
    }
}

#[derive(Default)]
struct FakeAgentRuntime {
    calls: Vec<AgentTurnRequest>,
    outcomes: VecDeque<Result<AgentTurnOutcome, ServiceError>>,
}

impl AgentRuntime for FakeAgentRuntime {
    fn execute_turn(&mut self, request: &AgentTurnRequest) -> Result<AgentTurnOutcome, ServiceError> {
        self.calls.push(request.clone());
        self.outcomes
            .pop_front()
            .unwrap_or_else(|| Ok(AgentTurnOutcome::Completed { output: FlowValue::text("默认完成") }))
    }
}

#[derive(Default)]
struct FakeJudgeRuntime {
    calls: Vec<JudgeRequest>,
    reply: Option<Result<JudgeVerdict, ServiceError>>,
}

impl JudgeRuntime for FakeJudgeRuntime {
    fn judge(&mut self, request: &JudgeRequest) -> Result<JudgeVerdict, ServiceError> {
        self.calls.push(request.clone());
        self.reply.clone().unwrap_or_else(|| {
            parse_judge_result(r#"{"verdict":"yes","reason":"ok"}"#)
                .map_err(|error| ServiceError::internal(error.to_string()))
        })
    }
}

#[derive(Default)]
struct FakePluginRuntime {
    calls: Vec<PluginNodeRequest>,
    cache: HashMap<(RunId, NodeId, AttemptId), PluginNodeResult>,
}

impl PluginRuntime for FakePluginRuntime {
    fn invoke(&mut self, request: &PluginNodeRequest) -> Result<PluginNodeResult, ServiceError> {
        let key = (request.run_id.clone(), request.node_id.clone(), request.attempt_id.clone());
        if let Some(result) = self.cache.get(&key) {
            return Ok(result.clone());
        }
        self.calls.push(request.clone());
        let text =
            request.params.get("text").and_then(|value| value.as_str()).unwrap_or_default().to_uppercase();
        let result = PluginNodeResult {
            outputs: vec![PluginPortOutput {
                port: "output".to_string(),
                signal: FlowSignal::Value(FlowValue::text(text)),
            }],
        };
        self.cache.insert(key, result.clone());
        Ok(result)
    }
}

#[test]
fn trait_objects_are_object_safe_for_dynamic_dispatch() {
    let _flow_repo: Box<dyn FlowRepository> = Box::new(MemoryRepository::default());
    let _agent: Box<dyn AgentRuntime> = Box::new(FakeAgentRuntime::default());
    let _judge: Box<dyn JudgeRuntime> = Box::new(FakeJudgeRuntime::default());
    let _plugin: Box<dyn PluginRuntime> = Box::new(FakePluginRuntime::default());
}

#[test]
fn flow_repository_roundtrips_maps_runs_and_idempotent_checkpoints() {
    let mut repo: Box<dyn FlowRepository> = Box::new(MemoryRepository::default());
    assert!(repo.load_graph("ws-1").unwrap().is_none());

    let document = common::valid_cycle_graph();
    let new_revision = repo.save_graph("ws-1", 0, &document).unwrap();
    assert_eq!(new_revision, 1);
    let mut expected = document.clone();
    expected.revision = 1;
    assert_eq!(repo.load_graph("ws-1").unwrap().unwrap(), expected);

    let conflict = repo.save_graph("ws-1", 0, &document).unwrap_err();
    assert_eq!(conflict.code(), "conflict");
    assert_eq!(repo.save_graph("ws-1", 1, &document).unwrap(), 2);
    assert_eq!(repo.load_graph("ws-1").unwrap().unwrap().revision, 2);

    let run = Run::new("run-1", "ws-1", expected.clone(), 1000);
    repo.create_run(run.clone()).unwrap();
    assert_eq!(repo.active_run("ws-1").unwrap().unwrap().id, RunId::from("run-1"));
    assert_eq!(repo.load_run(&RunId::from("run-1")).unwrap().unwrap(), run);

    let second = Run::new("run-2", "ws-1", expected.clone(), 1001);
    let conflict = repo.create_run(second).unwrap_err();
    assert_eq!(conflict.code(), "conflict");

    let mut finished = run.clone();
    finished.status = RunStatus::Completed;
    finished.finished_at = Some(2000);
    repo.save_run(&finished).unwrap();
    assert!(repo.active_run("ws-1").unwrap().is_none());
    assert_eq!(repo.load_run(&RunId::from("run-1")).unwrap().unwrap().status, RunStatus::Completed);

    let cp1 = Checkpoint::new("run-1", 1, CheckpointKind::AgentTurn, json!({"ok": true}), 1001)
        .with_node("leader")
        .with_round("round-1")
        .with_attempt("attempt-1");
    let cp2 = Checkpoint::new("run-1", 2, CheckpointKind::Dispatch, json!({"targets": ["甲"]}), 1002)
        .with_attempt("attempt-2");
    let cp_other = Checkpoint::new("run-2", 1, CheckpointKind::Merge, json!({}), 1003);

    repo.append_checkpoint(cp1.clone()).unwrap();
    repo.append_checkpoint(cp1.clone()).unwrap();
    repo.append_checkpoint(cp2.clone()).unwrap();
    repo.append_checkpoint(cp_other).unwrap();
    let loaded = repo.load_checkpoints(&RunId::from("run-1")).unwrap();
    assert_eq!(loaded, vec![cp1, cp2]);
}

#[test]
fn agent_runtime_dynamic_dispatch_completed_waiting_and_continue() {
    let mut fake = FakeAgentRuntime::default();
    fake.outcomes.push_back(Ok(AgentTurnOutcome::Completed { output: FlowValue::text("计划完成") }));

    let mut request = AgentTurnRequest::new(
        "run-1",
        "leader",
        "conv-leader",
        "attempt-1",
        AgentInput::StartInstruction { text: "按计划开始".to_string() },
    )
    .with_round_id("round-1");
    request.hidden_context.push(ContextContribution::Prompt {
        loader_node_id: NodeId::from("loader"),
        text: "背景".to_string(),
    });
    request.dispatch_tools.push(DispatchToolBinding {
        dispatch_node_id: NodeId::from("dispatch"),
        tool_name: "flow_dispatch_1".to_string(),
        targets: vec!["研究员".to_string()],
        description: "分发任务".to_string(),
    });
    request.validate().unwrap();
    let outcome = {
        let runtime: &mut dyn AgentRuntime = &mut fake;
        runtime.execute_turn(&request).unwrap()
    };
    assert_eq!(outcome, AgentTurnOutcome::Completed { output: FlowValue::text("计划完成") });
    assert_eq!(fake.calls.len(), 1);
    assert_eq!(fake.calls[0], request);
    assert_eq!(request.hidden_context[0].loader_type(), LoaderType::Prompt);
    assert_eq!(request.dispatch_tools[0].targets, vec!["研究员".to_string()]);

    let waiting = AgentTurnOutcome::WaitingForUser {
        interaction_id: "ask-1".to_string(),
        prompt: "是否允许写入？".to_string(),
    };
    fake.outcomes.push_back(Ok(waiting.clone()));
    let value_request = AgentTurnRequest::new(
        "run-1",
        "role",
        "conv-role",
        "attempt-2",
        AgentInput::Value { value: FlowValue::text("上游结果") },
    );
    let outcome = {
        let runtime: &mut dyn AgentRuntime = &mut fake;
        runtime.execute_turn(&value_request).unwrap()
    };
    assert_eq!(outcome, waiting);

    let continue_request =
        AgentTurnRequest::continue_interrupted("run-1", "leader", "conv-leader", "attempt-3")
            .with_round_id("round-2");
    assert!(continue_request.continue_interrupted);
    assert!(continue_request.input.is_none());
    continue_request.validate().unwrap();
    fake.outcomes.push_back(Ok(AgentTurnOutcome::Interrupted { reason: "用户停止".to_string() }));
    let outcome = {
        let runtime: &mut dyn AgentRuntime = &mut fake;
        runtime.execute_turn(&continue_request).unwrap()
    };
    assert_eq!(outcome, AgentTurnOutcome::Interrupted { reason: "用户停止".to_string() });
    assert!(fake.calls.last().unwrap().continue_interrupted);

    let mut invalid_continue = continue_request.clone();
    invalid_continue.input = Some(AgentInput::Value { value: FlowValue::text("不应重发") });
    assert!(invalid_continue.validate().is_err());
    let mut missing_input = value_request.clone();
    missing_input.input = None;
    assert!(missing_input.validate().is_err());
    let mut missing_conversation = value_request;
    missing_conversation.conversation_id = ConversationId::from("  ");
    assert!(missing_conversation.validate().is_err());
}

#[test]
fn judge_runtime_dynamic_dispatch_and_request_shape() {
    let mut fake = FakeJudgeRuntime::default();
    let request = JudgeRequest {
        run_id: RunId::from("run-1"),
        node_id: NodeId::from("judge"),
        attempt_id: AttemptId::from("attempt-1"),
        round_id: Some(RoundId::from("round-1")),
        condition: "结果是否完整".to_string(),
        model_ref: Some("model.default".to_string()),
        input: FlowSignal::Value(FlowValue::text("待判定内容")),
    };
    let verdict = {
        let runtime: &mut dyn JudgeRuntime = &mut fake;
        runtime.judge(&request).unwrap()
    };
    assert_eq!(verdict, JudgeVerdict::new(JudgeVerdictValue::Yes, "ok"));
    assert_eq!(fake.calls.len(), 1);
    assert_eq!(fake.calls[0].condition, "结果是否完整");
    assert_eq!(fake.calls[0].model_ref.as_deref(), Some("model.default"));

    fake.reply = Some(Err(ServiceError::internal("模型输出不是结构化 JSON")));
    let error = fake.judge(&request).unwrap_err();
    assert!(error.message().contains("结构化 JSON"));
}

#[test]
fn plugin_runtime_dynamic_dispatch_is_idempotent_by_attempt() {
    let mut fake = FakePluginRuntime::default();
    let mut request =
        PluginNodeRequest::new("run-1", "node-1", "attempt-1", "demo.upper", json!({"text": "hello"}));
    request.inputs.push(PluginPortInput {
        port: "input".to_string(),
        values: vec![FlowSignal::Value(FlowValue::text("hi"))],
    });
    request.round_id = Some(RoundId::from("round-1"));
    request.timeout_ms = Some(5000);
    assert_eq!(request.idempotency_key(), (&request.run_id, &request.node_id, &request.attempt_id));

    let first = {
        let runtime: &mut dyn PluginRuntime = &mut fake;
        runtime.invoke(&request).unwrap()
    };
    assert_eq!(first.output("output"), Some(&FlowSignal::Value(FlowValue::text("HELLO"))));
    assert!(first.output("missing").is_none());

    let second = {
        let runtime: &mut dyn PluginRuntime = &mut fake;
        runtime.invoke(&request).unwrap()
    };
    assert_eq!(second, first);
    assert_eq!(fake.calls.len(), 1, "same attempt must not call plugin twice");

    let mut next_attempt = request.clone();
    next_attempt.attempt_id = AttemptId::from("attempt-2");
    let _third = fake.invoke(&next_attempt).unwrap();
    assert_eq!(fake.calls.len(), 2);
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(encoded["attempt_id"], json!("attempt-1"));
    assert_eq!(encoded["timeout_ms"], json!(5000));
}
