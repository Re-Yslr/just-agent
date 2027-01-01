use just_pi::{PiEvent, PiEventKind, ProcessExit};
use just_workbench::{
    TimelineEntry, TimelineEventInput, TimelineFilter, TimelinePhase, TimelineProjector, TimelineStatus,
    filter_timeline, project_timeline,
};
use serde_json::{Value, json};

fn printable_text(text: &str, max_chars: usize) -> bool {
    text.chars().count() <= max_chars
}

fn fixture_inputs() -> (String, Vec<TimelineEventInput>) {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/timeline_events.json")).unwrap();
    let conversation_id = fixture["conversation_id"].as_str().unwrap().to_owned();
    let events = fixture["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let at_ms = item["at_ms"].as_i64().unwrap();
            let mut input = TimelineEventInput::from_raw(at_ms, item["event"].clone());
            if let Some(message_id) = item.get("message_id").and_then(Value::as_str) {
                input = input.with_message_id(message_id);
            }
            input
        })
        .collect();
    (conversation_id, events)
}

#[test]
fn fixture_events_project_to_grouped_timeline_with_tools_files_and_errors() {
    let (conversation_id, events) = fixture_inputs();
    let entries = project_timeline(&conversation_id, &events);

    assert_eq!(entries.len(), 2);
    let first = &entries[0];
    assert_eq!(first.phase, TimelinePhase::Turn);
    assert_eq!(first.title, "第 1 轮");
    assert_eq!(first.status, TimelineStatus::Succeeded);
    assert_eq!(first.started_at, 1_733_300_001_000);
    assert_eq!(first.ended_at, Some(1_733_300_001_210));
    let first_counts = first.counts.expect("turn counts");
    assert_eq!(
        (first_counts.total, first_counts.tools, first_counts.files, first_counts.errors),
        (5, 1, 1, 0)
    );
    assert_eq!(first.children.len(), 5);

    let user = &first.children[0];
    assert_eq!(user.phase, TimelinePhase::UserMessage);
    assert_eq!(user.status, TimelineStatus::Info);
    assert!(user.title.contains("请检查 README 并修复"));
    assert!(user.id.contains("entry-user-1"));

    let thinking = &first.children[1];
    assert_eq!(thinking.phase, TimelinePhase::Thinking);
    assert_eq!(thinking.status, TimelineStatus::Succeeded);
    assert_eq!(thinking.title, "思考：先检查文件，再修复");
    assert_eq!(thinking.started_at, 1_733_300_001_020);
    assert_eq!(thinking.ended_at, Some(1_733_300_001_040));

    let tool = &first.children[2];
    assert_eq!(tool.phase, TimelinePhase::ToolCall);
    assert_eq!(tool.status, TimelineStatus::Succeeded);
    assert_eq!(tool.tool_name.as_deref(), Some("edit"));
    assert_eq!(tool.tool_summary.as_deref(), Some("README.md"));
    assert_eq!(tool.started_at, 1_733_300_001_100);
    assert_eq!(
        tool.ended_at,
        Some(1_733_300_001_125),
        "durationMs=25 must be reflected in started_at/ended_at"
    );
    assert_eq!(tool.ended_at.unwrap() - tool.started_at, 25);
    assert!(tool.error.is_none());

    let file = &first.children[3];
    assert_eq!(file.phase, TimelinePhase::FileChange);
    assert_eq!(file.status, TimelineStatus::Succeeded);
    assert_eq!(file.file_path.as_deref(), Some("README.md"));
    assert_eq!(file.tool_name.as_deref(), Some("edit"));
    assert!(file.title.contains("README.md"));
    assert_eq!(file.started_at, 1_733_300_001_100);
    assert_eq!(file.ended_at, Some(1_733_300_001_125));

    let assistant = &first.children[4];
    assert_eq!(assistant.phase, TimelinePhase::AssistantMessage);
    assert_eq!(assistant.status, TimelineStatus::Succeeded);
    assert!(assistant.title.contains("已修复 README"));

    let second = &entries[1];
    assert_eq!(second.phase, TimelinePhase::Turn);
    assert_eq!(second.title, "第 2 轮");
    assert_eq!(second.status, TimelineStatus::Failed);
    assert_eq!(second.started_at, 1_733_300_002_000);
    assert_eq!(second.ended_at, Some(1_733_300_002_150));
    let second_counts = second.counts.expect("turn counts");
    assert_eq!(
        (second_counts.total, second_counts.tools, second_counts.files, second_counts.errors),
        (3, 1, 0, 2)
    );
    assert_eq!(second.children.len(), 3);
    let failed_tool = &second.children[1];
    assert_eq!(failed_tool.phase, TimelinePhase::ToolCall);
    assert_eq!(failed_tool.status, TimelineStatus::Failed);
    assert_eq!(failed_tool.tool_name.as_deref(), Some("bash"));
    assert!(failed_tool.tool_summary.as_deref().unwrap_or("").contains("cargo test"));
    assert!(failed_tool.error.as_deref().unwrap_or("").contains("测试失败"));
    assert_eq!(failed_tool.ended_at.unwrap() - failed_tool.started_at, 30);
    let error = &second.children[2];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.status, TimelineStatus::Failed);
    assert!(error.title.contains("工具失败后停止执行"));
    assert!(error.error.is_some());

    let mut ids = std::collections::HashSet::new();
    fn collect_ids(entries: &[TimelineEntry], ids: &mut std::collections::HashSet<String>) {
        for entry in entries {
            assert!(ids.insert(entry.id.clone()), "duplicate timeline id: {}", entry.id);
            assert_eq!(entry.conversation_id, "conv-timeline-fixture");
            collect_ids(&entry.children, ids);
        }
    }
    collect_ids(&entries, &mut ids);
}

