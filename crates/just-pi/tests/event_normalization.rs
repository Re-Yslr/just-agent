use just_pi::{
    AutoRetryEvent, CompactionEvent, InteractionKind, MessageDelta, PiEvent, PiEventKind, RunState,
};
use serde_json::json;

#[test]
fn message_update_text_and_thinking_deltas_are_normalized() {
    let raw = json!({
        "type": "message_update",
        "usage": {"input": 1},
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "你好"}
    });
    let event = PiEvent::from_value(raw.clone());
    match &event.kind {
        PiEventKind::MessageDelta(MessageDelta::Text { content_index, delta }) => {
            assert_eq!(*content_index, 0);
            assert_eq!(delta, "你好");
        }
        other => panic!("expected text delta, got {other:?}"),
    }
    assert_eq!(event.raw, raw, "raw 必须原样保留（含 usage）");

    let thinking = PiEvent::from_value(json!({
        "type": "message_update",
        "assistantMessageEvent": {"type": "thinking_delta", "contentIndex": 1, "delta": "想"}
    }));
    assert!(matches!(
        thinking.kind,
        PiEventKind::MessageDelta(MessageDelta::Thinking { content_index: 1, .. })
    ));
}

#[test]
fn message_update_block_and_toolcall_subtypes_are_normalized() {
    let cases = [
        (json!({"type":"text_start","contentIndex":0}), "text_start"),
        (json!({"type":"text_end","contentIndex":0,"content":"hi"}), "text_end"),
        (json!({"type":"thinking_start","contentIndex":1}), "thinking_start"),
        (json!({"type":"thinking_end","contentIndex":1,"content":"hmm"}), "thinking_end"),
        (json!({"type":"toolcall_start","contentIndex":2,"id":"c1","toolName":"bash"}), "toolcall_start"),
        (json!({"type":"toolcall_delta","contentIndex":2,"delta":"{}"}), "toolcall_delta"),
        (json!({"type":"toolcall_end","contentIndex":2,"toolCall":{"id":"c1"}}), "toolcall_end"),
    ];
    for (nested, name) in cases {
        let event = PiEvent::from_value(json!({"type":"message_update","assistantMessageEvent":nested}));
        assert!(matches!(event.kind, PiEventKind::MessageDelta(_)), "{name}");
    }
    let unknown = PiEvent::from_value(json!({
        "type": "message_update",
        "assistantMessageEvent": {"type": "future_delta"}
    }));
    assert!(matches!(
        unknown.kind,
        PiEventKind::MessageDelta(MessageDelta::Other { ref event_type }) if event_type == "future_delta"
    ));
}

