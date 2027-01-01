//! JA-28 对话体验纯模型测试：+ 菜单/附件/润色/发送模式/收藏/模型分组/上下文/目标条/回退/平滑流式。

use just_chat_ui::{
    AttachmentKind, ChatAttachment, ChatOptions, ChatPreferences, ChatUiModel, ChatViewEvent,
    ContextCategoryKind, ContextCategoryView, ContextPanelTab, ContextPrecision, ContextUsageView,
    GoalActionUi, GoalPhaseUi, GoalUiState, PlusMenuAction, PolishApply, PolishState, RewindGhostRound,
    RewindStateView, RingLevel, SendModeUi, advance_stream_cursor, format_token_count, ring_svg,
};
use just_contracts::{ConversationMeta, ConversationStatus, ModelSpec, PermissionPreset, ThinkingLevel};
use just_session::{
    EntryStatus, NoticeLevel, SessionEvent, SessionEventKind, SessionSnapshot, TranscriptEntry,
};
use just_ui::theme::Theme;

fn model_spec(id: &str, provider: &str, name: &str, thinking: Vec<ThinkingLevel>) -> ModelSpec {
    ModelSpec {
        id: id.to_owned(),
        provider_id: provider.to_owned(),
        name: name.to_owned(),
        model_id: format!("upstream-{id}"),
        context_window: 128_000,
        max_output_tokens: 8_000,
        input: Vec::new(),
        reasoning_levels: thinking,
        enabled: true,
        created_at: 0,
        updated_at: 0,
    }
}

fn options() -> ChatOptions {
    ChatOptions {
        models: vec![
            model_spec("m-a", "provider-1", "模型甲", vec![ThinkingLevel::Off, ThinkingLevel::Low]),
            model_spec(
                "m-b",
                "provider-2",
                "",
                vec![ThinkingLevel::Low, ThinkingLevel::Medium, ThinkingLevel::High],
            ),
            model_spec(
                "m-c",
                "provider-1",
                "模型丙",
                vec![ThinkingLevel::Medium, ThinkingLevel::High, ThinkingLevel::XHigh, ThinkingLevel::Max],
            ),
        ],
        providers: Vec::new(),
        prompt_presets: vec![just_contracts::PromptPreset::pi_default()],
        effective_prompt_preset_id: "pi-default".to_owned(),
        default_permission: PermissionPreset::FullAccess,
    }
}

fn snapshot(entries: Vec<TranscriptEntry>) -> SessionSnapshot {
    SessionSnapshot {
        conversation: ConversationMeta {
            id: "conv-1".to_owned(),
            workspace_id: Some("ws-1".to_owned()),
            title: "体验测试".to_owned(),
            session_path: None,
            prompt_preset_id: None,
            model_ref: Some("m-a".to_owned()),
            thinking: Some("low".to_owned()),
            permission: PermissionPreset::WorkspaceWrite,
            computer_use: false,
            origin: just_contracts::ConversationOrigin::Main,
            pinned: false,
            archived: false,
            status: ConversationStatus::Idle,
            created_at: 0,
            updated_at: 0,
            unread: false,
            last_turn_outcome: None,
        },
        entries,
        status: ConversationStatus::Idle,
        last_turn: None,
        pending_interactions: Vec::new(),
        latest_event_seq: 0,
        process_running: false,
        goal: None,
        rewind: Default::default(),
    }
}

fn model() -> ChatUiModel {
    ChatUiModel::from_snapshot(snapshot(Vec::new()), options())
}

fn user(id: &str, text: &str) -> TranscriptEntry {
    TranscriptEntry::User { id: id.to_owned(), turn_id: 1, text: text.to_owned(), at_ms: 1 }
}

fn assistant(id: &str, text: &str, status: EntryStatus) -> TranscriptEntry {
    TranscriptEntry::Assistant {
        id: id.to_owned(),
        turn_id: 1,
        text: text.to_owned(),
        status,
        at_ms: 2,
        updated_at: 2,
    }
}

fn tool(id: &str) -> TranscriptEntry {
    TranscriptEntry::ToolCall {
        id: id.to_owned(),
        turn_id: 1,
        tool_call_id: "call".to_owned(),
        name: "read".to_owned(),
        arguments: serde_json::json!({}),
        summary: "file".to_owned(),
        status: just_session::ToolStatus::Succeeded,
        result_text: None,
        error: None,
        duration_ms: None,
        at_ms: 3,
        updated_at: 3,
    }
}