#[test]
fn filters_keep_matching_entries_and_parent_groups() {
    let (conversation_id, events) = fixture_inputs();
    let entries = project_timeline(&conversation_id, &events);

    assert_eq!(filter_timeline(&entries, TimelineFilter::All), entries);

    let errors = filter_timeline(&entries, TimelineFilter::Errors);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].title, "第 2 轮");
    let error_children: Vec<TimelinePhase> = errors[0].children.iter().map(|entry| entry.phase).collect();
    assert_eq!(error_children, vec![TimelinePhase::ToolCall, TimelinePhase::Error]);
    assert!(errors[0].children.iter().all(|entry| entry.status == TimelineStatus::Failed));

    let files = filter_timeline(&entries, TimelineFilter::Files);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "第 1 轮");
    assert_eq!(files[0].children.len(), 1);
    assert_eq!(files[0].children[0].phase, TimelinePhase::FileChange);
    assert_eq!(files[0].children[0].file_path.as_deref(), Some("README.md"));

    assert_eq!(TimelineFilter::ALL.map(TimelineFilter::label_zh), ["全部", "错误", "文件"]);
}

#[test]
fn projector_rebuild_after_discard_or_clear_is_deterministic() {
    let (conversation_id, events) = fixture_inputs();
    let first = project_timeline(&conversation_id, &events);

    let mut projector = TimelineProjector::new(&conversation_id);
    projector.apply_all(&events);
    assert_eq!(projector.entries(), first.as_slice());
    assert_eq!(projector.filtered(TimelineFilter::Errors), filter_timeline(&first, TimelineFilter::Errors));

    let second = TimelineProjector::project(&conversation_id, &events);
    assert_eq!(first, second);

    projector.clear();
    assert!(projector.entries().is_empty());
    projector.apply_all(&events);
    assert_eq!(projector.entries(), first.as_slice());

    let rebuilt = projector.rebuild(&events);
    assert_eq!(rebuilt, first.as_slice());
    assert_eq!(projector.into_entries(), first);
}

