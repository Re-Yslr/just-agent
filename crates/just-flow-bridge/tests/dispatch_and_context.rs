mod common;

use std::fs;
use std::thread;

use common::*;
use just_flow_bridge::snapshot_digest;
use just_flow_core::*;
use just_flow_engine::EngineAction;
use serde_json::{json, Value};

fn claim_agent(engine: &mut just_flow_engine::Engine, run_id: &RunId) -> AgentTurnRequest {
    match engine.claim_next_action(run_id).expect("claim").expect("queued action") {
        EngineAction::Agent(request) => request,
        other => panic!("expected Agent action, got {other:?}"),
    }
}

fn node_status(projection: &just_flow_engine::RunProjection, node_id: &str) -> NodeRunStatus {
    projection.nodes.iter().find(|node| node.node_id.as_str() == node_id).expect("node").status
}

#[test]
fn dispatch_tools_are_scoped_and_commit_once_after_turn_completes() {
    let harness = Harness::new();
    let leader = harness.create_conversation("首领");
    let role1 = harness.create_conversation("研究员会话");
    let role2 = harness.create_conversation("写作者会话");
    harness.save_graph(&leader_roles_graph(&leader, &role1, &role2));

    let mut engine = harness.new_engine();
    let mut bridge = harness.bridge.clone();
    let run_id = RunId::from("run-dispatch-ok");
    engine.start(harness.start(&run_id, "DISPATCH_CORRECT 开始任务")).expect("start");

    let request = claim_agent(&mut engine, &run_id);
    assert_eq!(request.node_id, NodeId::from("leader"));
    assert_eq!(request.dispatch_tools.len(), 1);
    let binding = request.dispatch_tools[0].clone();
    assert_eq!(binding.dispatch_node_id, NodeId::from("dispatch"));
    assert_eq!(binding.targets, vec!["研究员", "写作者"]);

    let outcome = bridge
        .execute_turn_with_dispatch(&request, &mut |call| engine.submit_dispatch_call(call))
        .expect("leader turn");
    match &outcome {
        AgentTurnOutcome::Completed { output } => {
            assert_eq!(output.text, "分发已全部提交");
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    // One-shot delivery: before the engine receives Completed, no target has a prompt or bubble.
    assert!(harness.message_texts(&role1).is_empty());
    assert!(harness.message_texts(&role2).is_empty());
    assert!(harness.prompts(&role1).is_empty());
    assert!(harness.prompts(&role2).is_empty());

    let calls = harness.tool_calls(&leader);
    assert_eq!(calls.len(), 4, "unknown + first + duplicate + second");
    assert_eq!(calls[0]["receipt"]["ok"], json!(false));
    assert_eq!(calls[0]["receipt"]["error"]["code"], json!("invalid_input"));
    assert_eq!(calls[1]["receipt"]["ok"], json!(true));
    assert_eq!(calls[1]["receipt"]["data"]["accepted_target"], json!("研究员"));
    assert_eq!(calls[1]["receipt"]["data"]["remaining_targets"], json!(["写作者"]));
    assert_eq!(calls[1]["receipt"]["data"]["complete"], json!(false));
    assert_eq!(calls[2]["receipt"]["ok"], json!(false));
    assert_eq!(calls[2]["receipt"]["error"]["code"], json!("conflict"));
    assert_eq!(calls[3]["receipt"]["ok"], json!(true));
    assert_eq!(calls[3]["receipt"]["data"]["accepted_target"], json!("写作者"));
    assert_eq!(calls[3]["receipt"]["data"]["complete"], json!(true));

    let projection =
        engine.deliver_agent_outcome(&run_id, &request.attempt_id, Ok(outcome)).expect("deliver leader");
    assert_eq!(projection.run.status, RunStatus::Running);
    assert_eq!(projection.queued_actions, 2, "both fixed targets become queued");
    drain_agents(&mut engine, &mut bridge, &run_id);
    let projection = engine.projection(&run_id).expect("projection");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.rounds.len(), 1);
    assert_eq!(projection.rounds[0].status, RoundStatus::Completed);
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role1"), NodeRunStatus::Completed);
    assert_eq!(node_status(&projection, "role2"), NodeRunStatus::Completed);

    // Each role got its prompt exactly once; neither role has dispatch tools or MCP exposure.
    assert_eq!(harness.prompt_texts(&role1), vec!["请研究员处理任务"]);
    assert_eq!(harness.prompt_texts(&role2), vec!["请写作者处理任务"]);
    let role_prompts = harness.prompts(&role1);
    assert_eq!(role_prompts.len(), 1);
    assert_eq!(role_prompts[0]["dispatch_tools"], json!([]));
    assert_eq!(role_prompts[0]["mcp_servers"], json!([]));
    assert_eq!(role_prompts[0]["hidden_context_text"], json!(""));
    let role_argv = harness.argv(&role1);
    assert!(role_argv
        .windows(2)
        .any(|pair| pair[0] == "-e" && pair[1].contains("just-flow-tools") && pair[1].ends_with("index.js")));
    // Flow overlay no longer owns skill args; base options (just-runtime) provide --no-skills/--skill.
    assert!(!role_argv.contains(&"--no-skills".to_owned()));

    // Leader saw the binding, then the batch with sources; hidden loaders never became bubbles.
    let leader_prompts = harness.prompts(&leader);
    assert_eq!(leader_prompts.len(), 2, "first start + merge batch");
    assert_eq!(leader_prompts[0]["dispatch_tools"][0]["tool_name"], json!(binding.tool_name));
    assert_eq!(leader_prompts[0]["dispatch_tools"][0]["targets"], json!(["研究员", "写作者"]));
    let batch_text = leader_prompts[1]["text"].as_str().expect("batch text");
    assert!(batch_text.contains("来源节点：研究员"));
    assert!(batch_text.contains("研究员结果"));
    assert!(batch_text.contains("来源节点：写作者"));
    assert!(batch_text.contains("写作者结果"));
    let leader_messages = harness.message_texts(&leader);
    assert_eq!(leader_messages.len(), 4);
    assert_eq!(leader_messages[0], "DISPATCH_CORRECT 开始任务");
    assert_eq!(leader_messages[2], batch_text);

    // Idempotency cache: re-delivering an already completed attempt does not append messages.
    let prompt_count = harness.prompts(&leader).len();
    let message_count = harness.message_texts(&leader).len();
    let cached = bridge.execute_turn(&request).expect("cached attempt");
    assert!(matches!(cached, AgentTurnOutcome::Completed { .. }));
    assert_eq!(harness.prompts(&leader).len(), prompt_count);
    assert_eq!(harness.message_texts(&leader).len(), message_count);
}

#[test]
fn incomplete_dispatch_interrupts_without_delivering_to_roles() {
    let harness = Harness::new();
    let leader = harness.create_conversation("首领");
    let role1 = harness.create_conversation("研究员会话");
    let role2 = harness.create_conversation("写作者会话");
    harness.save_graph(&leader_roles_graph(&leader, &role1, &role2));

    let mut engine = harness.new_engine();
    let mut bridge = harness.bridge.clone();
    let run_id = RunId::from("run-dispatch-incomplete");
    engine.start(harness.start(&run_id, "DISPATCH_INCOMPLETE 开始任务")).expect("start");
    drain_agents(&mut engine, &mut bridge, &run_id);

    let projection = engine.projection(&run_id).expect("projection");
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    assert!(projection.rounds.is_empty());
    assert!(projection.run.reason.as_deref().is_some_and(|reason| !reason.is_empty()));
    assert_eq!(node_status(&projection, "leader"), NodeRunStatus::Interrupted);
    let calls = harness.tool_calls(&leader);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["receipt"]["ok"], json!(true));
    assert_eq!(calls[0]["receipt"]["data"]["complete"], json!(false));
    assert!(harness.prompts(&role1).is_empty());
    assert!(harness.prompts(&role2).is_empty());
    assert!(harness.message_texts(&role1).is_empty());
    assert!(harness.message_texts(&role2).is_empty());
}

