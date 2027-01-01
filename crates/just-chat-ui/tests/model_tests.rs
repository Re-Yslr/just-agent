//! just-chat-ui 纯模型单元测试（无需 GPUI 窗口/GPU/网络）。

use std::time::Duration;

use just_chat_ui::{
    ChatOptions, ChatPreferences, ChatUiModel, ComposerMenu, ComposerMode, ContentBlock, code_block_label,
    friendly_tool_name, parse_code_blocks, thinking_label_zh, tool_status_label_zh,
};
use just_contracts::{
    ApprovalStatus, ConversationMeta, ConversationStatus, ModelSpec, PermissionPreset, PromptMode,
    PromptPreset, ProviderApi, ProviderProfile, ServiceError, ThinkingLevel,
};
use just_session::{
    EntryStatus, MessageRole, NoticeLevel, PendingApproval, PendingInteraction, SessionEvent,
    SessionEventKind, SessionOptions, SessionSnapshot, ToolStatus, TranscriptEntry, TurnOutcome, TurnReport,
};
use just_settings::ToolKind;

fn options() -> ChatOptions {
    ChatOptions {
        models: vec![
            ModelSpec {
                id: "model-a".to_owned(),
                provider_id: "provider-1".to_owned(),
                name: "模型甲".to_owned(),
                model_id: "good-model-a".to_owned(),
                context_window: 128_000,
                max_output_tokens: 8_000,
                input: Vec::new(),
                reasoning_levels: vec![
                    ThinkingLevel::Off,
                    ThinkingLevel::Low,
                    ThinkingLevel::Medium,
                    ThinkingLevel::High,
                ],
                enabled: true,
                created_at: 0,
                updated_at: 0,
            },
            ModelSpec {
                id: "model-d".to_owned(),
                provider_id: "provider-1".to_owned(),
                name: "低推理模型".to_owned(),
                model_id: "good-model-d".to_owned(),
                context_window: 64_000,
                max_output_tokens: 4_000,
                input: Vec::new(),
                reasoning_levels: vec![ThinkingLevel::Off, ThinkingLevel::Low],
                enabled: true,
                created_at: 0,
                updated_at: 0,
            },
        ],
        providers: Vec::new(),
        prompt_presets: vec![
            PromptPreset::pi_default(),
            PromptPreset {
                id: "preset-custom".to_owned(),
                name: "中文简洁".to_owned(),
                description: "测试预设".to_owned(),
                text: "始终使用简体中文。".to_owned(),
                mode: PromptMode::Append,
                is_builtin: false,
                created_at: 0,
                updated_at: 0,
            },
        ],
        effective_prompt_preset_id: "preset-custom".to_owned(),
        default_permission: PermissionPreset::FullAccess,
    }
}

fn snapshot(entries: Vec<TranscriptEntry>, status: ConversationStatus) -> SessionSnapshot {
    SessionSnapshot {
        conversation: ConversationMeta {
            id: "conv-1".to_owned(),
            workspace_id: Some("ws-1".to_owned()),
            title: "测试对话".to_owned(),
            session_path: Some("session.jsonl".to_owned()),
            prompt_preset_id: Some("preset-custom".to_owned()),
            model_ref: Some("model-d".to_owned()),
            thinking: Some("low".to_owned()),
            permission: PermissionPreset::WorkspaceWrite,
            computer_use: false,
            origin: just_contracts::ConversationOrigin::Main,
            pinned: false,
            archived: false,
            status,
            created_at: 0,
            updated_at: 0,
            unread: false,
            last_turn_outcome: None,
        },
        entries,
        status,
        last_turn: None,
        pending_interactions: Vec::new(),
        latest_event_seq: 5,
        process_running: false,
        goal: None,
        rewind: Default::default(),
    }
}

fn pending(id: &str, created_at: i64, method: &str) -> PendingInteraction {
    PendingInteraction {
        conversation_id: "conv-1".to_owned(),
        interaction_id: id.to_owned(),
        method: method.to_owned(),
        title: match method {
            "input" => "请输入项目名",
            "select" => "选择发布渠道",
            "confirm" => "确认操作",
            _ => "任务",
        }
        .to_owned(),
        message: "请补充信息".to_owned(),
        options: if method == "select" {
            vec!["稳定版".to_owned(), "预览版".to_owned()]
        } else {
            Vec::new()
        },
        placeholder: if method == "input" { Some("例如 demo".to_owned()) } else { None },
        prefill: if method == "editor" { Some("预填正文".to_owned()) } else { None },
        timeout_ms: None,
        approval: None,
        created_at,
    }
}