#[test]
fn tool_lifecycle_is_normalized() {
    let start = PiEvent::from_value(json!({
        "type":"tool_execution_start","toolCallId":"call-1","toolName":"bash","args":{"command":"ls"}
    }));
    match start.kind {
        PiEventKind::ToolStart { tool_call_id, tool_name, args } => {
            assert_eq!(tool_call_id, "call-1");
            assert_eq!(tool_name, "bash");
            assert_eq!(args["command"], "ls");
        }
        other => panic!("{other:?}"),
    }

    let update = PiEvent::from_value(json!({
        "type":"tool_execution_update","toolCallId":"call-1","toolName":"bash","args":{},"partialResult":{"content":[]}
    }));
    assert!(matches!(update.kind, PiEventKind::ToolUpdate { .. }));

    let end = PiEvent::from_value(json!({
        "type":"tool_execution_end","toolCallId":"call-1","toolName":"bash","result":{"content":[]},"isError":true,"durationMs":12
    }));
    match end.kind {
        PiEventKind::ToolEnd { is_error, duration_ms, .. } => {
            assert!(is_error);
            assert_eq!(duration_ms, Some(12));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn agent_end_is_not_terminal_but_agent_settled_is() {
    let end = PiEvent::from_value(json!({"type":"agent_end","messages":[],"willRetry":true}));
    match &end.kind {
        PiEventKind::RunState(RunState::AgentEnd { will_retry }) => assert!(*will_retry),
        other => panic!("{other:?}"),
    }
    assert!(!end.is_run_terminal(), "agent_end 不是终态（还可能重试）");

    let settled = PiEvent::from_value(json!({"type":"agent_settled","aborted":false}));
    match &settled.kind {
        PiEventKind::RunState(RunState::AgentSettled { aborted }) => assert!(!aborted),
        other => panic!("{other:?}"),
    }
    assert!(settled.is_run_terminal(), "agent_settled 才是真结束");

    assert!(matches!(
        PiEvent::from_value(json!({"type":"agent_start"})).kind,
        PiEventKind::RunState(RunState::AgentStart)
    ));
    assert!(matches!(
        PiEvent::from_value(json!({"type":"turn_start"})).kind,
        PiEventKind::RunState(RunState::TurnStart)
    ));
}

#[test]
fn retry_compaction_and_queue_events_are_normalized() {
    let retry = PiEvent::from_value(json!({
        "type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":2000,"errorMessage":"529"
    }));
    match retry.kind {
        PiEventKind::AutoRetry(AutoRetryEvent::Start { attempt, max_attempts, delay_ms, error_message }) => {
            assert_eq!((attempt, max_attempts, delay_ms), (1, 3, 2000));
            assert_eq!(error_message, "529");
        }
        other => panic!("{other:?}"),
    }
    let retry_end =
        PiEvent::from_value(json!({"type":"auto_retry_end","success":false,"attempt":2,"finalError":"boom"}));
    match retry_end.kind {
        PiEventKind::AutoRetry(AutoRetryEvent::End { success, final_error, .. }) => {
            assert!(!success);
            assert_eq!(final_error.as_deref(), Some("boom"));
        }
        other => panic!("{other:?}"),
    }

    let start = PiEvent::from_value(json!({"type":"compaction_start","reason":"threshold"}));
    assert!(matches!(start.kind, PiEventKind::Compaction(CompactionEvent::Start { .. })));
    let end = PiEvent::from_value(json!({
        "type":"compaction_end","reason":"threshold","result":{"summary":"s"},"aborted":false,"willRetry":true
    }));
    match end.kind {
        PiEventKind::Compaction(CompactionEvent::End { will_retry, .. }) => assert!(will_retry),
        other => panic!("{other:?}"),
    }

    let queue = PiEvent::from_value(json!({"type":"queue_update","steering":["a"],"followUp":["b"]}));
    match queue.kind {
        PiEventKind::QueueUpdate(q) => {
            assert_eq!(q.steering, vec![json!("a")]);
            assert_eq!(q.follow_up, vec![json!("b")]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn unknown_events_and_unknown_fields_are_preserved() {
    let raw = json!({"type":"future_event","payload":{"x":1},"extra":true});
    let event = PiEvent::from_value(raw.clone());
    assert!(matches!(event.kind, PiEventKind::Unknown { ref event_type } if event_type == "future_event"));
    assert_eq!(event.raw, raw);

    let ms = PiEvent::from_value(json!({
        "type":"message_start","message":{"role":"assistant","content":[]},"brandNewField":42
    }));
    assert_eq!(ms.raw["brandNewField"], json!(42));
}

#[test]
fn extension_ui_request_becomes_interaction_request() {
    let request = PiEvent::from_value(json!({
        "type":"extension_ui_request","id":"u-1","method":"confirm","title":"Clear?","message":"All lost","timeout":5000
    }));
    match request.kind {
        PiEventKind::Interaction(interaction) => {
            assert_eq!(interaction.id, "u-1");
            assert_eq!(interaction.method, "confirm");
            assert!(interaction.expects_response());
            match interaction.kind {
                InteractionKind::Confirm { title, message, timeout_ms } => {
                    assert_eq!(title, "Clear?");
                    assert_eq!(message, "All lost");
                    assert_eq!(timeout_ms, Some(5000));
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }

    let notify = PiEvent::from_value(json!({
        "type":"extension_ui_request","id":"u-2","method":"notify","message":"hi","notifyType":"warning"
    }));
    match notify.kind {
        PiEventKind::Interaction(i) => assert!(!i.expects_response()),
        other => panic!("{other:?}"),
    }
}