#[test]
fn hidden_context_skill_mcp_overlay_and_file_reread_are_snapshotted() {
    let harness = Harness::new();
    let skill_id = harness.add_skill("SKILL_BODY_MARKER_XYZ");
    let mcp_id = harness.add_mcp("WORKFLOW_DOCS_TOKEN_TEST");
    let leader = harness.create_conversation("首领");
    let role1 = harness.create_conversation("研究员会话");
    let role2 = harness.create_conversation("写作者会话");
    harness.save_graph(&leader_roles_loader_graph(&leader, &role1, &role2, &skill_id, &mcp_id));
    fs::write(harness.workspace_root.join("notes.md"), "FILE_VERSION_ONE").expect("write notes");

    let mut engine = harness.new_engine();
    let mut bridge = harness.bridge.clone();
    let run_id = RunId::from("run-context");
    engine.start(harness.start(&run_id, "DISPATCH_TWO 执行任务")).expect("start");

    let first_request = claim_agent(&mut engine, &run_id);
    assert_eq!(first_request.node_id, NodeId::from("leader"));
    assert_eq!(first_request.hidden_context.len(), 4);
    let first_outcome = bridge
        .execute_turn_with_dispatch(&first_request, &mut |call| engine.submit_dispatch_call(call))
        .expect("first leader turn");
    assert!(matches!(first_outcome, AgentTurnOutcome::Completed { .. }));
    engine
        .deliver_agent_outcome(&run_id, &first_request.attempt_id, Ok(first_outcome))
        .expect("deliver first leader turn");

    // Roles must not have been called before the leader Completed; then change the file before
    // the second leader activation is queued by merge.
    assert!(harness.prompts(&role1).is_empty());
    assert!(harness.prompts(&role2).is_empty());
    fs::write(harness.workspace_root.join("notes.md"), "FILE_VERSION_TWO").expect("update notes");

    let first_snapshot = bridge
        .context_snapshot(&first_request.run_id, &first_request.node_id, &first_request.attempt_id)
        .expect("snapshot query")
        .expect("snapshot");
    let leader_prompts_before = harness.prompts(&leader);
    assert_eq!(leader_prompts_before.len(), 1);
    let hidden_one =
        leader_prompts_before[0]["hidden_context_text"].as_str().expect("hidden context one").to_owned();
    assert!(hidden_one.contains("PROMPT_CTX_MARKER_123"));
    assert!(hidden_one.contains("FILE_VERSION_ONE"));
    assert!(hidden_one.contains("SKILL_BODY_MARKER_XYZ"));
    assert!(!hidden_one.contains("FILE_VERSION_TWO"));
    assert!(!hidden_one.contains("fake-mcp.mjs"));
    assert!(!hidden_one.contains("DOCS_TOKEN"));
    assert!(!hidden_one.contains("mcpServers"));
    assert!(!hidden_one.contains("WORKFLOW_DOCS_TOKEN_TEST"));
    assert_eq!(first_snapshot.records.len(), 4);
    let kinds: Vec<&str> = first_snapshot.records.iter().map(|record| record.kind.as_str()).collect();
    assert_eq!(kinds, vec!["prompt", "file", "skill", "mcp"]);
    assert!(first_snapshot.records.iter().all(|record| record.injected));
    assert_eq!(first_snapshot.records[0].text.as_deref(), Some("PROMPT_CTX_MARKER_123"));
    assert_eq!(first_snapshot.records[0].summary.sha256, snapshot_digest("PROMPT_CTX_MARKER_123"));
    assert_eq!(first_snapshot.records[0].summary.chars, "PROMPT_CTX_MARKER_123".chars().count());
    assert_eq!(first_snapshot.records[1].text.as_deref(), Some("FILE_VERSION_ONE"));
    assert!(first_snapshot.records[1].path.as_deref().is_some_and(|path| path.ends_with("notes.md")));
    assert!(first_snapshot.records[2]
        .text
        .as_deref()
        .is_some_and(|text| text.contains("SKILL_BODY_MARKER_XYZ")));
    assert!(first_snapshot.records[3].text.is_none());
    assert_eq!(first_snapshot.combined_digest, snapshot_digest(&hidden_one));

    let leader_prompt_json = &leader_prompts_before[0];
    assert_eq!(leader_prompt_json["dispatch_tools"].as_array().map(Vec::len), Some(1));
    let mcp_servers = leader_prompt_json["mcp_servers"].as_array().expect("mcp list");
    assert_eq!(mcp_servers.len(), 1);
    assert_eq!(mcp_servers[0]["name"], json!("workflow-docs"));
    assert_eq!(mcp_servers[0]["config"]["command"], json!("node"));
    assert_eq!(mcp_servers[0]["config"]["env"]["DOCS_TOKEN"], json!("$WORKFLOW_DOCS_TOKEN_TEST"));

    let leader_messages = harness.message_texts(&leader);
    assert_eq!(leader_messages.len(), 2);
    assert_eq!(leader_messages[0], "DISPATCH_TWO 执行任务");
    for message in &leader_messages {
        assert!(!message.contains("PROMPT_CTX_MARKER_123"));
        assert!(!message.contains("FILE_VERSION_ONE"));
        assert!(!message.contains("SKILL_BODY_MARKER_XYZ"));
        assert!(!message.contains("fake-mcp.mjs"));
    }

    let argv = harness.argv(&leader);
    assert!(argv
        .windows(2)
        .any(|pair| pair[0] == "-e" && pair[1].contains("just-flow-tools") && pair[1].ends_with("index.js")));
    assert!(!argv.contains(&"--no-skills".to_owned()));
    assert!(!argv.contains(&"--skill".to_owned()));

    let settings_files = find_files_named(&harness.data_dir.join("bridge").join("overlays"), "settings.json");
    assert!(!settings_files.is_empty());
    let settings_json: Value =
        serde_json::from_str(&fs::read_to_string(&settings_files[0]).expect("read settings"))
            .expect("settings json");
    let overlay_skills = settings_json["skills"].as_array().expect("overlay skills");
    assert!(!overlay_skills.is_empty());
    assert!(overlay_skills
        .iter()
        .all(|path| path.as_str().is_some_and(|path| std::path::Path::new(path).is_file())));
    let mcp_files = find_files_named(&harness.data_dir.join("bridge").join("overlays"), "mcp.json");
    assert!(!mcp_files.is_empty());
    let mcp_json: Value =
        serde_json::from_str(&fs::read_to_string(&mcp_files[0]).expect("read mcp json")).expect("mcp json");
    assert_eq!(mcp_json["mcpServers"]["workflow-docs"]["command"], json!("node"));
    assert_eq!(
        mcp_json["mcpServers"]["workflow-docs"]["env"]["DOCS_TOKEN"],
        json!("$WORKFLOW_DOCS_TOKEN_TEST")
    );

    // Roles run, merge queues the second leader activation with the updated file.
    let mut second_request: Option<AgentTurnRequest> = None;
    while let Some(action) = engine.claim_next_action(&run_id).expect("claim") {
        match action {
            EngineAction::Agent(request) => {
                let attempt_id = request.attempt_id.clone();
                let outcome = bridge
                    .execute_turn_with_dispatch(&request, &mut |call| engine.submit_dispatch_call(call))
                    .expect("agent turn");
                if request.node_id.as_str() == "leader" {
                    second_request = Some(request);
                }
                engine.deliver_agent_outcome(&run_id, &attempt_id, Ok(outcome)).expect("deliver");
            }
            other => panic!("unexpected action {other:?}"),
        }
    }
    let projection = engine.projection(&run_id).expect("projection");
    assert_eq!(projection.run.status, RunStatus::Completed);
    let second_request = second_request.expect("second leader request");
    assert!(matches!(second_request.input, Some(AgentInput::Batch { .. })));

    let second_snapshot = bridge
        .context_snapshot(&second_request.run_id, &second_request.node_id, &second_request.attempt_id)
        .expect("snapshot two query")
        .expect("snapshot two");
    assert_eq!(second_snapshot.records[1].text.as_deref(), Some("FILE_VERSION_TWO"));
    assert_eq!(second_snapshot.records[1].kind, "file");
    let leader_prompts_after = harness.prompts(&leader);
    assert_eq!(leader_prompts_after.len(), 2);
    let hidden_two = leader_prompts_after[1]["hidden_context_text"].as_str().expect("hidden context two");
    assert!(hidden_two.contains("FILE_VERSION_TWO"));
    assert!(!hidden_two.contains("FILE_VERSION_ONE"));
    assert_eq!(second_snapshot.combined_digest, snapshot_digest(hidden_two));
    let batch_text = leader_prompts_after[1]["text"].as_str().expect("batch text");
    assert!(batch_text.contains("来源节点：研究员"));
    assert!(batch_text.contains("研究员结果"));
    assert!(batch_text.contains("写作者结果"));
    assert_eq!(harness.prompts(&role1)[0]["dispatch_tools"], json!([]));
    assert_eq!(harness.prompts(&role2)[0]["dispatch_tools"], json!([]));
    assert_eq!(harness.prompts(&role1)[0]["hidden_context_text"], json!(""));
}