#[test]
fn cancelled_tool_and_turn_are_marked_cancelled_and_rebuildable() {
    let inputs = vec![
        TimelineEventInput::from_raw(1_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            1_005,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "先分析"},
                        {"type": "text", "text": "开始运行"}
                    ]
                }
            }),
        )
        .with_message_id("assistant-cancel"),
        TimelineEventInput::from_raw(
            1_010,
            json!({"type":"tool_execution_start","toolCallId":"call-cancel","toolName":"bash","args":{"command":"sleep 30"}}),
        ),
        TimelineEventInput::from_raw(1_020, json!({"type": "agent_settled", "aborted": true})),
        TimelineEventInput::from_raw(1_030, json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ];

    let first = project_timeline("conv-cancel", &inputs);
    assert_eq!(first.len(), 1);
    let turn = &first[0];
    assert_eq!(turn.phase, TimelinePhase::Turn);
    assert_eq!(turn.status, TimelineStatus::Cancelled);
    assert_eq!(turn.ended_at, Some(1_020));
    assert_eq!(turn.children.len(), 3);
    assert_eq!(turn.children[0].phase, TimelinePhase::Thinking);
    assert_eq!(turn.children[0].title, "思考：先分析");
    assert_eq!(turn.children[1].phase, TimelinePhase::AssistantMessage);
    let tool = &turn.children[2];
    assert_eq!(tool.phase, TimelinePhase::ToolCall);
    assert_eq!(tool.status, TimelineStatus::Cancelled);
    assert_eq!(tool.ended_at, Some(1_020));

    let rebuilt = project_timeline("conv-cancel", &inputs);
    assert_eq!(first, rebuilt);
}

#[test]
fn long_message_is_previewed_not_copied_and_errors_outside_turns_are_filtered() {
    let long_user_text = "用户输入".repeat(300);
    let inputs = vec![
        TimelineEventInput::from_raw(
            500,
            json!({"type":"message_end","message":{"role":"user","content":long_user_text.clone()}}),
        )
        .with_message_id("long-user"),
        TimelineEventInput::from_raw(600, json!({"type":"error","error":"桥接连接超时"})),
    ];
    let entries = project_timeline("conv-preview", &inputs);
    assert_eq!(entries.len(), 2);
    let user = &entries[0];
    assert_eq!(user.phase, TimelinePhase::UserMessage);
    assert!(printable_text(&user.title, 80));
    assert!(user.title.ends_with('…'));
    assert!(!user.title.contains(&long_user_text));
    let error = &entries[1];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.status, TimelineStatus::Failed);
    assert!(error.title.contains("桥接连接超时"));
    assert_eq!(error.error.as_deref(), Some("桥接连接超时"));

    let errors = filter_timeline(&entries, TimelineFilter::Errors);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].phase, TimelinePhase::Error);
    assert!(filter_timeline(&entries, TimelineFilter::Files).is_empty());
}

#[test]
fn provider_error_delta_is_projected_as_error_and_fails_turn() {
    let inputs = vec![
        TimelineEventInput::from_raw(3_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            3_010,
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "error",
                    "reason": "error",
                    "error": {"message": "上游模型返回 529 overloaded"}
                }
            }),
        ),
        TimelineEventInput::from_raw(3_020, json!({"type": "agent_settled", "aborted": false})),
    ];

    let entries = project_timeline("conv-provider-error", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.phase, TimelinePhase::Turn);
    assert_eq!(turn.status, TimelineStatus::Failed);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (1, 0, 0, 1));
    assert_eq!(turn.children.len(), 1);
    let error = &turn.children[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.status, TimelineStatus::Failed);
    assert!(error.title.contains("模型错误"));
    assert!(error.title.contains("529 overloaded"));
    assert!(error.error.as_deref().unwrap_or("").contains("529 overloaded"));
    assert_eq!(error.started_at, 3_010);
    assert_eq!(error.ended_at, Some(3_010));
    assert_eq!(filter_timeline(&entries, TimelineFilter::Errors).len(), 1);
}