fn event(seq: u64, kind: SessionEventKind) -> SessionEvent {
    SessionEvent { conversation_id: "conv-1".to_owned(), seq, at_ms: 100 + seq as i64, kind }
}

fn category(
    kind: ContextCategoryKind,
    label: &str,
    tokens: Option<u64>,
    percent: Option<f32>,
) -> ContextCategoryView {
    ContextCategoryView {
        kind,
        label: label.to_owned(),
        tokens,
        percent,
        precision: if tokens.is_some() { ContextPrecision::Exact } else { ContextPrecision::Unavailable },
        note: None,
    }
}

#[test]
fn plus_menu_emits_pick_polish_fullscreen_and_prompt_actions() {
    let mut model = model();
    assert_eq!(
        model.perform_plus_action(PlusMenuAction::AddFile, ""),
        Some(ChatViewEvent::RequestPickFiles { kind: AttachmentKind::File })
    );
    assert_eq!(
        model.perform_plus_action(PlusMenuAction::AddImage, ""),
        Some(ChatViewEvent::RequestPickFiles { kind: AttachmentKind::Image })
    );
    // 空草稿不可润色：不发事件，不进入润色中。
    assert!(!model.plus_menu_enabled(PlusMenuAction::Polish, "   "));
    assert_eq!(model.perform_plus_action(PlusMenuAction::Polish, "   "), None);
    assert!(!model.polish_in_flight());
    // 非空草稿发出 RequestPolish 并进入 InFlight。
    assert!(model.plus_menu_enabled(PlusMenuAction::Polish, "帮我写总结"));
    assert_eq!(
        model.perform_plus_action(PlusMenuAction::Polish, "帮我写总结"),
        Some(ChatViewEvent::RequestPolish { draft: "帮我写总结".to_owned() })
    );
    assert!(model.polish_in_flight());
    assert_eq!(model.polish, PolishState::InFlight { draft: "帮我写总结".to_owned() });
    // 润色中不能再次发起。
    assert_eq!(model.perform_plus_action(PlusMenuAction::Polish, "另一段"), None);
    model.cancel_polish();
    assert_eq!(model.polish, PolishState::Idle);
    // 全屏与提示词入口。
    assert!(!model.composer_fullscreen());
    assert_eq!(model.perform_plus_action(PlusMenuAction::ToggleFullscreen, ""), None);
    assert!(model.composer_fullscreen());
    assert_eq!(PlusMenuAction::ToggleFullscreen.label_zh(true), "还原输入");
    assert_eq!(PlusMenuAction::ToggleFullscreen.label_zh(false), "全屏输入");
    assert_eq!(model.perform_plus_action(PlusMenuAction::OpenPromptPresets, ""), None);
    assert_eq!(model.open_menu, Some(just_chat_ui::ComposerMenu::Prompt));
    model.open_plus_menu();
    assert_eq!(model.open_menu, Some(just_chat_ui::ComposerMenu::More));
    model.open_plus_menu();
    assert_eq!(model.open_menu, None);
}

#[test]
fn attachments_dedup_remove_and_compose_real_paths() {
    let mut model = model();
    model.add_attachments(vec![
        ChatAttachment::new("C:\\work\\notes.txt", AttachmentKind::File),
        ChatAttachment::new("", AttachmentKind::File),
        ChatAttachment::new("C:\\work\\notes.txt", AttachmentKind::Image),
    ]);
    assert_eq!(model.attachments.len(), 1);
    assert_eq!(model.attachments[0].display_name(), "notes.txt");
    model.add_attachments(vec![ChatAttachment::new("C:\\work\\pic.png", AttachmentKind::Image)]);
    assert_eq!(model.attachments.len(), 2);
    assert_eq!(model.attachments[1].display_name(), "pic.png");
    assert_eq!(
        model.compose_outgoing_text(" 请检查这些文件 "),
        "请检查这些文件\n\n附件：C:\\work\\notes.txt\n附件：C:\\work\\pic.png"
    );
    assert_eq!(model.attachment_reference_text(), "附件：C:\\work\\notes.txt\n附件：C:\\work\\pic.png");
    let removed = model.remove_attachment(0).expect("removed first");
    assert_eq!(removed.kind, AttachmentKind::File);
    assert_eq!(model.attachments.len(), 1);
    assert_eq!(model.compose_outgoing_text("仅附件"), "仅附件\n\n附件：C:\\work\\pic.png");
    model.clear_attachments();
    assert!(model.attachments.is_empty());
    assert!(model.remove_attachment(0).is_none());
    assert_eq!(model.compose_outgoing_text("普通消息"), "普通消息");
}

