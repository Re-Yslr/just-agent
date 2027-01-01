mod common;

use std::thread;

use common::*;
use just_contracts::{PermissionPreset, ServiceResult};
use just_flow_core::*;
use just_flow_engine::EngineAction;
use just_session::{InteractionResponse, StopStatus, TurnOutcome};
use just_settings::ApprovalAnswer;
use serde_json::json;

fn claim_agent(engine: &mut just_flow_engine::Engine, run_id: &RunId) -> AgentTurnRequest {
    match engine.claim_next_action(run_id).expect("claim").expect("queued action") {
        EngineAction::Agent(request) => request,
        other => panic!("expected Agent action, got {other:?}"),
    }
}

#[test]
fn approval_waiting_is_not_completed_and_answer_continues_same_turn() {
    let harness = Harness::new();
    let leader = harness.create_conversation("审批首领");
    harness.orchestrator.set_permission(&leader, PermissionPreset::WorkspaceWrite).expect("set permission");
    harness.save_graph(&leader_only_graph(&leader));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-approval");

    let projection =
        driver.start_and_drive(harness.start(&run_id, "APPROVAL_WAIT 请审批")).expect("drive to waiting");
    assert_eq!(projection.run.status, RunStatus::WaitingForUser);
    assert_eq!(projection.queued_actions, 0);
    assert_eq!(projection.in_flight_actions, 0);
    assert_eq!(projection.waiting_interactions.len(), 1);
    assert!(projection.final_answer.is_none());
    let waiting = &projection.waiting_interactions[0];
    let interaction_id = waiting.interaction_id.clone();
    assert!(!interaction_id.is_empty());
    assert!(waiting.prompt.contains("等待审批"));
    assert!(waiting.prompt.contains("write"));
    assert!(waiting.prompt.contains("尚未授权"), "prompt={}", waiting.prompt);
    assert_eq!(driver.bridge().waiting_interaction_ids(), vec![interaction_id.clone()]);

    let pending = driver.bridge().pending_interactions();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].is_approval());
    assert_eq!(pending[0].interaction_id, interaction_id);

    // WaitingForUser must not look like a completed answer or a new "继续" turn.
    let messages_before = harness.message_texts(&leader);
    assert_eq!(messages_before, vec!["APPROVAL_WAIT 请审批".to_owned()]);
    let snapshot_before = harness.orchestrator.snapshot(&leader).expect("snapshot before");
    let turn_before = snapshot_before.last_turn.as_ref().expect("turn before").turn_id;
    assert_eq!(
        snapshot_before.last_turn.as_ref().expect("turn before").outcome,
        TurnOutcome::WaitingForInteraction
    );
    let sidecar_before = harness.sidecar(&leader);
    assert_eq!(sidecar_before["prompts"].as_array().map(Vec::len), Some(1));
    assert!(sidecar_before.get("approval").is_none(), "approval not auto-answered");

    let answered = driver
        .deliver_approval_answer(&run_id, &interaction_id, ApprovalAnswer::ApproveOnce)
        .expect("answer approval");
    assert_eq!(answered.run.status, RunStatus::Completed);
    assert_eq!(answered.final_answer.as_ref().map(|value| value.text.as_str()), Some("审批后完成"));
    assert!(answered.waiting_interactions.is_empty());
    assert!(driver.bridge().waiting_interaction_ids().is_empty());

    let messages_after = harness.message_texts(&leader);
    assert_eq!(messages_after, vec!["APPROVAL_WAIT 请审批".to_owned(), "审批后完成".to_owned()]);
    assert!(!messages_after.iter().any(|message| message == "继续"));
    let snapshot_after = harness.orchestrator.snapshot(&leader).expect("snapshot after");
    assert_eq!(
        snapshot_after.last_turn.as_ref().expect("turn after").turn_id,
        turn_before,
        "answer continues the same turn instead of appending a new user message"
    );
    assert_eq!(snapshot_after.last_turn.as_ref().expect("turn after").outcome, TurnOutcome::Completed);
    let sidecar_after = harness.sidecar(&leader);
    assert_eq!(sidecar_after["prompts"].as_array().map(Vec::len), Some(1));
    assert_eq!(sidecar_after["approval"]["confirmed"], json!(true));
    assert_eq!(sidecar_after["approval"]["response"]["confirmed"], json!(true));

    let duplicate = driver
        .bridge_mut()
        .respond_approval(&interaction_id, ApprovalAnswer::ApproveOnce)
        .expect_err("expired interaction");
    assert_eq!(duplicate.code(), "not_found");

    // Deny is also a normal completion of the same turn, not an auto-grant.
    let deny_run = RunId::from("run-approval-deny");
    let waiting_projection = driver
        .start_and_drive(harness.start(&deny_run, "APPROVAL_WAIT 第二轮"))
        .expect("second approval waiting");
    assert_eq!(waiting_projection.run.status, RunStatus::WaitingForUser);
    let second_id = waiting_projection.waiting_interactions[0].interaction_id.clone();
    let denied =
        driver.deliver_approval_answer(&deny_run, &second_id, ApprovalAnswer::Deny).expect("deny approval");
    assert_eq!(denied.run.status, RunStatus::Completed);
    assert_eq!(denied.final_answer.as_ref().map(|value| value.text.as_str()), Some("审批被拒绝"));
    let sidecar_second = harness.sidecar(&leader);
    assert_eq!(sidecar_second["prompts"].as_array().map(Vec::len), Some(2));
    assert_eq!(sidecar_second["approval"]["confirmed"], json!(false));
    assert_eq!(harness.message_texts(&leader).len(), 4);
    assert_eq!(
        driver.bridge_mut().cancel_conversation(&leader).expect("cancel idle"),
        StopStatus::NoActiveTurn
    );
}

