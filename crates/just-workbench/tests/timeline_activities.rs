//! JA-25 时间线活动覆盖：思考/子智能体/压缩/编辑/读取/写入/一般工具/Shell/上下文注入/技能/操作电脑。

use just_workbench::{
    TimelineActivity, TimelineEntry, TimelineEventInput, TimelinePhase, TimelineProjector, TimelineStatus,
    project_timeline,
};
use serde_json::{Value, json};

fn project(events: &[TimelineEventInput]) -> Vec<TimelineEntry> {
    project_timeline("conv-activities", events)
}

fn find_activity(entries: &[TimelineEntry], activity: TimelineActivity) -> &TimelineEntry {
    fn walk(entries: &[TimelineEntry], activity: TimelineActivity) -> Option<&TimelineEntry> {
        for entry in entries {
            if entry.activity == Some(activity) {
                return Some(entry);
            }
            if let Some(found) = walk(&entry.children, activity) {
                return Some(found);
            }
        }
        None
    }
    walk(entries, activity).unwrap_or_else(|| panic!("缺少活动 {activity:?}"))
}

fn tool_pair(
    at: i64,
    id: &str,
    name: &str,
    args: Value,
    result: Value,
    is_error: bool,
) -> Vec<TimelineEventInput> {
    vec![
        TimelineEventInput::from_raw(
            at,
            json!({"type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": args}),
        ),
        TimelineEventInput::from_raw(
            at + 10,
            json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name, "result": result, "isError": is_error, "durationMs": 10}),
        ),
    ]
}

