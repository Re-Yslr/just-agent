mod common;

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use common::*;
use just_flow_core::*;
use just_flow_engine::{Engine, EngineAction, StartRequest, SystemClock};
use serde_json::{json, Value};

fn claim_agent(engine: &mut Engine, run_id: &RunId) -> AgentTurnRequest {
    match engine.claim_next_action(run_id).expect("claim").expect("queued action") {
        EngineAction::Agent(request) => request,
        other => panic!("expected Agent action, got {other:?}"),
    }
}

fn node_status(projection: &just_flow_engine::RunProjection, node_id: &str) -> NodeRunStatus {
    projection.nodes.iter().find(|node| node.node_id.as_str() == node_id).expect("node").status
}

fn judge_graph(condition: &str, leader: &str, yes_role: &str, no_role: &str) -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        agent_node("leader", "首领", leader),
        FlowNode::new("judge", "判断", NodeKind::judge(condition)),
        agent_node("yes_role", "合格分支", yes_role),
        agent_node("no_role", "不合格分支", no_role),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "judge", "input"),
        link("e2", "judge", "yes", "yes_role", "input"),
        link("e3", "judge", "no", "no_role", "input"),
    ];
    doc.set_leader("leader");
    doc
}

fn judge_request(run_id: &RunId, attempt: &str, condition: &str, text: &str) -> JudgeRequest {
    JudgeRequest {
        run_id: run_id.clone(),
        node_id: NodeId::from("judge"),
        attempt_id: AttemptId::from(attempt),
        round_id: None,
        condition: condition.to_owned(),
        model_ref: None,
        input: FlowSignal::Value(FlowValue::text(text).with_json(json!({"score": 42}))),
    }
}

fn judge_sidecars(harness: &Harness) -> Vec<PathBuf> {
    let dir = harness.bridge.judgements_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with(".fake.json"))
        })
        .collect();
    files.sort_by_key(|path| {
        fs::metadata(path).and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH)
    });
    files
}

fn latest_judge_sidecar(harness: &Harness) -> Value {
    let files = judge_sidecars(harness);
    let path = files.last().expect("judge sidecar exists");
    let text = fs::read_to_string(path).expect("read judge sidecar");
    serde_json::from_str(&text).expect("judge sidecar json")
}