fn approval_pending(id: &str, created_at: i64) -> PendingInteraction {
    PendingInteraction {
        conversation_id: "conv-1".to_owned(),
        interaction_id: id.to_owned(),
        method: "confirm".to_owned(),
        title: "权限确认".to_owned(),
        message: String::new(),
        options: Vec::new(),
        placeholder: None,
        prefill: None,
        timeout_ms: None,
        approval: Some(PendingApproval {
            request_id: id.to_owned(),
            tool: ToolKind::Write,
            tool_name: "write".to_owned(),
            reason_zh: "工作区可写模式下需要确认写入".to_owned(),
            target_summary: "notes/todo.txt".to_owned(),
            status: ApprovalStatus::Pending,
        }),
        created_at,
    }
}

fn event(seq: u64, kind: SessionEventKind) -> SessionEvent {
    SessionEvent { conversation_id: "conv-1".to_owned(), seq, at_ms: 1_000 + seq as i64, kind }
}

fn report(turn_id: u64, outcome: TurnOutcome, pending: Vec<PendingInteraction>) -> TurnReport {
    TurnReport {
        conversation_id: "conv-1".to_owned(),
        turn_id,
        user_text: "原始消息".to_owned(),
        outcome,
        assistant_text: String::new(),
        pending_interactions: pending,
        error: None,
        started_at: 0,
        updated_at: 0,
    }
}

#[test]
fn parse_code_blocks_handles_plain_fenced_multiple_and_unclosed() {
    assert!(parse_code_blocks("").is_empty());
    assert_eq!(
        parse_code_blocks("普通文本\n第二行"),
        vec![ContentBlock::Text("普通文本\n第二行".to_owned())]
    );
    let parsed = parse_code_blocks("说明\n```rust\nfn main() {\n    println!(\"中文\");\n}\n```\n结束");
    assert_eq!(
        parsed,
        vec![
            ContentBlock::Text("说明\n".to_owned()),
            ContentBlock::Code {
                language: Some("rust".to_owned()),
                code: "fn main() {\n    println!(\"中文\");\n}".to_owned(),
            },
            ContentBlock::Text("结束".to_owned()),
        ]
    );
    let multi = parse_code_blocks("```\n第一段\n```\n中间\n```json\n{\"a\":1}\n```");
    assert_eq!(
        multi,
        vec![
            ContentBlock::Code { language: None, code: "第一段".to_owned() },
            ContentBlock::Text("中间\n".to_owned()),
            ContentBlock::Code { language: Some("json".to_owned()), code: "{\"a\":1}".to_owned() },
        ]
    );
    let streaming = parse_code_blocks("```python\nprint(\"流式中\")");
    assert_eq!(
        streaming,
        vec![ContentBlock::Code {
            language: Some("python".to_owned()),
            code: "print(\"流式中\")".to_owned(),
        }]
    );
    assert_eq!(code_block_label(Some("rust")), "代码 · rust");
    assert_eq!(code_block_label(None), "代码");
}

#[test]
fn labels_are_chinese_and_unknown_tools_keep_original_name() {
    assert_eq!(friendly_tool_name("bash"), "执行命令");
    assert_eq!(friendly_tool_name("write_file"), "写入文件");
    assert_eq!(friendly_tool_name("grep"), "搜索文件");
    assert_eq!(friendly_tool_name("custom_tool"), "custom_tool");
    assert_eq!(thinking_label_zh("low"), "低");
    assert_eq!(thinking_label_zh("unknown"), "unknown");
    assert_eq!(tool_status_label_zh(ToolStatus::Running), "运行中");
    assert_eq!(tool_status_label_zh(ToolStatus::Failed), "失败");
}