#[test]
fn polish_success_replaces_with_single_undo_and_failure_keeps_draft() {
    let mut model = model();
    // 未发起时有结果也忽略。
    assert_eq!(model.apply_polish_result(Ok("x".to_owned())), PolishApply::Ignored);
    model.start_polish("原始草稿").expect("request");
    let applied = model.apply_polish_result(Ok("润色后草稿".to_owned()));
    assert_eq!(
        applied,
        PolishApply::Replaced { before: "原始草稿".to_owned(), after: "润色后草稿".to_owned() }
    );
    assert_eq!(model.polish, PolishState::Idle);
    assert_eq!(model.polish_undo.as_deref(), Some("原始草稿"));
    assert_eq!(model.take_polish_undo().as_deref(), Some("原始草稿"));
    assert_eq!(model.take_polish_undo(), None, "一次撤销后清空");
    // 失败：错误可见、草稿不丢、不产生撤销。
    model.start_polish("第二稿").expect("request");
    assert_eq!(
        model.apply_polish_result(Err("模型超时".to_owned())),
        PolishApply::Failed("模型超时".to_owned())
    );
    assert_eq!(model.polish, PolishState::Failed { message: "模型超时".to_owned() });
    assert!(model.polish_undo.is_none());
    assert_eq!(model.error_banner.as_deref(), Some("润色失败：模型超时"));
    // 空结果按失败处理，不替换输入。
    model.start_polish("第三稿").expect("request");
    assert!(matches!(model.apply_polish_result(Ok("   ".to_owned())), PolishApply::Failed(_)));
    assert!(model.error_banner.as_deref().unwrap().contains("润色结果为空"));
}

#[test]
fn send_mode_defaults_to_steer_toggles_and_emits_event() {
    let mut model = model();
    assert_eq!(model.send_mode, SendModeUi::Steer);
    assert_eq!(model.send_mode_label(), "引导");
    assert_eq!(model.toggle_send_mode(), ChatViewEvent::SendModeChanged { mode: SendModeUi::FollowUp });
    assert_eq!(model.send_mode, SendModeUi::FollowUp);
    assert_eq!(model.send_mode_label(), "排队");
    assert_eq!(model.toggle_send_mode(), ChatViewEvent::SendModeChanged { mode: SendModeUi::Steer });
    // 偏好默认排队 → 应用后发送模式跟随，Enter 行为改变占位文案。
    let preferences = ChatPreferences::default()
        .with_default_send_mode(SendModeUi::FollowUp)
        .with_enter_for_newline(false)
        .with_smart_list(false);
    assert_eq!(ChatPreferences::default().default_send_mode, SendModeUi::Steer);
    assert!(ChatPreferences::default().enter_for_newline);
    assert!(ChatPreferences::default().smart_list);
    assert!(ChatPreferences::default().smooth_stream);
    assert!(!ChatPreferences::default().favorite_models.contains(&"m-a".to_owned()));
    model.set_preferences(preferences);
    assert_eq!(model.send_mode, SendModeUi::FollowUp);
    assert!(model.composer_placeholder().contains("Enter 发送"));
    let mut enter_newline = model.clone();
    enter_newline.set_preferences(ChatPreferences::default());
    assert!(enter_newline.composer_placeholder().contains("Enter 换行"));
    assert!(enter_newline.composer_placeholder().contains("Shift+Enter 发送"));
}