fn argv_strings(sidecar: &Value) -> Vec<String> {
    sidecar["argv"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn prompt_texts(sidecar: &Value) -> Vec<String> {
    sidecar["prompts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|prompt| prompt.get("text").and_then(Value::as_str).unwrap_or("").to_owned())
        .collect()
}

#[test]
fn judge_strict_json_retry_model_and_isolated_no_tool_session() {
    let harness = Harness::new();
    let model = harness.configure_fake_model();
    let leader = harness.create_conversation("判定首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut engine = harness.new_engine();
    let run_id = RunId::from("run-judge");
    engine.start(harness.start(&run_id, "启动但不执行代理")).expect("run exists");
    let mut bridge = harness.bridge.clone();

    let yes_request = judge_request(&run_id, "attempt-judge-yes", "FAKE_JUDGE_YES 是否合格", "待判文本");
    let verdict = bridge.judge(&yes_request).expect("yes verdict");
    assert_eq!(verdict.verdict, JudgeVerdictValue::Yes);
    assert_eq!(verdict.reason, "条件满足（fake）");
    let sidecar = latest_judge_sidecar(&harness);
    let argv = argv_strings(&sidecar);
    for flag in ["--no-tools", "--no-extensions", "--no-mcp", "--no-skills"] {
        assert!(argv.contains(&flag.to_owned()), "missing {flag} in {argv:?}");
    }
    assert!(sidecar["setModels"].as_array().is_some_and(|models| models.iter().any(|entry| {
        entry["provider"] == json!("测试供应商") && entry["modelId"] == json!("fake-model")
    })));
    let prompts = prompt_texts(&sidecar);
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("FAKE_JUDGE_YES"));
    assert!(prompts[0].contains("待判文本"));
    assert!(prompts[0].contains("score"));
    assert!(prompts[0].contains("42"));
    assert_eq!(sidecar["env"]["bridgeUrl"], Value::Null);
    assert_eq!(sidecar["env"]["conversationId"], Value::Null);
    assert_eq!(sidecar["env"]["hasToken"], json!(false));
    assert_eq!(sidecar["prompts"][0]["judge"], json!(true));

    let no_request = judge_request(&run_id, "attempt-judge-no", "FAKE_JUDGE_NO 是否通过", "待判文本");
    let verdict = bridge.judge(&no_request).expect("no verdict");
    assert_eq!(verdict.verdict, JudgeVerdictValue::No);
    assert_eq!(verdict.reason, "条件不满足（fake）");
    let no_sidecar = latest_judge_sidecar(&harness);
    assert_eq!(prompt_texts(&no_sidecar).len(), 1);

    // Bridge JudgeRuntime returns Err on invalid output (engine owns the single retry).
    let retry_request =
        judge_request(&run_id, "attempt-judge-retry", "FAKE_JUDGE_RETRY 是否通过", "重试输入");
    let first_error = bridge.judge(&retry_request).expect_err("first invalid output must Err");
    assert_eq!(first_error.code(), "invalid_input");
    assert!(first_error.message().contains("判定结果无效"));
    assert!(first_error.message().contains("不是合法 JSON"));
    let first_sidecar = latest_judge_sidecar(&harness);
    let first_prompts = prompt_texts(&first_sidecar);
    assert_eq!(first_prompts.len(), 1, "one model call per JudgeRuntime call");
    assert!(first_prompts[0].contains("FAKE_JUDGE_RETRY"));
    assert_eq!(first_sidecar["judgeRetryPrompts"], json!(1));
    assert_eq!(first_sidecar["pids"].as_array().map(Vec::len), Some(1));

    // A second call (normally the engine's single retry with a new attempt) gets valid output.
    let mut retry_second = retry_request.clone();
    retry_second.attempt_id = AttemptId::from("attempt-judge-retry-second");
    let verdict = bridge.judge(&retry_second).expect("second attempt succeeds");
    assert_eq!(verdict.verdict, JudgeVerdictValue::Yes);
    assert_eq!(verdict.reason, "重试后有效");
    let retry_sidecar = latest_judge_sidecar(&harness);
    let retry_prompts = prompt_texts(&retry_sidecar);
    assert_eq!(retry_prompts.len(), 1, "new attempt opens a new judge session");
    assert!(retry_prompts[0].contains("FAKE_JUDGE_RETRY"));
    assert_eq!(retry_sidecar["judgeRetryPrompts"], json!(2));
    assert_eq!(retry_sidecar["pids"].as_array().map(Vec::len), Some(1));

    let invalid_request =
        judge_request(&run_id, "attempt-judge-invalid", "FAKE_JUDGE_ALWAYS_INVALID 是否通过", "无效输入");
    let invalid_sessions_before = judge_sidecars(&harness).len();
    let error = bridge.judge(&invalid_request).expect_err("always invalid must fail");
    assert_eq!(error.code(), "invalid_input");
    assert!(error.message().contains("判定结果无效"));
    assert!(error.message().contains("不是合法 JSON"));
    let invalid_sessions = judge_sidecars(&harness);
    assert_eq!(invalid_sessions.len(), invalid_sessions_before + 1);
    let invalid_sidecar = latest_judge_sidecar(&harness);
    assert_eq!(prompt_texts(&invalid_sidecar).len(), 1, "invalid output is not retried inside bridge");
    assert_eq!(invalid_sidecar["pids"].as_array().map(Vec::len), Some(1));

    // No model configured: fail before spawning a judge session and never default to No.
    assert_eq!(model.model_id, "fake-model");
    harness.orchestrator.settings().set_global_default_model(None).expect("clear default model");
    harness.orchestrator.settings().delete_model(&model.id).expect("delete only model");
    let before = judge_sidecars(&harness).len();
    let no_model_request = judge_request(&run_id, "attempt-judge-no-model", "FAKE_JUDGE_YES 无模型", "文本");
    let error = bridge.judge(&no_model_request).expect_err("no model must fail");
    assert_eq!(error.code(), "not_found");
    assert!(error.message().contains("可用模型") || error.message().contains("默认模型"));
    assert_eq!(judge_sidecars(&harness).len(), before, "no pi session spawned");
}

#[test]
fn engine_judge_action_routes_yes_branch_through_bridge() {
    let harness = Harness::new();
    harness.configure_fake_model();
    let leader = harness.create_conversation("判定首领");
    let yes_role = harness.create_conversation("合格分支");
    let no_role = harness.create_conversation("不合格分支");
    harness.save_graph(&judge_graph("FAKE_JUDGE_YES 内容是否合格？", &leader, &yes_role, &no_role));

    let mut driver = harness.driver();
    let run_id = RunId::from("run-judge-engine");
    let projection =
        driver.start_and_drive(harness.start(&run_id, "输出待判内容")).expect("drive judge graph");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "judge"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "yes_role"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "no_role"), NodeRunStatus::Skipped);
    assert!(!harness.message_texts(&yes_role).is_empty());
    assert!(harness.message_texts(&yes_role)[0].contains("输出待判内容"));
    assert!(harness.message_texts(&no_role).is_empty());
    assert!(harness.prompts(&no_role).is_empty());
    let sidecar = latest_judge_sidecar(&harness);
    let prompts = prompt_texts(&sidecar);
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("FAKE_JUDGE_YES"));
    assert!(prompts[0].contains("完成：输出待判内容"));
}