#[test]
fn ask_waiting_interaction_continues_same_turn() {
    let harness = Harness::new();
    let leader = harness.create_conversation("追问首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-ask");

    let waiting =
        driver.start_and_drive(harness.start(&run_id, "ASK_WAIT 请补充信息")).expect("drive to ask");
    assert_eq!(waiting.run.status, RunStatus::WaitingForUser);
    assert_eq!(waiting.waiting_interactions.len(), 1);
    let interaction_id = waiting.waiting_interactions[0].interaction_id.clone();
    assert!(waiting.waiting_interactions[0].prompt.contains("等待回答"));
    let pending = driver.bridge().pending_interactions();
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].is_approval());
    assert_eq!(harness.message_texts(&leader), vec!["ASK_WAIT 请补充信息"]);
    assert_eq!(harness.sidecar(&leader)["prompts"].as_array().map(Vec::len), Some(1));

    let answered = driver
        .deliver_interaction_answer(
            &run_id,
            &interaction_id,
            InteractionResponse::Value("用户补充".to_owned()),
        )
        .expect("answer follow-up");
    assert_eq!(answered.run.status, RunStatus::Completed);
    assert_eq!(answered.final_answer.as_ref().map(|value| value.text.as_str()), Some("已收到补充：用户补充"));
    assert!(answered.waiting_interactions.is_empty());
    assert_eq!(harness.message_texts(&leader), vec!["ASK_WAIT 请补充信息", "已收到补充：用户补充"]);
    let sidecar = harness.sidecar(&leader);
    assert_eq!(sidecar["prompts"].as_array().map(Vec::len), Some(1));
    assert_eq!(sidecar["ask"]["answer"], json!("用户补充"));
    let snapshot = harness.orchestrator.snapshot(&leader).expect("snapshot");
    assert_eq!(snapshot.last_turn.expect("turn").outcome, TurnOutcome::Completed);
}