#[test]
fn snapshot_populates_selection_and_options() {
    let model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    assert_eq!(model.conversation_id, "conv-1");
    assert_eq!(model.title, "测试对话");
    assert_eq!(model.selected_model.as_deref(), Some("model-d"));
    assert_eq!(model.selected_model_label(), "低推理模型");
    assert_eq!(model.selected_thinking.as_deref(), Some("low"));
    assert_eq!(model.selected_thinking_label(), "低");
    assert_eq!(model.selected_prompt_preset.as_deref(), Some("preset-custom"));
    assert_eq!(model.selected_prompt_label(), "中文简洁");
    assert_eq!(model.effective_prompt_label(), "中文简洁");
    assert_eq!(model.selected_permission, PermissionPreset::WorkspaceWrite);
    assert_eq!(model.selected_permission_label(), "工作区可写");
    assert_eq!(model.status_label_zh(), "空闲");
    assert!(!model.is_busy());
    assert_eq!(model.composer_mode(), ComposerMode::Normal);
    assert!(model.composer_placeholder().contains("Enter"));
    assert_eq!(model.empty_state_copy().0, "开始新的对话");

    assert_eq!(
        model.model_options(),
        vec![
            (None, "默认模型".to_owned()),
            (Some("model-a".to_owned()), "模型甲".to_owned()),
            (Some("model-d".to_owned()), "低推理模型".to_owned()),
        ]
    );
    assert_eq!(model.available_thinking_levels(), vec![ThinkingLevel::Off, ThinkingLevel::Low]);
    assert_eq!(
        model.thinking_options(),
        vec![
            (None, "默认".to_owned()),
            (Some("off".to_owned()), "关闭".to_owned()),
            (Some("low".to_owned()), "低".to_owned()),
        ]
    );
    assert_eq!(
        model.prompt_options(),
        vec![
            (None, "跟随默认".to_owned()),
            (Some("pi-default".to_owned()), "Just 默认".to_owned()),
            (Some("preset-custom".to_owned()), "中文简洁".to_owned()),
        ]
    );
    assert_eq!(
        model.permission_options(),
        vec![
            (PermissionPreset::FullAccess, "完全访问"),
            (PermissionPreset::WorkspaceWrite, "工作区可写"),
            (PermissionPreset::ReadOnly, "只读"),
        ]
    );
    let unavailable = ChatUiModel::unavailable("conv-x", "打开失败");
    assert_eq!(unavailable.error_banner.as_deref(), Some("打开失败"));
    assert_eq!(unavailable.composer_mode(), ComposerMode::Normal);
}

