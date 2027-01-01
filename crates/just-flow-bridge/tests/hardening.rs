mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use just_contracts::{PermissionPreset, ServiceError};
use just_flow_bridge::{FlowSessionDriver, STALE_WAITING_REASON};
use just_flow_core::*;
use just_flow_engine::{Engine, SystemClock};
use just_session::{ConversationRuntimeOptions, InteractionResponse, SessionOrchestrator, TurnOutcome};
use just_settings::ApprovalAnswer;
use just_store::SqliteStore;
use serde_json::{json, Value};

fn node_status(projection: &just_flow_engine::RunProjection, node_id: &str) -> NodeRunStatus {
    projection.nodes.iter().find(|node| node.node_id.as_str() == node_id).expect("node").status
}

fn message_texts(orch: &SessionOrchestrator, conversation_id: &str) -> Vec<String> {
    orch.messages(conversation_id).expect("messages").into_iter().map(|message| message.text).collect()
}

fn args_of(record: &Value) -> Vec<String> {
    record["argv"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

#[test]
fn invalid_or_expired_answers_return_err_without_changing_run_or_events() {
    let harness = Harness::new();
    let leader = harness.create_conversation("无效回答首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut driver = harness.driver();

    // First: a normal follow-up (ASK_WAIT) with a missing waiting id.
    let ask_run = RunId::from("run-invalid-ask");
    let waiting =
        driver.start_and_drive(harness.start(&ask_run, "ASK_WAIT 请补充信息")).expect("ask waiting");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    let ask_id = waiting.waiting_interactions[0].interaction_id.clone();
    let ask_messages_before = harness.message_texts(&leader);
    let ask_prompts_before = harness.prompt_texts(&leader);
    let ask_events_before = harness.orchestrator.events_since(&leader, 0).expect("events");
    let ask_run_before = harness.orchestrator.store().load_run(&ask_run).expect("run").expect("exists");

    let error = driver
        .deliver_waiting_answer(
            &ask_run,
            "missing-waiting-id",
            InteractionResponse::Value("不应消费".to_owned()),
        )
        .expect_err("missing waiting id must be Err, not delivered as interrupted outcome");
    assert_eq!(error.code(), "not_found");
    assert_eq!(harness.message_texts(&leader), ask_messages_before);
    assert_eq!(harness.prompt_texts(&leader), ask_prompts_before);
    assert_eq!(harness.orchestrator.events_since(&leader, 0).expect("events"), ask_events_before);
    let ask_projection = driver.engine().projection(&ask_run).expect("projection");
    assert_eq!(ask_projection.run.status, RunStatus::WaitingForUser);
    assert_eq!(ask_projection.waiting_interactions.len(), 1);
    assert_eq!(ask_projection.waiting_interactions[0].interaction_id, ask_id);
    assert_eq!(
        harness.orchestrator.store().load_run(&ask_run).expect("run").expect("exists"),
        ask_run_before
    );
    assert_eq!(driver.bridge().pending_interactions().len(), 1);

    // Wrong Run id with the live interaction id is also rejected before consuming anything.
    let wrong_run = driver
        .deliver_waiting_answer(
            &RunId::from("another-run"),
            &ask_id,
            InteractionResponse::Value("错误 Run".to_owned()),
        )
        .expect_err("wrong run id must be Err");
    assert_eq!(wrong_run.code(), "not_found");
    assert_eq!(driver.bridge().waiting_interaction_ids(), vec![ask_id.clone()]);
    assert_eq!(harness.message_texts(&leader), ask_messages_before);

    // The still-valid answer then completes normally through the alias.
    let answered = driver
        .deliver_waiting_answer(&ask_run, &ask_id, InteractionResponse::Value("有效补充".to_owned()))
        .expect("valid waiting answer");
    assert_eq!(answered.run.status, RunStatus::Completed);
    assert_eq!(answered.final_answer.as_ref().map(|value| value.text.as_str()), Some("已收到补充：有效补充"));
    assert_eq!(harness.message_texts(&leader), vec!["ASK_WAIT 请补充信息", "已收到补充：有效补充"]);

    // Second: restricted permission approval; missing/expired/wrong-run ids must not mutate state.
    harness.orchestrator.set_permission(&leader, PermissionPreset::WorkspaceWrite).expect("permission");
    let approval_run = RunId::from("run-invalid-approval");
    let waiting = driver
        .start_and_drive(harness.start(&approval_run, "APPROVAL_WAIT 请审批"))
        .expect("approval waiting");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    let approval_id = waiting.waiting_interactions[0].interaction_id.clone();
    let approval_messages_before = harness.message_texts(&leader);
    let approval_prompts_before = harness.prompt_texts(&leader);
    let approval_events_before = harness.orchestrator.events_since(&leader, 0).expect("events");
    let approval_run_before =
        harness.orchestrator.store().load_run(&approval_run).expect("run").expect("exists");
    let approval_sidecar_before = harness.sidecar(&leader);

    for bad_id in ["missing-approval-id", "", "   "] {
        let error = driver
            .deliver_approval_answer(&approval_run, bad_id, ApprovalAnswer::ApproveOnce)
            .expect_err("invalid approval id must be Err");
        assert!(
            matches!(error.code(), "not_found" | "invalid_input"),
            "code={} message={}",
            error.code(),
            error.message()
        );
    }
    let wrong_run = driver
        .deliver_approval_answer(&RunId::from("another-run"), &approval_id, ApprovalAnswer::Deny)
        .expect_err("wrong run id must be Err");
    assert_eq!(wrong_run.code(), "not_found");
    assert_eq!(harness.message_texts(&leader), approval_messages_before);
    assert_eq!(harness.prompt_texts(&leader), approval_prompts_before);
    assert_eq!(harness.orchestrator.events_since(&leader, 0).expect("events"), approval_events_before);
    assert_eq!(
        harness.orchestrator.store().load_run(&approval_run).expect("run").expect("exists"),
        approval_run_before
    );
    let projection = driver.engine().projection(&approval_run).expect("projection");
    assert_eq!(projection.run.status, RunStatus::WaitingForUser);
    assert_eq!(projection.waiting_interactions[0].interaction_id, approval_id);
    assert_eq!(driver.bridge().pending_interactions().len(), 1);
    let approval_sidecar_after = harness.sidecar(&leader);
    assert_eq!(approval_sidecar_after["prompts"], approval_sidecar_before["prompts"]);
    assert!(approval_sidecar_after.get("approval").is_none(), "approval was not answered");

    // Valid answer still works after all invalid attempts.
    let answered = driver
        .deliver_approval_answer(&approval_run, &approval_id, ApprovalAnswer::ApproveOnce)
        .expect("valid approval answer");
    assert_eq!(answered.run.status, RunStatus::Completed);
    assert_eq!(answered.final_answer.as_ref().map(|value| value.text.as_str()), Some("审批后完成"));
    assert_eq!(harness.sidecar(&leader)["approval"]["confirmed"], json!(true));

    // Duplicate/expired delivery after completion returns Err and changes nothing.
    let completed_messages = harness.message_texts(&leader);
    let completed_prompts = harness.prompt_texts(&leader);
    let completed_events = harness.orchestrator.events_since(&leader, 0).expect("events");
    let duplicate = driver
        .deliver_approval_answer(&approval_run, &approval_id, ApprovalAnswer::Deny)
        .expect_err("expired interaction must be Err");
    assert!(matches!(duplicate.code(), "not_found" | "conflict"), "code={}", duplicate.code());
    assert_eq!(
        driver.engine().projection(&approval_run).expect("projection").run.status,
        RunStatus::Completed
    );
    assert_eq!(harness.message_texts(&leader), completed_messages);
    assert_eq!(harness.prompt_texts(&leader), completed_prompts);
    assert_eq!(harness.orchestrator.events_since(&leader, 0).expect("events"), completed_events);
}

#[test]
fn restart_waiting_is_marked_interrupted_then_continue_recovers_same_conversation() {
    let harness = Harness::new();
    let leader = harness.create_conversation("重启等待首领");
    harness.orchestrator.set_permission(&leader, PermissionPreset::WorkspaceWrite).expect("permission");
    harness.save_graph(&leader_only_graph(&leader));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-restart-waiting");
    let waiting =
        driver.start_and_drive(harness.start(&run_id, "APPROVAL_WAIT 重启前审批")).expect("approval waiting");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    let old_interaction = waiting.waiting_interactions[0].interaction_id.clone();

    // In the same process the waiting point is live, so drive must not invalidate it.
    let live_again = driver.drive(&run_id).expect("drive while live waiting");
    assert_eq!(live_again.run.status, RunStatus::WaitingForUser);
    assert_eq!(live_again.waiting_interactions[0].interaction_id, old_interaction);
    let prompts_before = harness.prompt_texts(&leader);
    let messages_before = harness.message_texts(&leader);
    assert_eq!(prompts_before, vec!["APPROVAL_WAIT 重启前审批"]);
    drop(driver);

    let (orchestrator, _catalog, bridge) = harness.reopen();
    assert!(bridge.waiting_interaction_ids().is_empty());
    assert!(orchestrator.pending_interactions(&leader).expect("pending").is_empty());
    let mut driver = FlowSessionDriver::new(
        Engine::new(Box::new(orchestrator.store().clone()), Box::new(SystemClock)),
        bridge,
    );

    // drive detects the stale engine waiting point and marks it as a resumable interruption.
    let marked = driver.drive(&run_id).expect("drive after reopen");
    assert_eq!(marked.run.status, RunStatus::Interrupted);
    assert!(marked.waiting_interactions.is_empty());
    assert_eq!(node_status(&marked, "leader"), NodeRunStatus::Interrupted);
    assert!(marked.final_answer.is_none());
    assert!(
        marked.run.reason.as_deref().unwrap_or("").contains("等待交互已失效"),
        "reason={:?}",
        marked.run.reason
    );
    assert!(
        marked.run.reason.as_deref().unwrap_or("").contains(STALE_WAITING_REASON),
        "reason should include explicit stale-wait explanation"
    );
    assert_eq!(harness.prompt_texts(&leader), prompts_before, "drive must not call pi");
    assert_eq!(message_texts(driver.bridge().orchestrator(), &leader), messages_before);
    assert!(driver.bridge().waiting_interaction_ids().is_empty());
    assert!(driver.bridge().pending_interactions().is_empty());

    // Subsequent Continue sends only "继续" to the same conversation and completes normally.
    let recovered = driver.continue_and_drive(&run_id).expect("continue after reopen");
    assert_eq!(recovered.run.status, RunStatus::Completed);
    assert_eq!(recovered.final_answer.as_ref().map(|value| value.text.as_str()), Some("继续后完成"));
    assert_eq!(node_status(&recovered, "leader"), NodeRunStatus::Completed);
    assert_eq!(harness.prompt_texts(&leader), vec!["APPROVAL_WAIT 重启前审批", "继续"]);
    assert_eq!(
        message_texts(driver.bridge().orchestrator(), &leader),
        vec!["APPROVAL_WAIT 重启前审批", "继续", "继续后完成"]
    );
    let sidecar = harness.sidecar(&leader);
    assert!(sidecar.get("approval").is_none(), "old approval was not auto-granted");
    drop(driver);

    // recover_and_drive automatically performs the stale-wait -> Interrupted -> Continue path.
    let (_orchestrator2, _catalog2, bridge2) = harness.reopen();
    let mut driver2 = FlowSessionDriver::new(
        Engine::new(Box::new(harness.orchestrator.store().clone()), Box::new(SystemClock)),
        bridge2,
    );
    let second_run = RunId::from("run-restart-waiting-recover");
    let waiting = driver2
        .start_and_drive(harness.start(&second_run, "APPROVAL_WAIT 第二次重启审批"))
        .expect("second approval waiting");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    drop(driver2);

    let (orchestrator3, _catalog3, bridge3) = harness.reopen();
    let mut driver3 = FlowSessionDriver::new(
        Engine::new(Box::new(orchestrator3.store().clone()), Box::new(SystemClock)),
        bridge3,
    );
    let recovered = driver3.recover_and_drive(&second_run).expect("recover_and_drive");
    assert_eq!(recovered.run.status, RunStatus::Completed);
    assert_eq!(recovered.final_answer.as_ref().map(|value| value.text.as_str()), Some("继续后完成"));
    let prompts = harness.prompt_texts(&leader);
    assert_eq!(prompts.last().map(String::as_str), Some("继续"));
    assert_eq!(prompts.iter().filter(|text| text.as_str() == "继续").count(), 2);
}

#[test]
fn runtime_options_are_cleared_after_run_and_explicit_clear_restores_plain_chat() {
    let harness = Harness::new();
    let _skill = harness.add_skill("CLEANUP_SKILL_BODY");
    let leader = harness.create_conversation("选项清理首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-options-cleanup");
    let projection = driver.start_and_drive(harness.start(&run_id, "工作流完成")).expect("workflow run");
    assert_eq!(projection.run.status, RunStatus::Completed);

    // While the workflow ran, the process had workflow-only options.
    let workflow_argv = harness.argv_record(&leader);
    let workflow_args = args_of(&workflow_argv);
    assert!(!workflow_args.contains(&"--no-skills".to_owned()));
    assert!(workflow_args.windows(2).any(|pair| pair[0] == "-e" && pair[1].contains("just-flow-tools")));
    assert_eq!(workflow_argv["env"]["JUST_FLOW_CONVERSATION_ID"], json!(leader));
    assert_eq!(workflow_argv["env"]["JUST_FLOW_TOKEN_PRESENT"], json!(true));
    assert!(workflow_argv["env"]["JUST_FLOW_BRIDGE_URL"]
        .as_str()
        .is_some_and(|url| url.starts_with("http://127.0.0.1:")));

    // Driver auto-cleanup restored default options after the Run reached Completed.
    assert_eq!(
        harness.orchestrator.conversation_runtime_options(&leader).expect("options"),
        ConversationRuntimeOptions::default()
    );

    // Subsequent ordinary chat on the same conversation no longer carries workflow options/env.
    let ordinary = harness
        .orchestrator
        .send_and_wait(&leader, "普通聊天消息", Duration::from_secs(8))
        .expect("ordinary send after workflow");
    assert_eq!(ordinary.outcome, TurnOutcome::Completed);
    let plain_argv = harness.argv_record(&leader);
    let plain_args = args_of(&plain_argv);
    assert!(!plain_args.contains(&"--no-skills".to_owned()));
    assert!(!plain_args.contains(&"--skill".to_owned()));
    assert!(!plain_args.iter().any(|arg| arg.contains("just-flow-tools")));
    assert!(plain_args
        .windows(2)
        .any(|pair| pair[0] == "-e" && pair[1].ends_with("just-permission-gate.js")));
    assert_eq!(plain_argv["env"]["JUST_FLOW_BRIDGE_URL"], Value::Null);
    assert_eq!(plain_argv["env"]["JUST_FLOW_CONVERSATION_ID"], Value::Null);
    assert_eq!(plain_argv["env"]["JUST_FLOW_TOKEN_PRESENT"], json!(false));
    assert_eq!(plain_argv["env"]["JUST_FLOW_TIMEOUT_MS"], Value::Null);
    let texts = harness.message_texts(&leader);
    assert_eq!(texts[0], "工作流完成");
    assert_eq!(texts[1], "完成：工作流完成");
    assert_eq!(texts[2], "普通聊天消息");
    assert!(texts[3].contains("普通聊天消息"));
    assert_eq!(
        harness.orchestrator.conversation_runtime_options(&leader).expect("options"),
        ConversationRuntimeOptions::default()
    );

    // Explicit API: direct bridge execution leaves options; clear_conversation_runtime_options resets.
    let second_conversation = harness.create_conversation("显式清理会话");
    let direct_request = AgentTurnRequest::new(
        run_id.clone(),
        NodeId::from("node-extra"),
        second_conversation.clone(),
        AttemptId::from("attempt-extra"),
        AgentInput::StartInstruction { text: "直接桥接回合".to_owned() },
    );
    let direct_outcome = harness.bridge.clone().execute_turn(&direct_request).expect("direct bridge turn");
    assert!(matches!(direct_outcome, AgentTurnOutcome::Completed { .. }));
    let set_options = harness
        .orchestrator
        .conversation_runtime_options(&second_conversation)
        .expect("options after direct turn");
    assert!(!set_options.extensions.is_empty());
    assert!(!set_options.extra_args.contains(&"--no-skills".to_owned()));
    harness
        .bridge
        .clear_conversation_runtime_options(&second_conversation)
        .expect("explicit clear conversation");
    assert_eq!(
        harness.orchestrator.conversation_runtime_options(&second_conversation).expect("options"),
        ConversationRuntimeOptions::default()
    );
    let ordinary2 = harness
        .orchestrator
        .send_and_wait(&second_conversation, "普通会话二", Duration::from_secs(8))
        .expect("ordinary send two");
    assert_eq!(ordinary2.outcome, TurnOutcome::Completed);
    let plain2 = harness.argv_record(&second_conversation);
    let plain2_args = args_of(&plain2);
    assert!(!plain2_args.contains(&"--no-skills".to_owned()));
    assert!(!plain2_args.iter().any(|arg| arg.contains("just-flow-tools")));
    assert_eq!(plain2["env"]["JUST_FLOW_BRIDGE_URL"], Value::Null);
    assert_eq!(plain2["env"]["JUST_FLOW_TOKEN_PRESENT"], json!(false));

    // Explicit API: clear_run_runtime_options resets all Agent conversations in the Run snapshot.
    let manual = ConversationRuntimeOptions::default()
        .with_extension(harness.bridge.tools_extension().to_path_buf())
        .with_env("JUST_FLOW_TOKEN", "manual-test-token")
        .with_extra_args(["--no-skills"]);
    harness
        .orchestrator
        .set_conversation_runtime_options(&leader, manual.clone())
        .expect("set manual workflow options");
    assert_eq!(harness.orchestrator.conversation_runtime_options(&leader).expect("manual options"), manual);
    let cleared = harness.bridge.clear_run_runtime_options(&run_id).expect("clear run options");
    assert_eq!(cleared, 1);
    assert_eq!(
        harness.orchestrator.conversation_runtime_options(&leader).expect("cleared options"),
        ConversationRuntimeOptions::default()
    );
}

struct FlakyRepo {
    inner: SqliteStore,
    fail_next_save_run: Arc<AtomicBool>,
}

impl FlowRepository for FlakyRepo {
    fn load_graph(&self, workspace_id: &str) -> Result<Option<WorkflowDocument>, ServiceError> {
        self.inner.load_graph(workspace_id)
    }

    fn save_graph(
        &mut self,
        workspace_id: &str,
        expected_revision: u64,
        document: &WorkflowDocument,
    ) -> Result<u64, ServiceError> {
        self.inner.save_graph(workspace_id, expected_revision, document)
    }

    fn load_run(&self, run_id: &RunId) -> Result<Option<Run>, ServiceError> {
        self.inner.load_run(run_id)
    }

    fn active_run(&self, workspace_id: &str) -> Result<Option<Run>, ServiceError> {
        self.inner.active_run(workspace_id)
    }

    fn create_run(&mut self, run: Run) -> Result<(), ServiceError> {
        self.inner.create_run(run)
    }

    fn save_run(&mut self, run: &Run) -> Result<(), ServiceError> {
        if self.fail_next_save_run.swap(false, Ordering::SeqCst) {
            return Err(ServiceError::unavailable("injected save_run failure"));
        }
        self.inner.save_run(run)
    }

    fn append_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), ServiceError> {
        self.inner.append_checkpoint(checkpoint)
    }

    fn load_checkpoints(&self, run_id: &RunId) -> Result<Vec<Checkpoint>, ServiceError> {
        self.inner.load_checkpoints(run_id)
    }
}

#[test]
fn bridge_consumed_outcome_is_preserved_and_retried_after_engine_delivery_failure() {
    let harness = Harness::new();
    let leader = harness.create_conversation("交付失败首领");
    harness.orchestrator.set_permission(&leader, PermissionPreset::WorkspaceWrite).expect("permission");
    harness.save_graph(&leader_only_graph(&leader));
    let fail_next_save_run = Arc::new(AtomicBool::new(false));
    let repo = FlakyRepo {
        inner: harness.orchestrator.store().clone(),
        fail_next_save_run: Arc::clone(&fail_next_save_run),
    };
    let engine = Engine::new(Box::new(repo), Box::new(SystemClock));
    let mut driver = FlowSessionDriver::new(engine, harness.bridge.clone());
    let run_id = RunId::from("run-delivery-retry");
    let waiting = driver
        .start_and_drive(harness.start(&run_id, "APPROVAL_WAIT 交付失败测试"))
        .expect("approval waiting");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    let interaction_id = waiting.waiting_interactions[0].interaction_id.clone();
    let prompts_before = harness.prompt_texts(&leader);
    assert_eq!(prompts_before, vec!["APPROVAL_WAIT 交付失败测试"]);

    fail_next_save_run.store(true, Ordering::SeqCst);
    let error = driver
        .deliver_approval_answer(&run_id, &interaction_id, ApprovalAnswer::ApproveOnce)
        .expect_err("post-consumption delivery failure must surface as explicit Err");
    assert_eq!(error.code(), "unavailable");
    assert!(error.message().contains("retry_interaction_delivery"), "{}", error.message());
    assert!(error.message().contains("injected save_run failure"), "{}", error.message());

    // Bridge consumed the answer exactly once and preserved the outcome for retry.
    let pending = driver.bridge().pending_interaction_deliveries();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].run_id, run_id);
    assert_eq!(pending[0].interaction_id, interaction_id);
    assert!(matches!(
        &pending[0].outcome,
        AgentTurnOutcome::Completed { output } if output.text == "审批后完成"
    ));
    assert!(driver.bridge().waiting_interaction_ids().is_empty());
    assert!(driver.bridge().pending_interactions().is_empty());
    assert_eq!(harness.sidecar(&leader)["approval"]["confirmed"], json!(true));
    assert_eq!(harness.prompt_texts(&leader), prompts_before, "no second pi prompt");
    let stored = harness.orchestrator.store().load_run(&run_id).expect("run").expect("exists");
    assert_eq!(stored.status, RunStatus::Running, "resume happened before engine commit failed");

    let wrong_run = driver
        .retry_interaction_delivery(&RunId::from("another-run"), &interaction_id)
        .expect_err("wrong run id must be rejected");
    assert_eq!(wrong_run.code(), "conflict");
    assert_eq!(driver.bridge().pending_interaction_deliveries().len(), 1);

    let recovered = driver
        .retry_interaction_delivery(&run_id, &interaction_id)
        .expect("retry delivery after storage recovers");
    assert_eq!(recovered.run.status, RunStatus::Completed);
    assert_eq!(recovered.final_answer.as_ref().map(|value| value.text.as_str()), Some("审批后完成"));
    assert!(driver.bridge().pending_interaction_deliveries().is_empty());
    let stored = harness.orchestrator.store().load_run(&run_id).expect("run").expect("exists");
    assert_eq!(stored.status, RunStatus::Completed, "Run row reconciled with engine projection");
    assert_eq!(harness.prompt_texts(&leader), prompts_before);
    assert_eq!(
        message_texts(driver.bridge().orchestrator(), &leader),
        vec!["APPROVAL_WAIT 交付失败测试", "审批后完成"]
    );
    let missing_retry =
        driver.retry_interaction_delivery(&run_id, &interaction_id).expect_err("nothing left to retry");
    assert_eq!(missing_retry.code(), "not_found");
}