#[test]
fn every_pi_producible_activity_projects_with_category_details_and_expand_hints() {
    let mut events = vec![
        TimelineEventInput::from_raw(1_000, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            1_010,
            json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_start", "contentIndex": 0}}),
        ),
        TimelineEventInput::from_raw(
            1_011,
            json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "contentIndex": 0, "delta": "先分析问题"}}),
        ),
        TimelineEventInput::from_raw(
            1_012,
            json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_end", "contentIndex": 0, "content": "先分析问题"}}),
        ),
        TimelineEventInput::from_raw(
            1_020,
            json!({"type": "message_end", "message": {"role": "user", "content": "请审阅代码"}}),
        ),
    ];
    // 一般工具调用
    events.extend(tool_pair(
        1_100,
        "call-generic",
        "web_fetch",
        json!({"url": "https://example.invalid/doc"}),
        json!({"content": [{"type": "text", "text": "抓取结果"}]}),
        false,
    ));
    // 子智能体（task）
    events.extend(tool_pair(
        1_200,
        "call-subagent",
        "task",
        json!({"agent": "researcher", "description": "调研会话平台"}),
        json!({"content": [{"type": "text", "text": "子智能体完成调研"}]}),
        false,
    ));
    // 编辑
    events.extend(tool_pair(
        1_300,
        "call-edit",
        "edit",
        json!({"path": "src/lib.rs", "oldText": "a", "newText": "b"}),
        json!({"content": [{"type": "text", "text": "已编辑"}]}),
        false,
    ));
    // 写入
    events.extend(tool_pair(
        1_400,
        "call-write",
        "write",
        json!({"path": "notes/out.md", "content": "hello"}),
        json!({"content": [{"type": "text", "text": "已写入"}]}),
        false,
    ));
    // 读取
    events.extend(tool_pair(
        1_500,
        "call-read",
        "read",
        json!({"path": "README.md", "offset": 1}),
        json!({"content": [{"type": "text", "text": "文件内容"}]}),
        false,
    ));
    // Shell 命令（失败也保留错误载荷）
    events.extend(tool_pair(
        1_600,
        "call-shell",
        "bash",
        json!({"command": "cargo test -p just-workbench"}),
        json!({"content": [{"type": "text", "text": "3 failed"}]}),
        true,
    ));
    // 操作电脑
    events.extend(tool_pair(
        1_700,
        "call-computer",
        "computer",
        json!({"action": "screenshot", "coordinate": [10, 20]}),
        json!({"content": [{"type": "text", "text": "已截图"}]}),
        false,
    ));
    // 压缩（start + end）
    events.push(TimelineEventInput::from_raw(
        1_800,
        json!({"type": "compaction_start", "reason": "threshold"}),
    ));
    events.push(TimelineEventInput::from_raw(
        1_820,
        json!({"type": "compaction_end", "reason": "threshold", "result": {"summary": "压缩后的摘要", "tokensBefore": 9000}, "aborted": false, "willRetry": false}),
    ));
    // 上下文注入（entry_appended custom_message；重复 id 不应重复条目）
    let injected = json!({"type": "entry_appended", "entry": {"type": "custom_message", "id": "cm-1", "customType": "just-context", "content": "注入的上下文内容", "details": {"source": "workflow"}}});
    events.push(TimelineEventInput::from_raw(1_900, injected.clone()));
    events.push(TimelineEventInput::from_raw(1_901, injected));
    // 使用技能（pi /skill: 展开块在 user 消息里）
    events.push(TimelineEventInput::from_raw(
        2_000,
        json!({"type": "message_end", "message": {"role": "user", "content": "<skill name=\"review\" location=\"C:/skills/review/SKILL.md\">\n审阅技能正文\n</skill>\n\n请审阅这段代码"}}),
    ));
    events.push(TimelineEventInput::from_raw(2_050, json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "审阅完成"}]}})));
    events.push(TimelineEventInput::from_raw(
        2_060,
        json!({"type": "turn_end", "message": {}, "toolResults": []}),
    ));

    let entries = project(&events);
    assert_eq!(entries.len(), 1, "一条轮次");
    let turn = &entries[0];
    assert_eq!(turn.phase, TimelinePhase::Turn);
    assert_eq!(turn.activity, Some(TimelineActivity::Turn));
    assert_eq!(turn.turn, Some(1));
    assert!(turn.expandable);
    assert!(turn.default_expanded, "轮次建议默认展开");
    let first_child = &turn.children[0];
    assert_eq!(first_child.turn, Some(1), "子项带轮次");

    // 思考
    let thinking = find_activity(&entries, TimelineActivity::Thinking);
    assert_eq!(thinking.phase, TimelinePhase::Thinking);
    assert_eq!(thinking.category_label_zh(), "思考");
    assert_eq!(thinking.details.output.as_deref(), Some("先分析问题"));
    assert!(thinking.expandable);
    assert!(!thinking.default_expanded);
    assert_eq!(thinking.turn, Some(1));

    // 一般工具调用
    let generic = find_activity(&entries, TimelineActivity::ToolCall);
    assert_eq!(generic.phase, TimelinePhase::ToolCall);
    assert_eq!(generic.tool_name.as_deref(), Some("web_fetch"));
    assert_eq!(generic.details.input.as_ref().unwrap()["url"], "https://example.invalid/doc");
    assert_eq!(generic.details.output.as_deref(), Some("抓取结果"));
    assert_eq!(generic.details.source.as_deref(), Some("web_fetch"));
    assert_eq!(generic.category_label_zh(), "工具调用");

    // 子智能体
    let subagent = find_activity(&entries, TimelineActivity::Subagent);
    assert_eq!(subagent.phase, TimelinePhase::ToolCall);
    assert_eq!(subagent.tool_name.as_deref(), Some("task"));
    assert_eq!(subagent.details.agent.as_deref(), Some("researcher"));
    assert_eq!(subagent.details.output.as_deref(), Some("子智能体完成调研"));
    assert!(subagent.details.input.is_some());
    assert_eq!(subagent.category_label_zh(), "子智能体");

    // 编辑 + 文件改动子项
    let edit = find_activity(&entries, TimelineActivity::Edit);
    assert_eq!(edit.phase, TimelinePhase::ToolCall, "工具 phase 保持 ToolCall 兼容");
    assert_eq!(edit.activity, Some(TimelineActivity::Edit));
    assert_eq!(edit.details.files, vec!["src/lib.rs".to_owned()]);
    assert_eq!(edit.details.input.as_ref().unwrap()["path"], "src/lib.rs");
    assert_eq!(edit.details.output.as_deref(), Some("已编辑"));
    let edit_file = turn
        .children
        .iter()
        .find(|child| {
            child.phase == TimelinePhase::FileChange && child.file_path.as_deref() == Some("src/lib.rs")
        })
        .expect("edit 派生的文件改动条目");
    assert_eq!(edit_file.details.files, vec!["src/lib.rs".to_owned()]);
    assert_eq!(edit_file.activity, Some(TimelineActivity::FileChange));
    assert!(edit_file.expandable);

    // 写入
    let write = find_activity(&entries, TimelineActivity::Write);
    assert_eq!(write.tool_name.as_deref(), Some("write"));
    assert_eq!(write.details.files, vec!["notes/out.md".to_owned()]);
    assert_eq!(write.details.input.as_ref().unwrap()["content"], "hello");

    // 读取
    let read = find_activity(&entries, TimelineActivity::Read);
    assert_eq!(read.tool_name.as_deref(), Some("read"));
    assert_eq!(read.details.input.as_ref().unwrap()["path"], "README.md");
    assert_eq!(read.details.output.as_deref(), Some("文件内容"));

    // Shell
    let shell = find_activity(&entries, TimelineActivity::Shell);
    assert_eq!(shell.tool_name.as_deref(), Some("bash"));
    assert_eq!(shell.details.command.as_deref(), Some("cargo test -p just-workbench"));
    assert_eq!(shell.details.output.as_deref(), Some("3 failed"));
    assert!(shell.details.error.as_deref().unwrap_or("").contains("3 failed"));
    assert_eq!(shell.status, TimelineStatus::Failed);
    assert!(shell.expandable);

    // 操作电脑
    let computer = find_activity(&entries, TimelineActivity::ComputerUse);
    assert_eq!(computer.tool_name.as_deref(), Some("computer"));
    assert_eq!(computer.details.input.as_ref().unwrap()["action"], "screenshot");
    assert_eq!(computer.details.output.as_deref(), Some("已截图"));

    // 压缩
    let compaction = find_activity(&entries, TimelineActivity::Compaction);
    assert_eq!(compaction.phase, TimelinePhase::Compaction);
    assert_eq!(compaction.status, TimelineStatus::Succeeded);
    assert_eq!(compaction.title, "压缩上下文：threshold");
    assert_eq!(compaction.details.source.as_deref(), Some("threshold"));
    assert_eq!(compaction.details.output.as_deref(), Some("压缩后的摘要"));
    assert_eq!(compaction.details.payload.as_ref().unwrap()["tokensBefore"], 9000);
    assert_eq!(compaction.started_at, 1_800);
    assert_eq!(compaction.ended_at, Some(1_820));
    assert!(compaction.expandable);
    assert!(!compaction.default_expanded);

    // 上下文注入（重复 id 只出现一次）
    let injections: Vec<&TimelineEntry> =
        turn.children.iter().filter(|entry| entry.phase == TimelinePhase::ContextInjection).collect();
    assert_eq!(injections.len(), 1);
    let injection = injections[0];
    assert_eq!(injection.activity, Some(TimelineActivity::ContextInjection));
    assert_eq!(injection.status, TimelineStatus::Succeeded);
    assert_eq!(injection.details.source.as_deref(), Some("just-context"));
    assert_eq!(injection.details.output.as_deref(), Some("注入的上下文内容"));
    assert_eq!(injection.details.payload.as_ref().unwrap()["source"], "workflow");
    assert!(injection.title.starts_with("上下文注入："));
    assert!(injection.expandable);
    assert!(!injection.default_expanded);

    // 使用技能（独立条目 + 用户消息保留）
    let skill = find_activity(&entries, TimelineActivity::Skill);
    assert_eq!(skill.phase, TimelinePhase::Skill);
    assert_eq!(skill.title, "使用技能：review");
    assert_eq!(skill.details.skill.as_deref(), Some("review"));
    assert_eq!(skill.details.source.as_deref(), Some("C:/skills/review/SKILL.md"));
    assert!(skill.details.output.as_deref().unwrap_or("").contains("审阅技能正文"));
    assert!(skill.expandable);
    let skill_user = turn
        .children
        .iter()
        .find(|entry| {
            entry.phase == TimelinePhase::UserMessage
                && entry.details.output.as_deref().unwrap_or("").contains("请审阅这段代码")
        })
        .expect("用户消息");
    assert!(skill_user.details.output.as_deref().unwrap_or("").contains("<skill name=\"review\""));
    assert!(skill_user.expandable);

    // 助手消息也带详情/类别
    let assistant = find_activity(&entries, TimelineActivity::AssistantMessage);
    assert_eq!(assistant.details.output.as_deref(), Some("审阅完成"));
    assert_eq!(assistant.category_label_zh(), "助手消息");

    // 稳定 id 与确定性重建
    let rebuilt = project(&events);
    assert_eq!(rebuilt, entries);
    let mut projector = TimelineProjector::new("conv-activities");
    projector.apply_all(&events);
    assert_eq!(projector.entries(), entries.as_slice());
}