#[test]
fn apply_events_projects_streaming_thinking_tools_and_approval() {
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    let user =
        TranscriptEntry::User { id: "u1".into(), turn_id: 1, text: "帮我写文件".into(), at_ms: 1 };
    model.apply_event(&event(6, SessionEventKind::EntryUpserted { entry: user.clone() }));
    assert_eq!(model.last_event_seq, 6);
    assert_eq!(model.entries.len(), 1);

    let streaming = TranscriptEntry::Assistant {
        id: "a1".into(),
        turn_id: 1,
        text: "正在".into(),
        status: EntryStatus::Streaming,
        at_ms: 2,
        updated_at: 2,
    };
    model.apply_event(&event(7, SessionEventKind::EntryUpserted { entry: streaming.clone() }));
    let updated = TranscriptEntry::Assistant {
        id: "a1".into(),
        turn_id: 1,
        text: "正在写入文件".into(),
        status: EntryStatus::Complete,
        at_ms: 2,
        updated_at: 3,
    };
    model.apply_event(&event(8, SessionEventKind::EntryUpserted { entry: updated }));
    assert_eq!(model.entries.len(), 2, "同 id 条目应原地替换而不是追加");
    assert!(matches!(&model.entries[1], TranscriptEntry::Assistant { text, .. } if text == "正在写入文件"));

    let thinking = TranscriptEntry::Thinking {
        id: "t1".into(),
        turn_id: 1,
        text: "先分析".into(),
        status: EntryStatus::Complete,
        at_ms: 3,
        updated_at: 3,
    };
    model.apply_event(&event(9, SessionEventKind::EntryUpserted { entry: thinking }));
    assert!(!model.is_thinking_expanded("t1"));
    model.toggle_thinking("t1");
    assert!(model.is_thinking_expanded("t1"));
    model.toggle_thinking("t1");
    assert!(!model.is_thinking_expanded("t1"));

    let tool = TranscriptEntry::ToolCall {
        id: "tool1".into(),
        turn_id: 1,
        tool_call_id: "call-1".into(),
        name: "write".into(),
        arguments: serde_json::json!({"path": "notes/todo.txt"}),
        summary: "notes/todo.txt".into(),
        status: ToolStatus::Running,
        result_text: None,
        error: None,
        duration_ms: None,
        at_ms: 4,
        updated_at: 4,
    };
    model.apply_event(&event(10, SessionEventKind::EntryUpserted { entry: tool }));
    let failed_tool = TranscriptEntry::ToolCall {
        id: "tool1".into(),
        turn_id: 1,
        tool_call_id: "call-1".into(),
        name: "write".into(),
        arguments: serde_json::json!({"path": "notes/todo.txt"}),
        summary: "notes/todo.txt".into(),
        status: ToolStatus::Failed,
        result_text: Some("拒绝".into()),
        error: Some("用户拒绝".into()),
        duration_ms: Some(12),
        at_ms: 4,
        updated_at: 5,
    };
    model.apply_event(&event(11, SessionEventKind::EntryUpserted { entry: failed_tool }));
    model.toggle_tool("tool1");
    assert!(model.is_tool_expanded("tool1"));
    assert!(matches!(&model.entries[3], TranscriptEntry::ToolCall { status: ToolStatus::Failed, .. }));

    let approval = approval_pending("perm-1", 100);
    model.apply_event(&event(
        12,
        SessionEventKind::TurnChanged {
            turn: report(1, TurnOutcome::WaitingForInteraction, vec![approval.clone()]),
        },
    ));
    assert_eq!(model.status, ConversationStatus::WaitingApproval);
    assert!(model.is_busy());
    assert_eq!(model.status_label_zh(), "等待审批");
    assert_eq!(model.composer_mode(), ComposerMode::InteractionPending);
    assert!(model.show_stop());
    assert_eq!(model.pending_count(), 1);
    assert_eq!(model.active_pending().map(|p| p.interaction_id.as_str()), Some("perm-1"));
    assert!(model.active_pending().unwrap().is_approval());
    assert_eq!(model.composer_placeholder(), "请先处理上方的审批或问题…");
    assert!(!model.can_submit_text());
    assert!(model.retry_text().is_none());

    model.apply_event(&event(
        13,
        SessionEventKind::InteractionResolved {
            interaction_id: "perm-1".into(),
            resolution: "approved_once".into(),
        },
    ));
    assert!(model.pending_interactions.is_empty());
    assert_eq!(model.status, ConversationStatus::Running);
    assert_eq!(model.composer_mode(), ComposerMode::Busy);
    assert_eq!(model.composer_placeholder(), "Just 正在处理中，可点击「停止」取消…");

    model.apply_event(&event(
        14,
        SessionEventKind::TurnChanged { turn: report(1, TurnOutcome::Completed, Vec::new()) },
    ));
    assert_eq!(model.status, ConversationStatus::Idle);
    assert!(!model.is_busy());
    assert_eq!(model.composer_mode(), ComposerMode::Normal);
    assert_eq!(model.last_event_seq, 14);

    // 其他对话的事件会被忽略；不会污染本地状态。
    let foreign = SessionEvent {
        conversation_id: "conv-other".to_owned(),
        seq: 99,
        at_ms: 0,
        kind: SessionEventKind::StatusChanged { status: ConversationStatus::Error },
    };
    model.apply_event(&foreign);
    assert_eq!(model.status, ConversationStatus::Idle);
    assert_eq!(model.last_event_seq, 14);
}