#[test]
fn engine_judge_retries_invalid_once_then_succeeds() {
    let harness = Harness::new();
    harness.configure_fake_model();
    let leader = harness.create_conversation("重试首领");
    let yes_role = harness.create_conversation("重试合格分支");
    let no_role = harness.create_conversation("重试不合格分支");
    harness.save_graph(&judge_graph("FAKE_JUDGE_RETRY 内容是否合格？", &leader, &yes_role, &no_role));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-judge-engine-retry");
    let projection =
        driver.start_and_drive(harness.start(&run_id, "输出待判内容")).expect("drive judge graph");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(node_status(&projection, "judge"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "yes_role"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "no_role"), NodeRunStatus::Skipped);
    assert!(!harness.message_texts(&yes_role).is_empty());
    assert!(harness.message_texts(&no_role).is_empty());

    let sessions = judge_sidecars(&harness);
    assert_eq!(sessions.len(), 2, "engine retries a JudgeRuntime error exactly once");
    let mut total_prompts = 0;
    let mut retry_counters = Vec::new();
    for path in &sessions {
        let sidecar: Value =
            serde_json::from_str(&fs::read_to_string(path).expect("judge sidecar")).expect("json");
        let prompts = prompt_texts(&sidecar);
        assert_eq!(prompts.len(), 1, "each engine attempt makes one judge model call");
        assert!(prompts[0].contains("FAKE_JUDGE_RETRY"));
        assert!(prompts[0].contains("完成：输出待判内容"));
        retry_counters.push(sidecar["judgeRetryPrompts"].as_u64().unwrap_or(0));
        total_prompts += prompts.len();
    }
    assert_eq!(total_prompts, 2, "invalid output + one retry = at most two model calls");
    retry_counters.sort_unstable();
    assert_eq!(retry_counters, vec![1, 2]);
    assert_eq!(projection.run.round, 0);
}

#[test]
fn engine_judge_always_invalid_interrupts_after_two_calls_without_default_no() {
    let harness = Harness::new();
    harness.configure_fake_model();
    let leader = harness.create_conversation("无效判定首领");
    let yes_role = harness.create_conversation("无效判定合格分支");
    let no_role = harness.create_conversation("无效判定不合格分支");
    harness.save_graph(&judge_graph(
        "FAKE_JUDGE_ALWAYS_INVALID 内容是否合格？",
        &leader,
        &yes_role,
        &no_role,
    ));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-judge-engine-invalid");
    let projection =
        driver.start_and_drive(harness.start(&run_id, "输出待判内容")).expect("drive judge graph");
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert_eq!(node_status(&projection, "judge"), NodeRunStatus::Failed);
    assert!(projection.run.reason.as_deref().is_some_and(|reason| reason.contains("判定失败")));
    let judge_node =
        projection.nodes.iter().find(|node| node.node_id.as_str() == "judge").expect("judge projection");
    let detail = judge_node.detail.clone().unwrap_or_default();
    assert!(detail.contains("重试一次"), "detail={detail}");
    assert!(harness.message_texts(&yes_role).is_empty());
    assert!(harness.message_texts(&no_role).is_empty());
    assert!(harness.prompts(&yes_role).is_empty());
    assert!(harness.prompts(&no_role).is_empty());

    let sessions = judge_sidecars(&harness);
    assert_eq!(sessions.len(), 2, "initial judge attempt + one engine retry");
    let mut total_prompts = 0;
    for path in &sessions {
        let sidecar: Value =
            serde_json::from_str(&fs::read_to_string(path).expect("judge sidecar")).expect("json");
        let prompts = prompt_texts(&sidecar);
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("FAKE_JUDGE_ALWAYS_INVALID"));
        assert!(argv_strings(&sidecar).contains(&"--no-tools".to_owned()));
        total_prompts += prompts.len();
    }
    assert_eq!(total_prompts, 2, "invalid twice must stop after the single retry, never default No");
}