#[test]
fn model_menu_groups_by_provider_favorites_and_thinking_slider() {
    let mut model = model();
    let sections = model.model_menu_sections();
    let titles: Vec<&str> = sections.iter().map(|section| section.title.as_str()).collect();
    assert_eq!(titles, vec!["默认", "provider-1", "provider-2"]);
    assert!(!sections[0].items[0].selected);
    assert_eq!(sections[0].items[0].label, "默认模型");
    assert_eq!(sections[1].items.len(), 2);
    assert_eq!(sections[1].items[0].model_ref.as_deref(), Some("m-a"));
    assert!(sections[1].items[0].selected);
    assert_eq!(sections[1].items[1].label, "模型丙");
    // 空名字模型回退到 model_id。
    assert_eq!(sections[2].items[0].label, "upstream-m-b");
    // 收藏切换后出现“收藏”分组并置顶。
    assert!(model.toggle_favorite_model("m-c"));
    assert!(model.is_favorite_model("m-c"));
    let sections = model.model_menu_sections();
    assert_eq!(sections[1].title, "收藏");
    assert_eq!(sections[1].items.len(), 1);
    assert_eq!(sections[1].items[0].model_ref.as_deref(), Some("m-c"));
    assert!(sections[1].items[0].favorite);
    assert!(!model.toggle_favorite_model("m-c"));
    assert!(!model.is_favorite_model("m-c"));
    // 偏好传入收藏列表（去重）。
    model.set_preferences(ChatPreferences::default().with_favorite_models(["m-b", "m-b", "m-a"]));
    assert_eq!(model.preferences.favorite_models, vec!["m-b".to_owned(), "m-a".to_owned()]);
    assert!(model.model_menu_sections().iter().any(|section| section.title == "收藏"));
    // 思考滑条来自当前模型可选档位 + 默认。
    let slider = model.thinking_slider();
    let values: Vec<Option<&str>> = slider.iter().map(|level| level.value.as_deref()).collect();
    assert_eq!(values, vec![None, Some("off"), Some("low")]);
    assert!(slider[2].selected, "当前 low 档位选中");
    assert_eq!(slider[0].label, "默认");
    assert_eq!(slider[2].label, "低");
    model.set_selected_model(Some("m-c".to_owned()));
    let labels: Vec<String> = model.thinking_slider().into_iter().map(|level| level.label).collect();
    assert_eq!(labels, vec!["默认", "中", "高", "超高", "最大"]);
    assert!(model.model_button_label().contains("模型丙"));
}

#[test]
fn context_empty_state_shows_unknown_and_hollow_ring() {
    let mut model = model();
    assert!(!model.has_context_data());
    let empty = model.context_view();
    assert!(!empty.has_data());
    assert_eq!(empty.resolved_percent(), None);
    assert_eq!(empty.resolved_remaining(), None);
    assert!(empty.summary_rows().iter().all(|(_, value)| value == "未知"));
    assert!(empty.metric_rows().iter().all(|(_, value)| value == "未知"));
    let theme = Theme::dark();
    let ring = model.context_ring(&theme);
    assert_eq!(ring.level, RingLevel::Empty);
    assert_eq!(ring.percent, None);
    assert_eq!(ring.label, "上下文用量未知");
    assert!(ring.svg.contains("<path"), "空心轨道仍绘制");
    assert!(!ring.svg.contains("stroke-dasharray"), "未知不画进度弧");
    assert!(!ring.svg.contains("gradient"));
    assert_eq!(model.context_view().summary_rows()[0].1, "未知");
    // 空态仍可展开面板（显示未知说明）。
    model.toggle_context_panel();
    assert!(model.context_panel_open);
    model.toggle_context_panel();
    assert!(!model.context_panel_open);
}