#[test]
fn session_without_dispatch_node_gets_empty_dispatch_config() {
    let harness = Harness::new();
    let leader = harness.create_conversation("无分发首领");
    harness.save_graph(&leader_only_prompt_loader_graph(&leader));
    let mut engine = harness.new_engine();
    let mut bridge = harness.bridge.clone();
    let run_id = RunId::from("run-no-dispatch");
    engine.start(harness.start(&run_id, "PLAIN_NO_DISPATCH 任务")).expect("start");
    drain_agents(&mut engine, &mut bridge, &run_id);
    let projection = engine.projection(&run_id).expect("projection");
    assert_eq!(projection.run.status, RunStatus::Completed);

    let prompts = harness.prompts(&leader);
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["dispatch_tools"], json!([]));
    assert_eq!(prompts[0]["mcp_servers"], json!([]));
    assert_eq!(harness.tool_calls(&leader).len(), 0);
    assert!(prompts[0]["hidden_context_text"].as_str().expect("hidden").contains("NO_DISPATCH_PROMPT"));
    let messages = harness.message_texts(&leader);
    assert_eq!(messages[0], "PLAIN_NO_DISPATCH 任务");
    assert!(!messages.iter().any(|message| message.contains("NO_DISPATCH_PROMPT")));
    // The extension is loaded, but the host returns no bindings so no dispatch tool is active.
    let argv = harness.argv(&leader);
    assert!(argv
        .windows(2)
        .any(|pair| pair[0] == "-e" && pair[1].contains("just-flow-tools") && pair[1].ends_with("index.js")));
}