#[test]
fn assistant_message_end_error_is_projected_as_error_not_assistant_success() {
    let cases = [
        (
            "conv-assistant-error-message",
            json!({
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": "模型配额已用尽"
            }),
            "模型配额已用尽",
        ),
        (
            "conv-assistant-stop-only",
            json!({
                "role": "assistant",
                "content": "",
                "stopReason": "error",
                "errorMessage": ""
            }),
            "模型调用失败",
        ),
        (
            "conv-assistant-error-message-only",
            json!({
                "role": "assistant",
                "content": [],
                "stopReason": "stop",
                "errorMessage": "上游连接被重置"
            }),
            "上游连接被重置",
        ),
    ];

    for (conversation_id, message, expected_detail) in cases {
        let inputs = vec![
            TimelineEventInput::from_raw(4_000, json!({"type": "turn_start"})),
            TimelineEventInput::from_raw(4_010, json!({"type": "message_end", "message": message}))
                .with_message_id("assistant-error"),
            TimelineEventInput::from_raw(
                4_020,
                json!({"type": "turn_end", "message": {}, "toolResults": []}),
            ),
        ];
        let entries = project_timeline(conversation_id, &inputs);
        assert_eq!(entries.len(), 1, "{conversation_id}");
        let turn = &entries[0];
        assert_eq!(turn.status, TimelineStatus::Failed, "{conversation_id}");
        let counts = turn.counts.expect("turn counts");
        assert_eq!(
            (counts.total, counts.tools, counts.files, counts.errors),
            (1, 0, 0, 1),
            "{conversation_id}"
        );
        assert_eq!(turn.children.len(), 1, "{conversation_id}");
        let error = &turn.children[0];
        assert_eq!(error.phase, TimelinePhase::Error, "{conversation_id}");
        assert_eq!(error.status, TimelineStatus::Failed, "{conversation_id}");
        assert!(error.title.contains("模型错误"), "{conversation_id}");
        assert!(error.title.contains(expected_detail), "{conversation_id}: {}", error.title);
        assert!(error.error.as_deref().unwrap_or("").contains(expected_detail), "{conversation_id}");
        assert!(
            !turn.children.iter().any(|child| child.phase == TimelinePhase::AssistantMessage),
            "model failure must not produce AssistantMessage: {conversation_id}"
        );
        assert_eq!(filter_timeline(&entries, TimelineFilter::Errors).len(), 1, "{conversation_id}");
    }
}

#[test]
fn provider_error_and_assistant_message_end_error_deduplicate_in_same_turn() {
    let inputs = vec![
        TimelineEventInput::from_raw(5_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            5_005,
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
        ),
        TimelineEventInput::from_raw(
            5_010,
            json!({
                "type": "message_update",
                "assistantMessageEvent": {"type": "error", "reason": "error", "error": "先到的流式错误"}
            }),
        ),
        TimelineEventInput::from_raw(
            5_020,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [],
                    "stopReason": "error",
                    "errorMessage": "最终模型错误"
                }
            }),
        )
        .with_message_id("assistant-error-dedup"),
        TimelineEventInput::from_raw(5_030, json!({"type": "agent_settled", "aborted": false})),
    ];

    let entries = project_timeline("conv-model-error-dedup", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.status, TimelineStatus::Failed);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (1, 0, 0, 1));
    assert_eq!(turn.children.len(), 1);
    let error = &turn.children[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert!(error.title.contains("最终模型错误"));
    assert!(error.error.as_deref().unwrap_or("").contains("最终模型错误"));
    assert_eq!(error.ended_at, Some(5_020));
}

#[test]
fn multi_file_apply_patch_projects_each_unique_path_as_file_change() {
    let patch = [
        "*** Begin Patch",
        "*** Update File: src/a.rs",
        "@@",
        "-old",
        "+new",
        "*** Add File: src/b.rs",
        "+added",
        "*** Update File: src/a.rs",
        "@@",
        "-again",
        "+again-new",
        "*** Update File: src/move.rs",
        "*** Move to: src/moved.rs",
        "*** Delete File: src/old.rs",
        "*** End Patch",
    ]
    .join("\n");
    let inputs = vec![
        TimelineEventInput::from_raw(6_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            6_010,
            json!({
                "type": "tool_execution_start",
                "toolCallId": "call-patch",
                "toolName": "apply_patch",
                "args": {"patch": patch}
            }),
        ),
        TimelineEventInput::from_raw(
            6_025,
            json!({
                "type": "tool_execution_end",
                "toolCallId": "call-patch",
                "toolName": "apply_patch",
                "result": {"content": [{"type": "text", "text": "Success"}]},
                "isError": false,
                "durationMs": 15
            }),
        ),
        TimelineEventInput::from_raw(6_040, json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ];

    let entries = project_timeline("conv-multi-patch", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.status, TimelineStatus::Succeeded);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (6, 1, 5, 0));
    let tool = &turn.children[0];
    assert_eq!(tool.phase, TimelinePhase::ToolCall);
    assert_eq!(tool.tool_name.as_deref(), Some("apply_patch"));
    assert_eq!(tool.file_path, None, "ToolCall must not carry file_path");
    let file_paths: Vec<Option<&str>> = turn
        .children
        .iter()
        .filter(|entry| entry.phase == TimelinePhase::FileChange)
        .map(|entry| entry.file_path.as_deref())
        .collect();
    assert_eq!(
        file_paths,
        vec![
            Some("src/a.rs"),
            Some("src/b.rs"),
            Some("src/move.rs"),
            Some("src/moved.rs"),
            Some("src/old.rs")
        ]
    );
    for file in turn.children.iter().filter(|entry| entry.phase == TimelinePhase::FileChange) {
        assert_eq!(file.status, TimelineStatus::Succeeded);
        assert_eq!(file.started_at, 6_010);
        assert_eq!(file.ended_at, Some(6_025));
        assert_eq!(file.tool_name.as_deref(), Some("apply_patch"));
    }
}