#[test]
fn context_usage_ring_levels_panel_tabs_and_metrics() {
    let theme = Theme::dark();
    let mut usage = ContextUsageView {
        context_tokens: Some(64_000),
        context_window: Some(128_000),
        input_tokens: Some(12_345),
        output_tokens: Some(789),
        cache_read_tokens: Some(4_000),
        cache_hit_rate: Some(0.625),
        rounds: Some(3),
        steps: Some(11),
        tokens_per_second: Some(41.7),
        categories: vec![
            category(ContextCategoryKind::Tools, "工具定义", Some(10_000), None),
            category(ContextCategoryKind::parse("system_prompt"), "系统提示", Some(2_000), None),
            category(ContextCategoryKind::parse("reasoning"), "推理", Some(20_000), None),
            category(ContextCategoryKind::Other("misc".to_owned()), "其他", None, None),
        ],
        ..ContextUsageView::default()
    };
    assert!(usage.has_data());
    assert_eq!(usage.resolved_percent(), Some(0.5));
    assert_eq!(usage.resolved_remaining(), Some(64_000));
    assert_eq!(usage.total_tokens(), Some(13_134));
    assert_eq!(usage.ring_level(), RingLevel::Normal);
    let ring = usage.ring_view(&theme);
    assert_eq!(ring.level, RingLevel::Normal);
    assert!(ring.svg.contains("<path"));
    assert!(!ring.svg.contains("gradient"));
    assert!(ring.label.contains("64,000") && ring.label.contains("128,000") && ring.label.contains("50%"));
    assert!(usage.summary_rows().iter().any(|(label, value)| *label == "已用" && value == "64,000 tokens"));
    assert!(usage.summary_rows().iter().any(|(label, value)| *label == "剩余" && value == "64,000 tokens"));
    assert!(usage.summary_rows().iter().any(|(label, value)| *label == "已用比例" && value == "50.0%"));
    let metrics = usage.metric_rows();
    let metric =
        |name: &str| metrics.iter().find(|(label, _)| *label == name).map(|(_, value)| value.clone());
    assert_eq!(metric("缓存命中").as_deref(), Some("62.5%"));
    assert_eq!(metric("轮次").as_deref(), Some("3"));
    assert_eq!(metric("步数").as_deref(), Some("11"));
    assert_eq!(metric("token 总消耗").as_deref(), Some("13,134 tokens"));
    assert_eq!(metric("每秒速度").as_deref(), Some("41.7 tokens/s"));
    // 分类占比由 tokens / window 推导 或 保持未知。
    let tools = usage.categories_for(ContextPanelTab::Tools);
    assert_eq!(tools.len(), 1);
    assert_eq!(usage.category_percent(tools[0]), Some(10_000.0 / 128_000.0));
    assert_eq!(usage.categories_for(ContextPanelTab::Context).len(), 1);
    assert_eq!(usage.categories_for(ContextPanelTab::Output).len(), 1);
    let all = usage.categories_for(ContextPanelTab::All);
    assert_eq!(
        all.iter().map(|category| category.label.as_str()).collect::<Vec<_>>(),
        vec!["工具定义", "系统提示", "推理", "其他"]
    );
    assert_eq!(usage.category_percent(all[3]), None);
    // ≥80% 进入警示（danger 语义色），不再使用普通文本色。
    usage.percent_used = Some(0.85);
    assert_eq!(usage.ring_level(), RingLevel::Warning);
    let warning = usage.ring_view(&theme);
    assert_ne!(warning.svg, ring.svg);
    assert!(warning.svg.contains(&just_chat_ui::context::rgba_hex(theme.colors.danger)));
    // 80% 以下进度颜色随占用率从强调色过渡到更红。
    let low = just_chat_ui::context::ring_fill_color(Some(0.2), RingLevel::Normal, &theme);
    let high = just_chat_ui::context::ring_fill_color(Some(0.7), RingLevel::Normal, &theme);
    assert_ne!(low, high);
    // 边界 0.799 仍是中性。
    usage.percent_used = Some(0.799);
    assert_eq!(usage.ring_level(), RingLevel::Normal);
    // 只有 percent 没有 tokens 也显示圆环比例。
    let percent_only = ContextUsageView { percent_used: Some(0.42), ..ContextUsageView::default() };
    assert_eq!(percent_only.resolved_percent(), Some(0.42));
    assert_eq!(percent_only.summary_rows()[0].1, "未知");
    assert_eq!(percent_only.summary_rows()[3].1, "42.0%");
    // 模型层挂载、面板标签与清空。
    let mut model = model();
    model.set_context_usage(Some(usage.clone()));
    assert!(model.has_context_data());
    model.toggle_context_panel();
    assert!(model.context_panel_open);
    model.set_context_panel_tab(ContextPanelTab::Output);
    assert_eq!(model.context_panel_tab, ContextPanelTab::Output);
    model.set_context_usage(None);
    assert!(!model.context_panel_open);
    assert!(!model.has_context_data());
    // 格式化与 SVG 纯函数。
    assert_eq!(format_token_count(Some(1_234_567)), "1,234,567 tokens");
    assert_eq!(format_token_count(None), "未知");
    assert_eq!(ring_svg(None, RingLevel::Empty, &Theme::light()).matches("<path").count(), 1);
    assert!(!ring_svg(Some(0.5), RingLevel::Normal, &Theme::light()).contains("gradient"));
    // GPUI 的 Svg 以 text_color 给单色掩模着色：底环与进度弧必须分成两个文档，
    // 且都用 currentColor 占位，避免 SVG 自带填充色被忽略后整块不可见。
    let track = just_chat_ui::context::ring_track_svg();
    assert_eq!(track.matches("<path").count(), 1);
    assert!(track.contains("currentColor"));
    assert!(just_chat_ui::context::ring_progress_svg(None).is_none());
    assert!(just_chat_ui::context::ring_progress_svg(Some(0.0)).is_none());
    let progress = just_chat_ui::context::ring_progress_svg(Some(0.5)).expect("progress arc");
    assert_eq!(progress.matches("<path").count(), 1);
    assert!(progress.contains("currentColor"));
    assert_eq!(
        just_chat_ui::context::ring_progress_svg(Some(1.0)).expect("full ring").matches("<path").count(),
        1
    );
}