#[test]
fn pending_interactions_are_ordered_and_composer_switches_modes() {
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    let approval = approval_pending("perm-late", 200);
    let input = pending("input-early", 100, "input");
    model.apply_event(&event(
        6,
        SessionEventKind::TurnChanged {
            turn: report(1, TurnOutcome::WaitingForInteraction, vec![approval.clone(), input.clone()]),
        },
    ));
    assert_eq!(model.pending_count(), 2);
    assert_eq!(model.active_pending().unwrap().interaction_id, "input-early", "一次只展示最早创建的交互");
    assert_eq!(model.composer_mode(), ComposerMode::AnswerInput);
    assert!(model.can_submit_text());
    assert!(model.show_stop());
    assert_eq!(model.composer_placeholder(), "例如 demo");

    model.apply_event(&event(
        7,
        SessionEventKind::InteractionPending { interaction: pending("editor-later", 300, "editor") },
    ));
    assert_eq!(model.pending_count(), 3);
    assert_eq!(model.active_pending().unwrap().interaction_id, "input-early");

    model.apply_event(&event(
        8,
        SessionEventKind::InteractionResolved {
            interaction_id: "input-early".into(),
            resolution: "answered".into(),
        },
    ));
    assert_eq!(model.active_pending().unwrap().interaction_id, "perm-late");
    assert!(model.active_pending().unwrap().is_approval());
    assert_eq!(model.composer_mode(), ComposerMode::InteractionPending);

    model.apply_event(&event(
        9,
        SessionEventKind::InteractionResolved {
            interaction_id: "perm-late".into(),
            resolution: "denied".into(),
        },
    ));
    assert_eq!(model.active_pending().unwrap().interaction_id, "editor-later");
    assert_eq!(model.composer_mode(), ComposerMode::AnswerInput);
    assert_eq!(model.active_pending().unwrap().prefill.as_deref(), Some("预填正文"));
}

#[test]
fn conversation_updates_errors_process_exit_and_retry_rules() {
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    let mut conversation = snapshot(Vec::new(), ConversationStatus::Idle).conversation;
    conversation.title = "重命名后的对话".into();
    conversation.permission = PermissionPreset::ReadOnly;
    conversation.model_ref = Some("model-a".into());
    conversation.thinking = None;
    conversation.prompt_preset_id = None;
    conversation.computer_use = true;
    model.apply_event(&event(6, SessionEventKind::ConversationUpdated { conversation }));
    assert_eq!(model.title, "重命名后的对话");
    assert_eq!(model.selected_permission, PermissionPreset::ReadOnly);
    assert_eq!(model.selected_model_label(), "模型甲");
    assert_eq!(model.selected_thinking_label(), "默认");
    assert_eq!(model.selected_prompt_label(), "跟随默认");
    assert!(model.computer_use_enabled);
    assert_eq!(model.available_thinking_levels().len(), 4);
    assert_eq!(model.thinking_options().len(), 5);

    let mut failed_report = report(2, TurnOutcome::Failed, Vec::new());
    failed_report.error = Some("没有可用模型".into());
    failed_report.user_text = "请重试我".into();
    model.apply_event(&event(7, SessionEventKind::TurnChanged { turn: failed_report.clone() }));
    assert_eq!(model.status, ConversationStatus::Error);
    assert!(!model.is_busy());
    assert_eq!(model.retry_text(), Some("请重试我"));
    assert!(model.can_retry());
    assert_eq!(model.composer_mode(), ComposerMode::Normal);

    model.apply_event(&event(8, SessionEventKind::StatusChanged { status: ConversationStatus::Running }));
    assert!(model.is_busy());
    assert_eq!(model.retry_text(), None, "运行中不应显示重试");
    assert_eq!(model.composer_mode(), ComposerMode::Busy);

    let interrupted = report(3, TurnOutcome::Interrupted, Vec::new());
    model.apply_event(&event(9, SessionEventKind::TurnChanged { turn: interrupted }));
    assert_eq!(model.retry_text(), Some("原始消息"));
    model.apply_event(&event(
        10,
        SessionEventKind::ProcessExited { code: Some(7), success: false, interrupted_turn: Some(3) },
    ));
    assert!(!model.process_running);
    model.apply_event(&event(11, SessionEventKind::Error { message: "会话级错误".into() }));
    assert_eq!(model.error_banner.as_deref(), Some("会话级错误"));
    model.clear_error();
    assert!(model.error_banner.is_none());

    model.apply_event(&event(
        12,
        SessionEventKind::EntryUpserted {
            entry: TranscriptEntry::Notice {
                id: "notice-1".into(),
                turn_id: Some(3),
                level: NoticeLevel::Warning,
                text: "提示".into(),
                at_ms: 1,
            },
        },
    ));
    model.apply_event(&event(13, SessionEventKind::EntryRemoved { entry_id: "notice-1".into() }));
    assert!(model.entries.is_empty());
    model.apply_event(&event(14, SessionEventKind::SessionClosed));
    assert!(!model.process_running);

    // 菜单与本地选择方法。
    model.toggle_menu(ComposerMenu::Model);
    assert_eq!(model.open_menu, Some(ComposerMenu::Model));
    model.toggle_menu(ComposerMenu::Model);
    assert_eq!(model.open_menu, None);
    model.toggle_menu(ComposerMenu::Permission);
    model.set_selected_permission(PermissionPreset::WorkspaceWrite);
    assert_eq!(model.open_menu, None);
    assert_eq!(model.selected_permission, PermissionPreset::WorkspaceWrite);
    model.set_selected_model(Some("model-d".into()));
    assert_eq!(model.selected_model_label(), "低推理模型");
    model.set_selected_thinking(Some("low".into()));
    assert_eq!(model.selected_thinking_label(), "低");
    model.set_selected_prompt_preset(Some("preset-custom".into()));
    assert_eq!(model.selected_prompt_label(), "中文简洁");
    model.close_menu();
    assert_eq!(model.open_menu, None);
}