#[test]
fn process_exit_error_uses_chinese_exit_code_wording() {
    let input = TimelineEventInput::new(
        7_000,
        PiEvent {
            kind: PiEventKind::ProcessExited(ProcessExit { code: Some(1), success: false }),
            raw: Value::Null,
        },
    );
    let entries = project_timeline("conv-process-exit", &[input]);
    assert_eq!(entries.len(), 1);
    let error = &entries[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.status, TimelineStatus::Failed);
    assert!(error.title.contains("进程异常退出"));
    assert!(error.title.contains("进程退出码：1"));
    assert!(!error.title.contains("Some("));
    assert!(error.error.as_deref().unwrap_or("").contains("进程退出码：1"));
}

fn full_assistant_message(stop_reason: &str, error_message: &str, content: Value) -> Value {
    json!({
        "role": "assistant",
        "content": content,
        "api": "openai-completions",
        "provider": "acme-provider",
        "model": "demo-model",
        "usage": {"input": 12, "output": 3, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 15},
        "stopReason": stop_reason,
        "errorMessage": error_message,
        "timestamp": 1_733_300_000_000i64
    })
}

#[test]
fn provider_error_and_message_end_aborted_are_cancelled_not_error() {
    let aborted = full_assistant_message(
        "aborted",
        "Request was aborted",
        json!([{"type": "text", "text": "这段正文不应成为错误摘要"}]),
    );
    let delta = json!({
        "type": "message_update",
        "assistantMessageEvent": {
            "type": "error",
            "reason": "aborted",
            "error": aborted.clone()
        }
    });
    let end = json!({"type": "message_end", "message": aborted});

    for (conversation_id, ending) in [
        ("conv-aborted-settled", json!({"type": "agent_settled", "aborted": true})),
        ("conv-aborted-turn-end", json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ] {
        let inputs = vec![
            TimelineEventInput::from_raw(8_000, json!({"type": "turn_start"})),
            TimelineEventInput::from_raw(
                8_005,
                json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            ),
            TimelineEventInput::from_raw(8_010, delta.clone()),
            TimelineEventInput::from_raw(8_020, end.clone()),
            TimelineEventInput::from_raw(8_030, ending),
        ];
        let entries = project_timeline(conversation_id, &inputs);
        assert_eq!(entries.len(), 1, "{conversation_id}");
        let turn = &entries[0];
        assert_eq!(turn.status, TimelineStatus::Cancelled, "{conversation_id}");
        let counts = turn.counts.expect("turn counts");
        assert_eq!(
            (counts.total, counts.tools, counts.files, counts.errors),
            (0, 0, 0, 0),
            "{conversation_id}"
        );
        assert!(
            turn.children.is_empty(),
            "aborted model stream must not create Error/AssistantMessage: {conversation_id}: {:?}",
            turn.children
        );
    }
}

#[test]
fn provider_error_delta_extracts_error_message_from_full_assistant_payload() {
    let assistant = full_assistant_message(
        "error",
        "真实模型配额已耗尽",
        json!([{"type": "text", "text": "流式正文绝不应成为错误摘要"}]),
    );
    let inputs = vec![
        TimelineEventInput::from_raw(9_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            9_010,
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "error",
                    "reason": "error",
                    "error": assistant
                }
            }),
        ),
        TimelineEventInput::from_raw(9_020, json!({"type": "agent_settled", "aborted": false})),
    ];

    let entries = project_timeline("conv-provider-full-payload-delta", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.status, TimelineStatus::Failed);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (1, 0, 0, 1));
    assert_eq!(turn.children.len(), 1);
    let error = &turn.children[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.status, TimelineStatus::Failed);
    assert_eq!(error.title, "模型错误：真实模型配额已耗尽");
    assert_eq!(error.error.as_deref(), Some("真实模型配额已耗尽"));
    let visible = format!("{}{}", error.title, error.error.as_deref().unwrap_or(""));
    assert!(!visible.contains('{'), "raw JSON must not leak: {visible}");
    assert!(!visible.contains("\"api\""), "api field must not leak: {visible}");
    assert!(!visible.contains("acme-provider"), "provider must not leak: {visible}");
    assert!(!visible.contains("demo-model"), "model must not leak: {visible}");
    assert!(!visible.contains("timestamp"), "timestamp must not leak: {visible}");
    assert!(!visible.contains("流式正文"), "assistant content must not become error: {visible}");
}