#[test]
fn goal_bar_states_toggle_actions_and_editor_events() {
    let mut model = model();
    assert_eq!(model.goal, None);
    assert_eq!(model.goal_toggle_action(), None);
    // 无目标时打开编辑器 → 空白新建。
    model.open_goal_editor();
    assert!(model.goal_editor_open);
    assert_eq!(model.goal_editor_text, "");
    // 空文本不提交。
    model.set_goal_editor_text("   ");
    assert_eq!(model.goal_editor_submit(), None);
    model.set_goal_editor_text("  完成 JA-31 接线  ");
    assert_eq!(
        model.goal_editor_submit(),
        Some(ChatViewEvent::GoalAction {
            conversation_id: "conv-1".to_owned(),
            action: GoalActionUi::Create("完成 JA-31 接线".to_owned()),
        })
    );
    assert!(!model.goal_editor_open);
    // 不伪造后端状态：提交 Create 后本地 goal 仍为 None，等待宿主 set_goal。
    assert_eq!(model.goal, None);
    let goal = GoalUiState::new("完成 JA-31 接线", GoalPhaseUi::Active, 2, 32);
    model.set_goal(Some(goal.clone()));
    assert_eq!(model.goal_toggle_action(), Some(GoalActionUi::Pause));
    assert_eq!(goal.rounds_label(), "轮次 2/32");
    let mut paused = goal.clone();
    paused.phase = GoalPhaseUi::Paused;
    model.set_goal(Some(paused));
    assert_eq!(model.goal_toggle_action(), Some(GoalActionUi::Resume));
    let mut blocked = goal.clone();
    blocked.phase = GoalPhaseUi::Blocked;
    blocked.error = Some("需要授权".to_owned());
    model.set_goal(Some(blocked));
    assert_eq!(model.goal_toggle_action(), Some(GoalActionUi::Resume));
    let mut complete = goal.clone();
    complete.phase = GoalPhaseUi::Complete;
    model.set_goal(Some(complete));
    assert_eq!(model.goal_toggle_action(), None);
    // 已有目标 → 编辑预填并提交 Edit。
    model.set_goal(Some(goal));
    model.open_goal_editor();
    assert_eq!(model.goal_editor_text, "完成 JA-31 接线");
    model.set_goal_editor_text("新的目标");
    assert_eq!(
        model.goal_editor_submit(),
        Some(ChatViewEvent::GoalAction {
            conversation_id: "conv-1".to_owned(),
            action: GoalActionUi::Edit("新的目标".to_owned()),
        })
    );
    assert_eq!(
        model.goal_action_event(GoalActionUi::Pause),
        ChatViewEvent::GoalAction { conversation_id: "conv-1".to_owned(), action: GoalActionUi::Pause }
    );
    assert_eq!(
        model.goal_action_event(GoalActionUi::Clear).clone(),
        ChatViewEvent::GoalAction { conversation_id: "conv-1".to_owned(), action: GoalActionUi::Clear }
    );
    for phase in [GoalPhaseUi::Active, GoalPhaseUi::Paused, GoalPhaseUi::Blocked, GoalPhaseUi::Complete] {
        assert!(!phase.label_zh().is_empty());
    }
}