#[test]
fn compaction_aborted_and_failed_variants_are_marked() {
    let aborted = project(&[
        TimelineEventInput::from_raw(10, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(20, json!({"type": "compaction_start", "reason": "manual"})),
        TimelineEventInput::from_raw(
            30,
            json!({"type": "compaction_end", "reason": "manual", "aborted": true}),
        ),
    ]);
    let compaction = find_activity(&aborted, TimelineActivity::Compaction);
    assert_eq!(compaction.status, TimelineStatus::Cancelled);
    assert_eq!(compaction.ended_at, Some(30));
    assert!(compaction.error.is_none());

    let failed = project(&[
        TimelineEventInput::from_raw(10, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(20, json!({"type": "compaction_start", "reason": "overflow"})),
        TimelineEventInput::from_raw(
            30,
            json!({"type": "compaction_end", "reason": "overflow", "errorMessage": "摘要模型不可用"}),
        ),
    ]);
    let compaction = find_activity(&failed, TimelineActivity::Compaction);
    assert_eq!(compaction.status, TimelineStatus::Failed);
    assert!(compaction.error.as_deref().unwrap_or("").contains("摘要模型不可用"));
    assert!(compaction.details.error.as_deref().unwrap_or("").contains("摘要模型不可用"));
}

#[test]
fn error_entries_are_default_expanded_and_tool_phase_stays_compatible() {
    let entries = project(&[
        TimelineEventInput::from_raw(100, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(110, json!({"type": "error", "error": "桥接连接超时"})),
        TimelineEventInput::from_raw(120, json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ]);
    let turn = &entries[0];
    let error = turn.children.iter().find(|entry| entry.phase == TimelinePhase::Error).expect("error entry");
    assert_eq!(error.activity, Some(TimelineActivity::Error));
    assert!(error.expandable);
    assert!(error.default_expanded);
    assert_eq!(error.details.error.as_deref(), error.error.as_deref());
}

#[test]
fn legacy_timeline_entry_json_without_new_fields_deserializes() {
    let legacy = json!({
        "id": "conv-1:tool:call-1",
        "conversation_id": "conv-1",
        "phase": "tool_call",
        "title": "工具：bash",
        "status": "succeeded",
        "started_at": 100,
        "ended_at": 110,
        "tool_name": "bash",
        "tool_summary": "echo hi",
        "file_path": null,
        "error": null,
        "counts": null,
        "children": []
    });
    let entry: TimelineEntry = serde_json::from_value(legacy).expect("legacy entry");
    assert_eq!(entry.phase, TimelinePhase::ToolCall);
    assert_eq!(entry.activity, None);
    assert_eq!(entry.turn, None);
    assert!(entry.details.is_empty());
    assert!(!entry.expandable);
    assert!(!entry.default_expanded);
    assert_eq!(entry.category_label_zh(), "工具");
    // 新条目可往返序列化。
    let new_entries = project(&[
        TimelineEventInput::from_raw(1, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            2,
            json!({"type": "entry_appended", "entry": {"type": "custom_message", "id": "cm-9", "customType": "ctx", "content": "注入"}}),
        ),
        TimelineEventInput::from_raw(3, json!({"type": "turn_end", "message": {}, "toolResults": []})),
    ]);
    let json = serde_json::to_value(&new_entries).unwrap();
    assert_eq!(serde_json::from_value::<Vec<TimelineEntry>>(json).unwrap(), new_entries);
}

#[test]
fn long_details_are_bounded() {
    let long = "长".repeat(5000);
    let entries = project(&[
        TimelineEventInput::from_raw(1, json!({"type": "turn_start"})),
        TimelineEventInput::from_raw(
            2,
            json!({"type": "message_end", "message": {"role": "user", "content": long}}),
        ),
    ]);
    let user = &entries[0].children[0];
    assert!(user.title.chars().count() <= 80);
    let output = user.details.output.as_deref().unwrap();
    assert!(output.chars().count() <= 4000, "详情有界: {}", output.chars().count());
    assert!(output.ends_with('…'));
}