#[test]
fn interrupted_batch_turn_continues_with_only_continue_and_roles_are_not_recalled() {
    let harness = Harness::new();
    let leader = harness.create_conversation("首领");
    let role1 = harness.create_conversation("研究员会话");
    let role2 = harness.create_conversation("写作者会话");
    harness.save_graph(&leader_roles_graph(&leader, &role1, &role2));
    let mut driver = harness.driver();
    let run_id = RunId::from("run-continue");

    let interrupted = driver
        .start_and_drive(harness.start(&run_id, "DISPATCH_TWO_WITH_CRASH 开始任务"))
        .expect("drive to interruption");
    assert_eq!(interrupted.run.status, RunStatus::Interrupted);
    assert!(interrupted.final_answer.is_none());

    let leader_prompts_before = harness.prompt_texts(&leader);
    assert_eq!(leader_prompts_before.len(), 2);
    assert_eq!(leader_prompts_before[0], "DISPATCH_TWO_WITH_CRASH 开始任务");
    assert!(leader_prompts_before[1].contains("研究员结果 CRASH_ON_BATCH"));
    assert!(leader_prompts_before[1].contains("写作者结果 CRASH_ON_BATCH"));
    let role1_prompts = harness.prompt_texts(&role1);
    let role2_prompts = harness.prompt_texts(&role2);
    assert_eq!(role1_prompts, vec!["请研究员处理任务 CRASH_ON_BATCH".to_owned()]);
    assert_eq!(role2_prompts, vec!["请写作者处理任务 CRASH_ON_BATCH".to_owned()]);
    let role1_messages_before = harness.message_texts(&role1).len();
    let role2_messages_before = harness.message_texts(&role2).len();
    assert_eq!(role1_messages_before, 2);
    assert_eq!(role2_messages_before, 2);

    let sidecar_before = harness.sidecar(&leader);
    assert_eq!(sidecar_before["crashes"], json!(1));
    assert_eq!(sidecar_before["pids"].as_array().map(Vec::len), Some(1));

    let completed = driver.continue_and_drive(&run_id).expect("continue run");
    assert_eq!(completed.run.status, RunStatus::Completed);
    assert_eq!(completed.final_answer.as_ref().map(|value| value.text.as_str()), Some("继续后完成"));

    let leader_prompts_after = harness.prompt_texts(&leader);
    assert_eq!(leader_prompts_after.len(), 3);
    assert_eq!(leader_prompts_after[2], "继续", "continuation sends only the text 继续");
    assert!(!leader_prompts_after[2].contains("DISPATCH_TWO"));
    assert!(!leader_prompts_after[2].contains("批处理回合"));
    let sidecar_after = harness.sidecar(&leader);
    assert_eq!(sidecar_after["prompts"].as_array().map(Vec::len), Some(3));
    assert_eq!(sidecar_after["pids"].as_array().map(Vec::len), Some(2));

    // Completed role conversations were not re-invoked or appended to.
    assert_eq!(harness.prompt_texts(&role1), role1_prompts);
    assert_eq!(harness.prompt_texts(&role2), role2_prompts);
    assert_eq!(harness.message_texts(&role1).len(), role1_messages_before);
    assert_eq!(harness.message_texts(&role2).len(), role2_messages_before);
    let leader_messages = harness.message_texts(&leader);
    assert_eq!(leader_messages.len(), 6);
    assert_eq!(leader_messages[0], "DISPATCH_TWO_WITH_CRASH 开始任务");
    assert!(leader_messages[2].contains("研究员结果 CRASH_ON_BATCH"));
    assert_eq!(leader_messages[4], "继续");
    assert_eq!(leader_messages[5], "继续后完成");
}

#[test]
fn cancel_attempt_stops_running_turn_and_cleans_state() {
    let harness = Harness::new();
    let leader = harness.create_conversation("取消首领");
    harness.save_graph(&leader_only_graph(&leader));
    let mut engine = harness.new_engine();
    let run_id = RunId::from("run-cancel");
    engine.start(harness.start(&run_id, "SLOW_WAIT 取消测试")).expect("start");
    let request = claim_agent(&mut engine, &run_id);
    let attempt_id = request.attempt_id.clone();
    let mut worker_bridge = harness.bridge.clone();
    let worker_request = request.clone();
    let handle = thread::spawn(move || -> ServiceResult<AgentTurnOutcome> {
        worker_bridge.execute_turn(&worker_request)
    });
    harness.wait_for_prompt(&leader, 1);

    let status = harness
        .bridge
        .cancel_attempt(&request.run_id, &request.node_id, &request.attempt_id)
        .expect("cancel attempt");
    assert!(matches!(status, StopStatus::Requested { .. }), "status={status:?}");

    let outcome = handle.join().expect("join worker").expect("worker result");
    match &outcome {
        AgentTurnOutcome::Interrupted { reason } => assert!(!reason.trim().is_empty()),
        other => panic!("cancel must not report Completed: {other:?}"),
    }
    assert!(harness.bridge.waiting_interaction_ids().is_empty());
    let sidecar = harness.sidecar(&leader);
    assert_eq!(sidecar["aborted"], json!(true));

    let projection =
        engine.deliver_agent_outcome(&run_id, &attempt_id, Ok(outcome)).expect("deliver cancelled outcome");
    assert_ne!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.run.status, RunStatus::Interrupted);
    let snapshot = harness.orchestrator.snapshot(&leader).expect("snapshot");
    let turn_outcome = snapshot.last_turn.expect("last turn").outcome;
    assert_ne!(turn_outcome, TurnOutcome::Completed);
    assert!(matches!(turn_outcome, TurnOutcome::Aborted | TurnOutcome::Interrupted | TurnOutcome::Failed));
    let second = harness
        .bridge
        .cancel_attempt(&request.run_id, &request.node_id, &request.attempt_id)
        .expect("second cancel");
    assert_eq!(second, StopStatus::NoActiveTurn);
}