#[test]
fn round_ticks_derive_steps_reverted_ghosts_and_jump_index() {
    let entries = vec![
        user("u1", "第一问"),
        assistant("a1", "答", EntryStatus::Complete),
        tool("t1"),
        user("u2", "第二问"),
        assistant("a2", "答2", EntryStatus::Complete),
    ];
    let mut model =
        ChatUiModel::from_snapshot(snapshot(entries), options()).with_rewind_state(RewindStateView {
            reverted_entry_ids: vec!["u2".to_owned()],
            ghost_rounds: vec![RewindGhostRound { round_index: 2, entry_id: "u3".to_owned(), step_count: 4 }],
        });
    let ticks = model.round_ticks();
    assert_eq!(ticks.len(), 3);
    assert_eq!(ticks[0].round_index, 0);
    assert_eq!(ticks[0].entry_id, "u1");
    assert_eq!(ticks[0].step_count, 2);
    assert!(ticks[0].reached && !ticks[0].reverted);
    assert_eq!(ticks[1].entry_id, "u2");
    assert_eq!(ticks[1].step_count, 1);
    assert!(ticks[1].reverted, "宿主标记的已回退轮次为暗刻度");
    assert!(!ticks[1].reached);
    assert_eq!(ticks[2].round_index, 2);
    assert_eq!(ticks[2].entry_id, "u3");
    assert!(ticks[2].reverted && !ticks[2].reached, "未加载轮次保留暗刻度");
    assert_eq!(ticks[2].step_count, 4);
    // 点击已加载轮次：高亮 + 返回条目下标。
    assert_eq!(model.select_round(1), Some(3));
    assert_eq!(model.active_round, Some(1));
    assert_eq!(
        model.round_selected_event(&ticks[1]),
        ChatViewEvent::RoundSelected { round_index: 1, entry_id: "u2".to_owned(), reverted: true }
    );
    // 点击未加载暗刻度：高亮但不滚动（None）。
    assert_eq!(model.select_round(2), None);
    assert_eq!(model.active_round, Some(2));
    assert_eq!(model.select_round(99), None);
    // 用户消息回退入口事件（mode 由宿主决定）。
    assert_eq!(
        model.rewind_request_event("u1"),
        ChatViewEvent::RequestRewind { entry_id: "u1".to_owned(), mode: None }
    );
    // 无用户消息时不产生刻度。
    let bare =
        ChatUiModel::from_snapshot(snapshot(vec![assistant("a0", "无主", EntryStatus::Complete)]), options());
    assert!(bare.round_ticks().is_empty());
}