#[test]
fn session_options_conversion_and_reload_preserve_expansion() {
    let session_options = SessionOptions {
        models: options().models,
        providers: options().providers,
        prompt_presets: options().prompt_presets,
        selected_model: Some("model-d".into()),
        selected_thinking: Some("low".into()),
        selected_prompt_preset: None,
        resolved_prompt_preset_id: "preset-custom".into(),
        permission: PermissionPreset::WorkspaceWrite,
        default_permission: PermissionPreset::FullAccess,
    };
    let chat_options = ChatOptions::from_session(session_options);
    assert_eq!(chat_options.effective_prompt_preset_id, "preset-custom");
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), chat_options);
    model.expanded_thinking.insert("t-keep".into());
    model.expanded_tools.insert("tool-keep".into());
    let refreshed = snapshot(
        vec![TranscriptEntry::User { id: "u1".into(), turn_id: 1, text: "刷新".into(), at_ms: 1 }],
        ConversationStatus::Idle,
    );
    model.reload_from_snapshot(refreshed, options());
    assert_eq!(model.entries.len(), 1);
    assert!(model.is_thinking_expanded("t-keep"));
    assert!(model.is_tool_expanded("tool-keep"));
    let _ = (Duration::from_secs(1), MessageRole::User, ServiceError::not_found("x"));
}
#[test]
fn default_prompt_option_and_fallback_use_just_branding() {
    let options = ChatOptions::default();
    assert_eq!(options.effective_prompt_preset_id, "pi-default");
    assert_eq!(options.prompt_presets.len(), 1);
    assert_eq!(options.prompt_presets[0].id, "pi-default");
    assert_eq!(options.prompt_presets[0].name, "Just 默认");
    assert_eq!(options.prompt_presets[0].description, "使用 Just 自带的系统提示词，不做覆写。");
    let model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options);
    assert_eq!(model.effective_prompt_label(), "Just 默认");
    assert!(model.prompt_options().contains(&(Some("pi-default".to_owned()), "Just 默认".to_owned())));

    // 选项尚未返回生效预设时，标签 fallback 仍为 Just 默认（稳定 id 不变）。
    let mut missing = just_chat_ui::ChatOptions::default();
    missing.prompt_presets.clear();
    let mut fallback_snapshot = snapshot(Vec::new(), ConversationStatus::Idle);
    fallback_snapshot.conversation.prompt_preset_id = None;
    let fallback = ChatUiModel::from_snapshot(fallback_snapshot, missing);
    assert_eq!(fallback.effective_prompt_label(), "Just 默认");
    assert_eq!(fallback.selected_prompt_label(), "跟随默认");
}