#[test]
fn restart_reuses_same_conversation_and_missing_session_file_fails_closed() {
    let harness = Harness::new();
    let leader = harness.create_conversation("恢复首领");
    harness.save_graph(&leader_only_graph(&leader));

    let mut driver = harness.driver();
    let first_run = RunId::from("run-restart-1");
    let projection = driver.start_and_drive(harness.start(&first_run, "第一次启动")).expect("first drive");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(harness.prompt_texts(&leader), vec!["第一次启动"]);
    let session_path = harness.session_path(&leader);
    let conversations_before =
        harness.orchestrator.list_conversations(Some(&harness.workspace_id)).expect("conversations").len();
    drop(driver);

    let (orchestrator, _catalog, bridge) = harness.reopen();
    let mut engine = Engine::new(Box::new(orchestrator.store().clone()), Box::new(SystemClock));
    let mut bridge = bridge;
    let second_run = RunId::from("run-restart-2");
    engine
        .start(
            StartRequest::new(second_run.clone(), harness.workspace_id.clone(), "重启后第二次")
                .with_workspace_root(harness.workspace_root.clone()),
        )
        .expect("start after reopen");
    drain_agents(&mut engine, &mut bridge, &second_run);
    let projection = engine.projection(&second_run).expect("projection");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(harness.prompt_texts(&leader), vec!["第一次启动", "重启后第二次"]);
    let sidecar = harness.sidecar(&leader);
    assert_eq!(sidecar["prompts"].as_array().map(Vec::len), Some(2));
    assert_eq!(sidecar["pids"].as_array().map(Vec::len), Some(2));
    assert_eq!(harness.session_path(&leader), session_path);
    let conversations_after =
        orchestrator.list_conversations(Some(&harness.workspace_id)).expect("conversations").len();
    assert_eq!(conversations_after, conversations_before);
    assert_eq!(orchestrator.messages(&leader).expect("messages").len(), 4);
    let messages_before_missing = orchestrator.messages(&leader).expect("messages").len();

    // A conversation with history whose session file vanished must not be silently recreated.
    fs::remove_file(&session_path).expect("remove session file");
    let third_run = RunId::from("run-restart-missing");
    engine
        .start(
            StartRequest::new(third_run.clone(), harness.workspace_id.clone(), "不应创建新会话")
                .with_workspace_root(harness.workspace_root.clone()),
        )
        .expect("start third");
    let request = claim_agent(&mut engine, &third_run);
    let error = bridge.execute_turn(&request).expect_err("missing session must fail closed");
    assert_eq!(error.code(), "unavailable");
    assert!(error.message().contains("无法恢复"), "{}", error.message());
    assert!(error.message().contains("拒绝静默新建"), "{}", error.message());
    assert_eq!(
        orchestrator.list_conversations(Some(&harness.workspace_id)).expect("conversations").len(),
        conversations_before,
        "must not create a replacement conversation"
    );
    assert_eq!(harness.prompt_texts(&leader).len(), 2, "pi was not called again");
    assert_eq!(
        orchestrator.messages(&leader).expect("messages").len(),
        messages_before_missing,
        "no user message appended"
    );
    assert!(!session_path.exists(), "session file stays missing; no silent new session file");
}