#[test]
fn smooth_stream_advances_without_changing_final_text_and_respects_reduce_motion() {
    let mut model = model();
    assert!(model.smooth_stream_active());
    let long = "一二三四五六七八九十".repeat(6); // 60 字符
    model.apply_event(&event(1, SessionEventKind::EntryUpserted { entry: user("u1", "问") }));
    model.apply_event(&event(
        2,
        SessionEventKind::EntryUpserted { entry: assistant("a1", &long, EntryStatus::Streaming) },
    ));
    assert_eq!(model.stream_display_text("a1", &long), "", "首帧不整段跳变");
    assert!(model.advance_stream());
    let partial = model.stream_display_text("a1", &long);
    assert!(!partial.is_empty() && partial.chars().count() < long.chars().count());
    assert!(long.starts_with(&partial));
    let first_revision = model.stream_revision;
    let mut guard = 0;
    while model.advance_stream() && guard < 100 {
        guard += 1;
    }
    assert_eq!(model.stream_display_text("a1", &long), long);
    assert!(model.stream_revision > first_revision);
    // 终态事件（Complete）直接显示完整原文，不受平滑影响。
    model.apply_event(&event(
        3,
        SessionEventKind::EntryUpserted { entry: assistant("a1", &long, EntryStatus::Complete) },
    ));
    assert_eq!(model.stream_display_text("a1", &long), long);
    // 新一轮流式：错误/审批立即推进到终态（优先于平滑）。
    let second = "甲乙丙丁戊己庚辛壬癸".repeat(4);
    model.apply_event(&event(
        4,
        SessionEventKind::EntryUpserted { entry: assistant("a2", &second, EntryStatus::Streaming) },
    ));
    assert_eq!(model.stream_display_text("a2", &second), "");
    model.apply_event(&event(5, SessionEventKind::Error { message: "网络错误".to_owned() }));
    assert_eq!(model.stream_display_text("a2", &second), second);
    assert_eq!(model.error_banner.as_deref(), Some("网络错误"));
    // reduce_motion / 平滑关闭：直接显示终态。
    let mut reduced = model.clone();
    reduced.set_reduce_motion(true);
    reduced.apply_event(&event(
        6,
        SessionEventKind::EntryUpserted { entry: assistant("a3", &long, EntryStatus::Streaming) },
    ));
    assert_eq!(reduced.stream_display_text("a3", &long), long);
    assert!(!reduced.advance_stream());
    let mut off = model.clone();
    off.set_preferences(ChatPreferences::default().with_smooth_stream(false));
    off.apply_event(&event(
        6,
        SessionEventKind::EntryUpserted { entry: assistant("a3", &long, EntryStatus::Streaming) },
    ));
    assert_eq!(off.stream_display_text("a3", &long), long);
    // flush_stream 在停止/审批时推进到终态。
    let mut flush = model.clone();
    flush.apply_event(&event(
        7,
        SessionEventKind::EntryUpserted { entry: assistant("a4", &long, EntryStatus::Streaming) },
    ));
    flush.flush_stream();
    assert_eq!(flush.stream_display_text("a4", &long), long);
    // 游标推进函数单调、有界。
    assert_eq!(advance_stream_cursor(0, 0), 0);
    let mut cursor = 0usize;
    while cursor < 100 {
        let next = advance_stream_cursor(cursor, 100);
        assert!(next > cursor && next <= 100);
        cursor = next;
    }
}

#[test]
fn reload_preserves_preferences_context_goal_rewind_attachments_and_entries() {
    let mut model = model();
    let prefs = ChatPreferences::default()
        .with_default_send_mode(SendModeUi::FollowUp)
        .with_enter_for_newline(false)
        .with_favorite_models(["m-a"]);
    model.set_preferences(prefs.clone());
    model.add_attachments(vec![ChatAttachment::new("C:\\a.txt", AttachmentKind::File)]);
    model.set_context_usage(Some(ContextUsageView { rounds: Some(2), ..ContextUsageView::default() }));
    model.set_goal(Some(GoalUiState::new("目标", GoalPhaseUi::Active, 1, 8)));
    model.set_rewind_state(RewindStateView {
        reverted_entry_ids: vec!["u2".to_owned()],
        ghost_rounds: vec![RewindGhostRound { round_index: 1, entry_id: "u2".to_owned(), step_count: 1 }],
    });
    model.expanded_tools.insert("tool-keep".to_owned());
    model.reload_from_snapshot(
        snapshot(vec![user("u1", "问"), assistant("a1", "答", EntryStatus::Complete)]),
        options(),
    );
    assert_eq!(model.preferences, prefs);
    assert_eq!(model.send_mode, SendModeUi::FollowUp);
    assert_eq!(model.attachments.len(), 1);
    assert_eq!(model.context_usage.as_ref().and_then(|usage| usage.rounds), Some(2));
    assert_eq!(model.goal.as_ref().map(|goal| goal.text.as_str()), Some("目标"));
    assert_eq!(model.round_ticks().len(), 2);
    assert!(model.is_tool_expanded("tool-keep"));
    assert_eq!(model.entries.len(), 2);
}
#[test]
fn entry_removed_and_notice_events_stay_consistent() {
    let mut model = model();
    model.apply_event(&event(
        1,
        SessionEventKind::EntryUpserted {
            entry: TranscriptEntry::Notice {
                id: "n1".to_owned(),
                turn_id: Some(1),
                level: NoticeLevel::Info,
                text: "提示".to_owned(),
                at_ms: 1,
            },
        },
    ));
    assert_eq!(model.entries.len(), 1);
    model.apply_event(&event(2, SessionEventKind::EntryRemoved { entry_id: "n1".to_owned() }));
    assert!(model.entries.is_empty());
}