#[test]
fn assistant_message_end_full_error_payload_extracts_only_error_message() {
    let assistant = full_assistant_message("error", "真实模型配额已耗尽", json!([]));
    let inputs = vec![
        TimelineEventInput::from_raw(10_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(10_010, json!({"type": "message_end", "message": assistant}))
            .with_message_id("assistant-full-error-payload"),
        TimelineEventInput::from_raw(10_020, json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ];

    let entries = project_timeline("conv-assistant-full-payload-error", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.status, TimelineStatus::Failed);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (1, 0, 0, 1));
    assert_eq!(turn.children.len(), 1);
    let error = &turn.children[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.title, "模型错误：真实模型配额已耗尽");
    assert_eq!(error.error.as_deref(), Some("真实模型配额已耗尽"));
    assert!(
        !turn.children.iter().any(|child| child.phase == TimelinePhase::AssistantMessage),
        "model failure must not produce AssistantMessage"
    );
    let visible = format!("{}{}", error.title, error.error.as_deref().unwrap_or(""));
    assert!(!visible.contains('{'), "raw JSON must not leak: {visible}");
    assert!(!visible.contains("\"api\""), "api field must not leak: {visible}");
    assert!(!visible.contains("acme-provider"), "provider must not leak: {visible}");
    assert!(!visible.contains("timestamp"), "timestamp must not leak: {visible}");
}

#[test]
fn provider_error_full_payload_and_message_end_deduplicate_to_single_sanitized_error() {
    let delta_assistant = full_assistant_message(
        "error",
        "真实模型配额已耗尽",
        json!([{"type": "text", "text": "部分流式正文"}]),
    );
    let end_assistant = full_assistant_message("error", "真实模型配额已耗尽", json!([]));
    let inputs = vec![
        TimelineEventInput::from_raw(11_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            11_005,
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
        ),
        TimelineEventInput::from_raw(
            11_010,
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "error",
                    "reason": "error",
                    "error": delta_assistant
                }
            }),
        ),
        TimelineEventInput::from_raw(11_020, json!({"type": "message_end", "message": end_assistant}))
            .with_message_id("assistant-full-error-dedup"),
        TimelineEventInput::from_raw(11_030, json!({"type": "agent_settled", "aborted": false})),
    ];

    let entries = project_timeline("conv-full-error-dedup", &inputs);
    assert_eq!(entries.len(), 1);
    let turn = &entries[0];
    assert_eq!(turn.status, TimelineStatus::Failed);
    let counts = turn.counts.expect("turn counts");
    assert_eq!((counts.total, counts.tools, counts.files, counts.errors), (1, 0, 0, 1));
    assert_eq!(turn.children.len(), 1, "same model failure must be deduplicated");
    let error = &turn.children[0];
    assert_eq!(error.phase, TimelinePhase::Error);
    assert_eq!(error.title, "模型错误：真实模型配额已耗尽");
    assert_eq!(error.error.as_deref(), Some("真实模型配额已耗尽"));
    assert_eq!(error.ended_at, Some(11_020), "final message_end detail/time should win");
    let visible = format!("{}{}", error.title, error.error.as_deref().unwrap_or(""));
    assert!(!visible.contains('{'), "raw JSON must not leak: {visible}");
    assert!(!visible.contains("部分流式正文"), "content must not leak: {visible}");
    assert!(!visible.contains("acme-provider"), "provider must not leak: {visible}");
}