#[test]
fn separate_conversations_execute_concurrently_without_crosstalk() {
    let harness = Harness::new();
    let placeholder = harness.create_conversation("占位会话");
    harness.save_graph(&leader_only_graph(&placeholder));
    let mut engine = harness.new_engine();
    let run_id = RunId::from("run-parallel");
    engine.start(harness.start(&run_id, "占位启动")).expect("run exists");
    let conversation_a = harness.create_conversation("并发行 A");
    let conversation_b = harness.create_conversation("并发行 B");

    let request_a = AgentTurnRequest::new(
        run_id.clone(),
        NodeId::from("node-a"),
        conversation_a.clone(),
        AttemptId::from("attempt-parallel-a"),
        AgentInput::StartInstruction { text: "DELAY_WAIT:250:并发A".to_owned() },
    );
    let request_b = AgentTurnRequest::new(
        run_id.clone(),
        NodeId::from("node-b"),
        conversation_b.clone(),
        AttemptId::from("attempt-parallel-b"),
        AgentInput::StartInstruction { text: "DELAY_WAIT:250:并发B".to_owned() },
    );
    let mut bridge_a = harness.bridge.clone();
    let mut bridge_b = harness.bridge.clone();
    let handle_a = thread::spawn(move || bridge_a.execute_turn(&request_a));
    let handle_b = thread::spawn(move || bridge_b.execute_turn(&request_b));
    let outcome_a = handle_a.join().expect("join A").expect("turn A");
    let outcome_b = handle_b.join().expect("join B").expect("turn B");
    assert!(matches!(
        &outcome_a,
        AgentTurnOutcome::Completed { output } if output.text == "并发完成：并发A"
    ));
    assert!(matches!(
        &outcome_b,
        AgentTurnOutcome::Completed { output } if output.text == "并发完成：并发B"
    ));

    assert_eq!(harness.prompt_texts(&conversation_a), vec!["DELAY_WAIT:250:并发A"]);
    assert_eq!(harness.prompt_texts(&conversation_b), vec!["DELAY_WAIT:250:并发B"]);
    assert_eq!(harness.message_texts(&conversation_a), vec!["DELAY_WAIT:250:并发A", "并发完成：并发A"]);
    assert_eq!(harness.message_texts(&conversation_b), vec!["DELAY_WAIT:250:并发B", "并发完成：并发B"]);
    let sidecar_a = harness.sidecar(&conversation_a);
    let sidecar_b = harness.sidecar(&conversation_b);
    assert_ne!(sidecar_a["pids"][0], sidecar_b["pids"][0]);
    assert_eq!(sidecar_a["prompts"].as_array().map(Vec::len), Some(1));
    assert_eq!(sidecar_b["prompts"].as_array().map(Vec::len), Some(1));
    assert!(harness.bridge.waiting_interaction_ids().is_empty());
}