#[test]
fn empty_reasoning_levels_fall_back_to_all_standard_thinking_levels() {
    let mut opts = options();
    let mut auto_model = opts.models[0].clone();
    auto_model.id = "model-auto".to_owned();
    auto_model.name = "自动路由模型".to_owned();
    auto_model.model_id = "auto/deepseek-v4.1-flash".to_owned();
    auto_model.reasoning_levels.clear();
    opts.models.push(auto_model);
    let mut snap = snapshot(Vec::new(), ConversationStatus::Idle);
    snap.conversation.model_ref = Some("model-auto".to_owned());
    snap.conversation.thinking = None;
    let model = ChatUiModel::from_snapshot(snap, opts);
    assert_eq!(model.available_thinking_levels(), ThinkingLevel::ALL.to_vec());
    let labels: Vec<String> = model.thinking_options().into_iter().map(|(_, label)| label).collect();
    assert_eq!(labels, vec!["默认", "关闭", "最低", "低", "中", "高", "超高", "最大"]);
    assert_eq!(model.thinking_slider().len(), 8);
}

#[test]
fn process_group_expands_manually_and_collapses_on_terminal_event() {
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    let user = TranscriptEntry::User { id: "u-proc".into(), turn_id: 2, text: "执行".into(), at_ms: 1 };
    model.apply_event(&event(20, SessionEventKind::EntryUpserted { entry: user }));
    assert!(!model.is_process_expanded("u-proc"), "默认收起");
    model.toggle_process("u-proc");
    assert!(model.is_process_expanded("u-proc"));
    model.apply_event(&event(
        21,
        SessionEventKind::TurnChanged { turn: report(2, TurnOutcome::Running, Vec::new()) },
    ));
    assert!(model.is_process_expanded("u-proc"), "运行中保留手动展开");
    model.apply_event(&event(
        22,
        SessionEventKind::TurnChanged { turn: report(2, TurnOutcome::Completed, Vec::new()) },
    ));
    assert!(!model.is_process_expanded("u-proc"), "回合终态自动收起");
}

#[test]
fn compaction_preferences_clamp_and_model_menu_flyout_state_resets() {
    let prefs = ChatPreferences::default().with_auto_compaction(false).with_compaction_threshold(5);
    assert!(!prefs.auto_compaction);
    assert_eq!(prefs.compaction_threshold, 10);
    assert_eq!(ChatPreferences::default().with_compaction_threshold(200).compaction_threshold, 95);

    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options())
        .with_preferences(ChatPreferences::default());
    assert!(model.auto_compaction_enabled());
    model.set_auto_compaction(false);
    assert!(!model.auto_compaction_enabled());
    model.set_model_menu_provider(Some("provider-1".into()));
    model.set_model_menu_flyout(true);
    assert_eq!(model.hovered_model_provider.as_deref(), Some("provider-1"));
    model.toggle_menu(ComposerMenu::Model);
    assert_eq!(model.open_menu, Some(ComposerMenu::Model));
    assert!(model.model_menu_flyout_open);
    model.toggle_menu(ComposerMenu::More);
    assert!(!model.model_menu_flyout_open, "切换到其他菜单时收起二级菜单");
    model.set_model_menu_flyout(true);
    model.close_menu();
    assert!(!model.model_menu_flyout_open);
}

#[test]
fn model_menu_uses_provider_display_name() {
    let mut opts = options();
    opts.providers.push(ProviderProfile {
        id: "provider-1".into(),
        name: "magpie".into(),
        base_url: "https://example.invalid/v1".into(),
        api: ProviderApi::OpenAiCompletions,
        api_key_ref: None,
        default_model: None,
        enabled: true,
        created_at: 0,
        updated_at: 0,
    });
    let model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), opts);
    let sections = model.model_menu_sections();
    let provider = sections
        .iter()
        .find(|section| section.provider_id.as_deref() == Some("provider-1"))
        .expect("provider section");
    assert_eq!(provider.title, "magpie");
    assert!(provider.items.iter().any(|item| item.label == "模型甲"));
}

#[test]
fn context_panel_more_toggles_and_resets_when_closed() {
    let mut model = ChatUiModel::from_snapshot(snapshot(Vec::new(), ConversationStatus::Idle), options());
    model.toggle_context_panel();
    assert!(model.context_panel_open);
    assert!(!model.context_panel_more_open());
    model.toggle_context_panel_more();
    assert!(model.context_panel_more_open());
    model.close_context_panel();
    assert!(!model.context_panel_open);
    assert!(!model.context_panel_more_open());
    model.toggle_context_panel();
    model.toggle_context_panel_more();
    model.toggle_context_panel();
    assert!(!model.context_panel_open);
    assert!(!model.context_panel_more_open());
}