#[test]
fn agent_value_and_batch_preserve_all_fields_and_sources() {
    let harness = Harness::new();
    let placeholder = harness.create_conversation("占位会话");
    harness.save_graph(&leader_only_graph(&placeholder));
    let mut engine = harness.new_engine();
    let run_id = RunId::from("run-input-format");
    engine.start(harness.start(&run_id, "占位启动")).expect("run exists");
    let conversation = harness.create_conversation("输入格式会话");
    let mut bridge = harness.bridge.clone();

    let value = FlowValue::text("正文内容")
        .with_json(json!({"k": 7}))
        .with_attachment(AttachmentRef::new("att-1").with_name("a.txt").with_path("docs/a.txt"))
        .with_skill(CapabilityRef::new("skill.x"))
        .with_mcp(CapabilityRef::new("mcp.y"));
    let value_request = AgentTurnRequest::new(
        run_id.clone(),
        NodeId::from("node-value"),
        conversation.clone(),
        AttemptId::from("attempt-value"),
        AgentInput::Value { value },
    );
    let value_outcome = bridge.execute_turn(&value_request).expect("value turn");
    assert!(matches!(value_outcome, AgentTurnOutcome::Completed { .. }));
    let prompts = harness.prompts(&conversation);
    assert_eq!(prompts.len(), 1);
    let value_text = prompts[0]["text"].as_str().expect("value prompt text");
    for needle in
        ["工作流传入的值", "正文内容", "\"k\": 7", "att-1", "a.txt", "docs/a.txt", "skill.x", "mcp.y"]
    {
        assert!(value_text.contains(needle), "value prompt missing {needle}: {value_text}");
    }

    let batch = FlowBatch::from_entries(vec![
        FlowBatchEntry::new(
            "role1",
            "研究员",
            "output",
            FlowValue::text("结果一").with_json(json!({"score": 1})),
        ),
        FlowBatchEntry::new("role2", "写作者", "output", FlowValue::text("结果二")),
    ]);
    let batch_request = AgentTurnRequest::new(
        run_id.clone(),
        NodeId::from("node-batch"),
        conversation.clone(),
        AttemptId::from("attempt-batch"),
        AgentInput::Batch { batch },
    );
    let batch_outcome = bridge.execute_turn(&batch_request).expect("batch turn");
    assert!(matches!(batch_outcome, AgentTurnOutcome::Completed { .. }));
    let prompts = harness.prompts(&conversation);
    assert_eq!(prompts.len(), 2);
    let batch_text = prompts[1]["text"].as_str().expect("batch prompt text");
    for needle in [
        "汇合节点收到的批值",
        "来源节点：研究员",
        "id=role1",
        "来源端口：output",
        "score",
        "结果一",
        "来源节点：写作者",
        "id=role2",
        "结果二",
    ] {
        assert!(batch_text.contains(needle), "batch prompt missing {needle}: {batch_text}");
    }
}

#[test]
fn disabled_or_missing_skill_and_mcp_fail_before_sending() {
    let harness = Harness::new();
    let skill_id = harness.add_skill("BODY");
    let mcp_id = harness.add_mcp("WORKFLOW_MCP_ENV_TEST");
    let leader = harness.create_conversation("引用校验首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut engine = harness.new_engine();
    let mut bridge = harness.bridge.clone();
    let run_id = RunId::from("run-context-errors");
    engine.start(harness.start(&run_id, "不应传到的消息")).expect("start");
    let mut request = claim_agent(&mut engine, &run_id);
    request.dispatch_tools.clear();
    request.input = Some(AgentInput::StartInstruction { text: "不应传到的消息".to_owned() });

    harness
        .catalog
        .set_capability_enabled(&skill_id, Some(&harness.workspace_id), Some(false))
        .expect("disable skill");
    harness
        .catalog
        .set_capability_enabled(&mcp_id, Some(&harness.workspace_id), Some(false))
        .expect("disable mcp");

    request.attempt_id = AttemptId::from("attempt-disabled-skill");
    request.hidden_context =
        vec![ContextContribution::Skill { loader_node_id: NodeId::from("ls"), skill_id: skill_id.clone() }];
    let error = bridge.execute_turn(&request).expect_err("disabled skill must fail");
    assert_eq!(error.code(), "permission_denied");
    assert!(error.message().contains("未经 just-catalog 有效 overlay 启用"));
    assert!(harness.sidecar_opt(&leader).is_none(), "pi must not be started");

    request.attempt_id = AttemptId::from("attempt-missing-skill");
    request.hidden_context = vec![ContextContribution::Skill {
        loader_node_id: NodeId::from("ls"),
        skill_id: "skill-missing".to_owned(),
    }];
    let error = bridge.execute_turn(&request).expect_err("missing skill must fail");
    assert_eq!(error.code(), "not_found");
    assert!(error.message().contains("不在 just-catalog 中"));
    assert!(harness.sidecar_opt(&leader).is_none());

    request.attempt_id = AttemptId::from("attempt-disabled-mcp");
    request.hidden_context =
        vec![ContextContribution::Mcp { loader_node_id: NodeId::from("lm"), mcp_id: mcp_id.clone() }];
    let error = bridge.execute_turn(&request).expect_err("disabled mcp must fail");
    assert_eq!(error.code(), "permission_denied");
    assert!(error.message().contains("未经 just-catalog 有效 overlay 启用"));
    assert!(harness.sidecar_opt(&leader).is_none());

    request.attempt_id = AttemptId::from("attempt-missing-mcp");
    request.hidden_context = vec![ContextContribution::Mcp {
        loader_node_id: NodeId::from("lm"),
        mcp_id: "mcp-missing".to_owned(),
    }];
    let error = bridge.execute_turn(&request).expect_err("missing mcp must fail");
    assert_eq!(error.code(), "not_found");
    assert!(error.message().contains("不在 just-catalog 中"));
    assert!(harness.sidecar_opt(&leader).is_none());
    assert!(harness.message_texts(&leader).is_empty());
}
