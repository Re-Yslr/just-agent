//! JA-19: Agent context-menu model / thinking intents stay out of the graph document.

use std::sync::{Arc, Mutex};

use just_flow_core::{
    ConversationId, FlowNode, NodeId, NodeKind, NodeTypeRegistry, Point, WorkflowDocument, validate_graph,
};
use just_flow_ui::{
    AgentSettingsSection, ContextAction, ConversationSettingsOption, ModelSpec, ThinkingLevel,
    WorkflowIntent, WorkflowMapHost, WorkflowMapProps, WorkflowMapState,
};

#[derive(Default)]
struct RecordingHost {
    intents: Mutex<Vec<WorkflowIntent>>,
}

impl RecordingHost {
    fn snapshot(&self) -> Vec<WorkflowIntent> {
        self.intents.lock().expect("host lock").clone()
    }
}

impl WorkflowMapHost for RecordingHost {
    fn on_intent(&self, intent: &WorkflowIntent) {
        self.intents.lock().expect("host lock").push(intent.clone());
    }
}

fn agent(id: &str, name: &str, conversation: &str, x: f32, y: f32) -> FlowNode {
    FlowNode::new(id, name, NodeKind::agent(conversation)).with_position(Point::new(x, y))
}

fn base_document() -> WorkflowDocument {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        agent("agent", "主代理", "conv-1", 0.0, 0.0),
        agent("worker", "助手", "conv-2", 0.0, 160.0),
        FlowNode::new("relay", "中转", NodeKind::relay()).with_position(Point::new(360.0, 0.0)),
    ];
    document.leader_node_id = Some(NodeId::from("agent"));
    document
}

fn model(id: &str, name: &str, upstream: &str, enabled: bool, levels: &[ThinkingLevel]) -> ModelSpec {
    ModelSpec {
        id: id.to_string(),
        provider_id: "provider".to_string(),
        name: name.to_string(),
        model_id: upstream.to_string(),
        context_window: 128_000,
        max_output_tokens: 16_000,
        input: Vec::new(),
        reasoning_levels: levels.to_vec(),
        enabled,
        created_at: 0,
        updated_at: 0,
    }
}

fn model_a() -> ModelSpec {
    model(
        "model-a",
        "均衡模型",
        "provider-a/balanced",
        true,
        &[ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::Medium, ThinkingLevel::High],
    )
}

fn model_b() -> ModelSpec {
    model("model-b", "高速模型", "provider-b/turbo", true, &[ThinkingLevel::Off, ThinkingLevel::High])
}

fn model_plain() -> ModelSpec {
    model("model-noreason", "无思考模型", "provider-d/plain", true, &[])
}

fn model_disabled() -> ModelSpec {
    model("model-disabled", "停用模型", "provider-c/disabled", false, &[ThinkingLevel::XHigh])
}

fn settings(
    conversation: &str,
    models: Vec<ModelSpec>,
    selected_model: Option<&str>,
    selected_thinking: Option<&str>,
) -> ConversationSettingsOption {
    ConversationSettingsOption {
        conversation_id: ConversationId::from(conversation),
        models,
        selected_model: selected_model.map(str::to_string),
        selected_thinking: selected_thinking.map(str::to_string),
    }
}

fn settings_a() -> ConversationSettingsOption {
    settings(
        "conv-1",
        vec![model_a(), model_b(), model_plain(), model_disabled()],
        Some("model-a"),
        Some("medium"),
    )
}

fn state_with_settings(
    document: WorkflowDocument,
    conversation_settings: Vec<ConversationSettingsOption>,
) -> (WorkflowMapState, Arc<RecordingHost>) {
    let host = Arc::new(RecordingHost::default());
    let host_handle: Arc<dyn WorkflowMapHost> = host.clone();
    let props = WorkflowMapProps::new(document, NodeTypeRegistry::builtin())
        .with_conversation_settings(conversation_settings);
    let state = WorkflowMapState::new(props).with_host(host_handle);
    (state, host)
}

fn state_with_judge_model(document: WorkflowDocument) -> (WorkflowMapState, Arc<RecordingHost>) {
    let host = Arc::new(RecordingHost::default());
    let host_handle: Arc<dyn WorkflowMapHost> = host.clone();
    let props = WorkflowMapProps::new(document, NodeTypeRegistry::builtin()).with_judge_models(vec![
        model_a(),
        model_b(),
        model_disabled(),
    ]);
    let state = WorkflowMapState::new(props).with_host(host_handle);
    (state, host)
}

#[test]
fn judge_node_opens_model_picker_and_emits_judge_intent() {
    let mut document = WorkflowDocument::new();
    document.nodes =
        vec![FlowNode::new("judge", "判断", NodeKind::judge("结果通过")).with_position(Point::new(0.0, 0.0))];
    let (mut state, _host) = state_with_judge_model(document);
    let judge_id = NodeId::from("judge");
    assert!(state.open_context_menu(judge_id.clone(), Point::new(40.0, 60.0)));
    let entries = state.context_agent_settings();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].section, AgentSettingsSection::Model);
    assert_eq!(entries[0].current_label, "跟随全局默认");
    assert!(entries[0].enabled);
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    let options = state.context_model_options();
    assert_eq!(
        options.iter().map(|option| option.label.as_str()).collect::<Vec<_>>(),
        vec!["跟随全局默认", "均衡模型", "高速模型"]
    );
    assert!(options.iter().all(|option| option.enabled));
    assert!(state.choose_context_model(Some("model-b".to_string())));
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::SetJudgeModel { node_id: judge_id, model_id: Some("model-b".to_string()) })
    );
    let node = state.document().node(&NodeId::from("judge")).unwrap();
    assert_eq!(node.kind, NodeKind::Judge { condition: "结果通过".to_string(), model_ref: None });

    // 已有显式模型时显示其名称；选择同一模型不重复发 intent。
    let mut selected_document = WorkflowDocument::new();
    selected_document.nodes = vec![FlowNode::new(
        "judge",
        "判断",
        NodeKind::Judge { condition: "结果通过".to_string(), model_ref: Some("model-a".to_string()) },
    )];
    let (mut selected, _host) = state_with_judge_model(selected_document);
    assert!(selected.open_context_menu(NodeId::from("judge"), Point::new(40.0, 60.0)));
    assert_eq!(selected.context_agent_settings()[0].current_label, "均衡模型");
    assert!(selected.open_agent_settings_menu(AgentSettingsSection::Model));
    selected.drain_intents();
    assert!(!selected.choose_context_model(Some("model-a".to_string())));
    assert!(selected.pending_intents().is_empty());
}

fn assert_valid_document(state: &WorkflowMapState) {
    let report = validate_graph(state.document());
    assert!(report.is_valid(), "workflow document must stay valid: {:?}", report.diagnostics());
}

fn agent_entry(state: &WorkflowMapState, section: AgentSettingsSection) -> just_flow_ui::AgentSettingsEntry {
    state
        .context_agent_settings()
        .into_iter()
        .find(|entry| entry.section == section)
        .expect("agent settings entry")
}

#[test]
fn agent_menu_entries_and_current_selection_follow_bound_conversation() {
    let document = base_document();
    assert!(validate_graph(&document).is_valid());
    let worker_settings = settings("conv-2", vec![model_b()], None, None);
    let (mut state, _host) = state_with_settings(document, vec![settings_a(), worker_settings]);
    let agent_id = NodeId::from("agent");

    assert!(state.open_context_menu(agent_id.clone(), Point::new(40.0, 60.0)));
    let actions = state.context_actions();
    assert_eq!(actions.len(), 5);
    assert!(actions.iter().any(|item| item.action == ContextAction::ToggleBypass
        && item.label == "首领不可屏蔽"
        && !item.enabled));
    let entries = state.context_agent_settings();
    assert_eq!(entries.len(), 2);
    let model_entry = agent_entry(&state, AgentSettingsSection::Model);
    assert_eq!(model_entry.label, "模型");
    assert!(model_entry.enabled);
    assert_eq!(model_entry.current_label, "均衡模型");
    assert!(model_entry.hint.is_empty());
    let thinking_entry = agent_entry(&state, AgentSettingsSection::Thinking);
    assert_eq!(thinking_entry.label, "思考强度");
    assert!(thinking_entry.enabled);
    assert_eq!(thinking_entry.current_label, "中");

    let models = state.context_model_options();
    assert_eq!(models.len(), 4);
    let default_model = models.first().expect("default model option");
    assert_eq!(default_model.model_id, None);
    assert_eq!(default_model.label, "跟随全局默认");
    assert!(default_model.enabled);
    assert!(!default_model.selected);
    assert_eq!(default_model.upstream_id, None);
    let balanced = models.iter().find(|option| option.model_id.as_deref() == Some("model-a")).unwrap();
    assert_eq!(balanced.label, "均衡模型");
    assert_eq!(balanced.upstream_id.as_deref(), Some("provider-a/balanced"));
    assert!(balanced.selected);
    assert!(balanced.enabled);
    let turbo = models.iter().find(|option| option.model_id.as_deref() == Some("model-b")).unwrap();
    assert_eq!(turbo.label, "高速模型");
    assert_eq!(turbo.upstream_id.as_deref(), Some("provider-b/turbo"));
    assert!(!turbo.selected);
    assert!(models.iter().any(|option| option.model_id.as_deref() == Some("model-noreason")));
    assert!(!models.iter().any(|option| option.model_id.as_deref() == Some("model-disabled")));

    let thinking = state.context_thinking_options();
    assert_eq!(thinking.len(), 8);
    let default_thinking = thinking.first().expect("default thinking option");
    assert_eq!(default_thinking.level, None);
    assert_eq!(default_thinking.label, "默认");
    assert!(default_thinking.enabled);
    assert!(!default_thinking.selected);
    let labels: Vec<&str> = thinking[1..].iter().map(|option| option.label.as_str()).collect();
    assert_eq!(labels, vec!["关闭", "最低", "低", "中", "高", "超高", "最大"]);
    let levels: Vec<Option<ThinkingLevel>> = thinking[1..].iter().map(|option| option.level).collect();
    assert_eq!(levels, ThinkingLevel::ALL.into_iter().map(Some).collect::<Vec<_>>());
    let by_level = |level: ThinkingLevel| {
        thinking
            .iter()
            .find(|option| option.level == Some(level))
            .unwrap_or_else(|| panic!("missing thinking level {level:?}"))
    };
    assert!(by_level(ThinkingLevel::Off).enabled);
    assert!(!by_level(ThinkingLevel::Off).selected);
    let minimal = by_level(ThinkingLevel::Minimal);
    assert!(!minimal.enabled);
    assert!(minimal.hint.contains("不支持"));
    assert!(by_level(ThinkingLevel::Low).enabled);
    let medium = by_level(ThinkingLevel::Medium);
    assert!(medium.enabled);
    assert!(medium.selected);
    assert!(by_level(ThinkingLevel::High).enabled);
    let xhigh = by_level(ThinkingLevel::XHigh);
    assert!(!xhigh.enabled);
    assert!(xhigh.hint.contains("不支持"));
    let max = by_level(ThinkingLevel::Max);
    assert!(!max.enabled);
    assert!(max.hint.contains("不支持"));

    // Another bound conversation sees only its own injected options and current selection.
    assert!(state.open_context_menu(NodeId::from("worker"), Point::default()));
    assert_eq!(agent_entry(&state, AgentSettingsSection::Model).current_label, "跟随全局默认");
    assert_eq!(agent_entry(&state, AgentSettingsSection::Thinking).current_label, "默认");
    let worker_models = state.context_model_options();
    assert_eq!(worker_models.len(), 2);
    assert!(worker_models[0].selected);
    assert!(worker_models.iter().any(|option| option.model_id.as_deref() == Some("model-b")));
    assert!(!worker_models.iter().any(|option| option.model_id.as_deref() == Some("model-a")));
    assert!(state.context_thinking_options().iter().skip(1).all(|option| option.enabled));

    // Non-Agent nodes never expose the settings section or emit settings intents.
    assert!(state.open_context_menu(NodeId::from("relay"), Point::default()));
    assert!(state.context_agent_settings().is_empty());
    assert!(state.context_model_options().is_empty());
    assert!(state.context_thinking_options().is_empty());
    assert_eq!(state.context_actions().len(), 4);
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(!state.choose_context_model(Some("model-a".to_string())));
    assert!(!state.choose_context_thinking(Some(ThinkingLevel::High)));
    assert!(state.pending_intents().is_empty());
}

#[test]
fn agent_model_and_thinking_menu_paths_emit_intents_and_keep_document_unchanged() {
    let original = base_document();
    let (mut state, host) = state_with_settings(original.clone(), vec![settings_a()]);
    let agent_id = NodeId::from("agent");
    let conv_id = ConversationId::from("conv-1");
    let initial_settings = state.conversation_settings(&conv_id).expect("injected settings").clone();

    // Right-click Agent -> expand Model -> choose -> SetAgentModel.
    assert!(state.open_context_menu(agent_id.clone(), Point::new(20.0, 30.0)));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert_eq!(state.agent_settings_section(), Some(AgentSettingsSection::Model));
    let before_doc = state.document().clone();
    assert!(state.choose_context_model(Some("model-b".to_string())));
    let model_intent = WorkflowIntent::SetAgentModel {
        node_id: agent_id.clone(),
        conversation_id: conv_id.clone(),
        model_id: Some("model-b".to_string()),
    };
    assert_eq!(state.drain_intents(), vec![model_intent.clone()]);
    assert_eq!(host.snapshot(), vec![model_intent]);
    assert!(state.context_menu_state().is_none());
    assert!(state.agent_settings_section().is_none());
    // Intent emission never mutates the graph document or optimistically marks the choice saved.
    assert_eq!(state.document(), &before_doc);
    assert_eq!(state.document(), &original);
    assert_eq!(state.document().node(&agent_id).unwrap().kind, NodeKind::agent("conv-1"));
    assert_eq!(state.conversation_settings(&conv_id), Some(&initial_settings));
    assert_eq!(state.scene_stats(), (3, 0));
    assert_valid_document(&state);
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert_eq!(agent_entry(&state, AgentSettingsSection::Model).current_label, "均衡模型");
    // Only the host push of the updated SessionOptions projection changes the visible selection.
    let mut updated_model = initial_settings.clone();
    updated_model.selected_model = Some("model-b".to_string());
    state.apply_conversation_settings(vec![updated_model]);
    assert_eq!(agent_entry(&state, AgentSettingsSection::Model).current_label, "高速模型");
    assert_eq!(state.document(), &before_doc);
    state.close_context_menu();

    // Right-click Agent -> expand Thinking strength -> choose -> SetAgentThinking.
    state.apply_conversation_settings(vec![initial_settings.clone()]);
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert_eq!(state.agent_settings_section(), Some(AgentSettingsSection::Thinking));
    let before_thinking_doc = state.document().clone();
    assert!(state.choose_context_thinking(Some(ThinkingLevel::High)));
    let thinking_intent = WorkflowIntent::SetAgentThinking {
        node_id: agent_id.clone(),
        conversation_id: conv_id.clone(),
        thinking_level: Some(ThinkingLevel::High),
    };
    assert_eq!(state.drain_intents(), vec![thinking_intent.clone()]);
    assert_eq!(host.snapshot().last(), Some(&thinking_intent));
    assert!(state.context_menu_state().is_none());
    assert_eq!(state.document(), &before_thinking_doc);
    assert_eq!(state.document(), &original);
    assert_eq!(state.document().node(&agent_id).unwrap().kind, NodeKind::agent("conv-1"));
    assert_eq!(state.conversation_settings(&conv_id), Some(&initial_settings));
    assert_valid_document(&state);

    // Host pushes new thinking settings; reopening shows the new label, not a fabricated success.
    let mut updated_thinking = initial_settings.clone();
    updated_thinking.selected_thinking = Some("high".to_string());
    state.apply_conversation_settings(vec![updated_thinking]);
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert_eq!(agent_entry(&state, AgentSettingsSection::Thinking).current_label, "高");

    // Following the global default is an explicit None intent.
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(state.choose_context_model(None));
    assert_eq!(
        state.drain_intents(),
        vec![WorkflowIntent::SetAgentModel { node_id: agent_id, conversation_id: conv_id, model_id: None }]
    );
    assert_eq!(state.document(), &original);
    assert_valid_document(&state);
}

#[test]
fn unsupported_thinking_levels_are_disabled_with_hints_and_rejected() {
    let mut settings_b = settings_a();
    settings_b.selected_model = Some("model-b".to_string());
    settings_b.selected_thinking = None;
    let (mut state, host) = state_with_settings(base_document(), vec![settings_b]);
    let agent_id = NodeId::from("agent");
    let conv_id = ConversationId::from("conv-1");
    let before_doc = state.document().clone();
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    let thinking = state.context_thinking_options();
    let default = &thinking[0];
    assert_eq!(default.level, None);
    assert!(default.enabled);
    assert!(default.selected);
    let check = |level: ThinkingLevel, enabled: bool| {
        let option = thinking.iter().find(|option| option.level == Some(level)).unwrap();
        assert_eq!(option.enabled, enabled, "level {level:?}");
        if enabled {
            assert!(option.hint.is_empty());
        } else {
            assert!(option.hint.contains("不支持"), "missing Chinese unsupported hint: {}", option.hint);
        }
    };
    check(ThinkingLevel::Off, true);
    check(ThinkingLevel::Minimal, false);
    check(ThinkingLevel::Low, false);
    check(ThinkingLevel::Medium, false);
    check(ThinkingLevel::High, true);
    check(ThinkingLevel::XHigh, false);
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(!state.choose_context_thinking(Some(ThinkingLevel::Medium)));
    assert!(state.pending_intents().is_empty());
    assert!(host.snapshot().is_empty());
    assert_eq!(state.document(), &before_doc);
    assert!(state.choose_context_thinking(Some(ThinkingLevel::High)));
    let intent = WorkflowIntent::SetAgentThinking {
        node_id: agent_id.clone(),
        conversation_id: conv_id,
        thinking_level: Some(ThinkingLevel::High),
    };
    assert_eq!(state.drain_intents(), vec![intent]);
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);

    // A model with no declared reasoning_levels disables all six explicit levels.
    let mut plain = settings_a();
    plain.selected_model = Some("model-noreason".to_string());
    plain.selected_thinking = Some("low".to_string());
    state.apply_conversation_settings(vec![plain]);
    assert!(state.open_context_menu(agent_id, Point::default()));
    let plain_options = state.context_thinking_options();
    assert!(plain_options[0].enabled);
    assert!(plain_options[0].hint.contains("默认"));
    for option in &plain_options[1..] {
        assert!(!option.enabled, "level {:?} must be unsupported", option.level);
        assert!(option.hint.contains("不支持"));
    }
    let low = plain_options.iter().find(|option| option.level == Some(ThinkingLevel::Low)).unwrap();
    assert!(low.selected);
    assert!(!low.enabled);
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(!state.choose_context_thinking(Some(ThinkingLevel::Off)));
    assert!(state.pending_intents().is_empty());
    assert_valid_document(&state);
}

#[test]
fn model_options_show_enabled_models_upstream_ids_and_unavailable_current_selection() {
    let mut disabled_b = model_b();
    disabled_b.enabled = false;
    let selected_disabled = settings(
        "conv-1",
        vec![model_a(), disabled_b, model_plain(), model_disabled()],
        Some("model-b"),
        Some("high"),
    );
    let (mut state, _host) = state_with_settings(base_document(), vec![selected_disabled]);
    let agent_id = NodeId::from("agent");
    let before_doc = state.document().clone();
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert_eq!(agent_entry(&state, AgentSettingsSection::Model).current_label, "高速模型");
    let options = state.context_model_options();
    assert_eq!(options.len(), 4); // default, model-a, model-noreason, disabled current model-b
    assert!(!options.iter().any(|option| option.model_id.as_deref() == Some("model-disabled")));
    let current_disabled =
        options.iter().find(|option| option.model_id.as_deref() == Some("model-b")).unwrap();
    assert!(current_disabled.selected);
    assert!(!current_disabled.enabled);
    assert_eq!(current_disabled.upstream_id.as_deref(), Some("provider-b/turbo"));
    assert!(current_disabled.hint.contains("未启用"));
    // Reasoning levels remain tied to the selected (even disabled) model spec.
    let thinking = state.context_thinking_options();
    let off = thinking.iter().find(|option| option.level == Some(ThinkingLevel::Off)).unwrap();
    let high = thinking.iter().find(|option| option.level == Some(ThinkingLevel::High)).unwrap();
    let minimal = thinking.iter().find(|option| option.level == Some(ThinkingLevel::Minimal)).unwrap();
    assert!(off.enabled);
    assert!(high.enabled);
    assert!(high.selected);
    assert!(!minimal.enabled);

    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.choose_context_model(Some("model-b".to_string()))); // already selected: no duplicate intent
    assert!(state.pending_intents().is_empty());
    // A disabled current option is rejected before touching menu/submenu state.
    assert_eq!(state.agent_settings_section(), Some(AgentSettingsSection::Model));
    assert!(state.context_menu_state().is_some());
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert!(!state.choose_context_model(Some("model-disabled".to_string())));
    assert!(!state.choose_context_model(Some("missing".to_string())));
    assert!(state.pending_intents().is_empty());
    assert!(state.choose_context_model(Some("model-a".to_string())));
    assert_eq!(
        state.drain_intents(),
        vec![WorkflowIntent::SetAgentModel {
            node_id: agent_id.clone(),
            conversation_id: ConversationId::from("conv-1"),
            model_id: Some("model-a".to_string()),
        }]
    );
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);

    // Unknown selected id: visible as disabled current row; default reset is still allowed.
    let unknown_selected = settings("conv-1", vec![model_a()], Some("missing"), None);
    state.apply_conversation_settings(vec![unknown_selected]);
    assert!(state.open_context_menu(agent_id, Point::default()));
    assert!(agent_entry(&state, AgentSettingsSection::Model).current_label.contains("未知模型"));
    let options = state.context_model_options();
    let unknown = options.iter().find(|option| option.model_id.as_deref() == Some("missing")).unwrap();
    assert!(unknown.selected);
    assert!(!unknown.enabled);
    assert!(unknown.hint.contains("不在"));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.choose_context_model(Some("missing".to_string())));
    assert!(state.pending_intents().is_empty());
    // The unchanged-choice click closed the menu; reopen before resetting to the default.
    assert!(state.open_context_menu(NodeId::from("agent"), Point::default()));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(state.choose_context_model(None));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::SetAgentModel {
            node_id: NodeId::from("agent"),
            conversation_id: ConversationId::from("conv-1"),
            model_id: None,
        }]
    );
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);
}

#[test]
fn missing_injected_settings_and_read_only_keep_entries_visible_disabled_without_intents() {
    let agent_id = NodeId::from("agent");
    let before_doc = base_document();
    let (mut state, host) = state_with_settings(before_doc.clone(), Vec::new());
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    let entries = state.context_agent_settings();
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert!(!entry.enabled);
        assert!(entry.current_label.contains("宿主未提供模型/思考选项"));
        assert!(entry.hint.contains("宿主未提供模型/思考选项"));
    }
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert_eq!(state.agent_settings_section(), None);
    assert!(!state.choose_context_model(Some("model-a".to_string())));
    assert!(!state.choose_context_model(None));
    assert!(!state.choose_context_thinking(Some(ThinkingLevel::High)));
    assert!(!state.choose_context_thinking(None));
    assert!(state.pending_intents().is_empty());
    assert!(host.snapshot().is_empty());
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);

    // Only settings for a different conversation do not count as injected data for this Agent.
    state.apply_conversation_settings(vec![settings("conv-2", vec![model_a()], None, None)]);
    assert!(state.context_agent_settings().iter().all(|entry| !entry.enabled));
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.choose_context_thinking(None));
    assert!(state.pending_intents().is_empty());

    // An effectively empty settings struct behaves like missing data.
    state.apply_conversation_settings(vec![settings("conv-1", Vec::new(), None, None)]);
    let empty_entries = state.context_agent_settings();
    assert!(empty_entries.iter().all(|entry| !entry.enabled));
    assert!(empty_entries.iter().all(|entry| entry.hint.contains("宿主未提供模型/思考选项")));
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(state.pending_intents().is_empty());

    // Read-only: entries stay visible, keep current labels, but are disabled and never emit.
    let (mut read_only, read_only_host) = state_with_settings(before_doc.clone(), vec![settings_a()]);
    read_only.apply_editable(false);
    assert!(read_only.open_context_menu(agent_id, Point::default()));
    let entries = read_only.context_agent_settings();
    assert_eq!(entries.len(), 2);
    let model_entry = entries.iter().find(|entry| entry.section == AgentSettingsSection::Model).unwrap();
    assert!(!model_entry.enabled);
    assert_eq!(model_entry.current_label, "均衡模型");
    assert!(model_entry.hint.contains("只读"));
    let thinking_entry =
        entries.iter().find(|entry| entry.section == AgentSettingsSection::Thinking).unwrap();
    assert!(!thinking_entry.enabled);
    assert_eq!(thinking_entry.current_label, "中");
    assert!(thinking_entry.hint.contains("只读"));
    assert!(!read_only.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!read_only.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(!read_only.choose_context_model(Some("model-b".to_string())));
    assert!(!read_only.choose_context_thinking(Some(ThinkingLevel::High)));
    assert!(read_only.pending_intents().is_empty());
    assert!(read_only_host.snapshot().is_empty());
    assert_eq!(read_only.document(), &before_doc);
    assert_valid_document(&read_only);
    // Existing read-only menu gating for old actions is unchanged: only OpenInspector stays enabled.
    let action = read_only
        .context_actions()
        .into_iter()
        .find(|item| item.action == ContextAction::OpenInspector)
        .unwrap();
    assert!(action.enabled);
}

#[test]
fn default_model_thinking_levels_are_deferred_to_host_and_host_failure_is_not_faked() {
    let mut initial = settings_a();
    initial.selected_model = None;
    initial.selected_thinking = None;
    let (mut state, host) = state_with_settings(base_document(), vec![initial.clone()]);
    let agent_id = NodeId::from("agent");
    let conv_id = ConversationId::from("conv-1");
    let before_doc = state.document().clone();
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    let thinking = state.context_thinking_options();
    assert!(thinking[0].selected);
    assert!(thinking[1..].iter().all(|option| option.enabled && !option.selected));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(state.choose_context_thinking(Some(ThinkingLevel::XHigh)));
    let intent = WorkflowIntent::SetAgentThinking {
        node_id: agent_id.clone(),
        conversation_id: conv_id.clone(),
        thinking_level: Some(ThinkingLevel::XHigh),
    };
    assert_eq!(state.drain_intents(), vec![intent.clone()]);
    assert_eq!(host.snapshot(), vec![intent]);
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);

    // Host failure / no wiring: pushing old settings (or nothing) must not show the choice as saved.
    state.apply_conversation_settings(vec![initial.clone()]);
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert_eq!(agent_entry(&state, AgentSettingsSection::Thinking).current_label, "默认");
    let after_failure = state.context_thinking_options();
    assert!(after_failure[0].selected);
    assert!(!after_failure.iter().any(|option| option.selected && option.level.is_some()));

    // Host accepted and pushed SessionOptions: UI now reflects the saved value.
    let mut accepted = initial.clone();
    accepted.selected_thinking = Some("xhigh".to_string());
    state.apply_conversation_settings(vec![accepted]);
    assert_eq!(agent_entry(&state, AgentSettingsSection::Thinking).current_label, "超高");
    let saved = state.context_thinking_options();
    assert!(!saved[0].selected);
    assert!(saved.iter().any(|option| option.level == Some(ThinkingLevel::XHigh) && option.selected));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(!state.choose_context_thinking(Some(ThinkingLevel::XHigh))); // unchanged choice: no redundant intent
    assert!(state.context_menu_state().is_none());
    assert!(state.pending_intents().is_empty());
    assert_eq!(state.document(), &before_doc);

    // Clearing to default emits an explicit None.
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    assert!(state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert!(state.choose_context_thinking(None));
    assert_eq!(
        state.drain_intents(),
        vec![WorkflowIntent::SetAgentThinking {
            node_id: agent_id,
            conversation_id: conv_id,
            thinking_level: None,
        }]
    );
    assert_eq!(state.document(), &before_doc);
    assert_valid_document(&state);
}
fn assert_entries_unavailable_and_reject_all(
    state: &mut WorkflowMapState,
    host: &RecordingHost,
    before_doc: &WorkflowDocument,
) {
    assert!(state.context_menu_state().is_some());
    let entries = state.context_agent_settings();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|entry| !entry.enabled));
    // Disabled entries expose no selectable options to direct controller callers either.
    assert!(state.context_model_options().is_empty());
    assert!(state.context_thinking_options().is_empty());
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Model));
    assert!(!state.open_agent_settings_menu(AgentSettingsSection::Thinking));
    assert_eq!(state.agent_settings_section(), None);
    for model_id in [Some("model-a".to_string()), None] {
        assert!(!state.choose_context_model(model_id));
        assert!(state.context_menu_state().is_some());
        assert_eq!(state.agent_settings_section(), None);
    }
    for level in [Some(ThinkingLevel::High), None] {
        assert!(!state.choose_context_thinking(level));
        assert!(state.context_menu_state().is_some());
        assert_eq!(state.agent_settings_section(), None);
    }
    assert!(state.pending_intents().is_empty());
    assert!(host.snapshot().is_empty());
    assert_eq!(state.document(), before_doc);
    assert_valid_document(state);
}

#[test]
fn empty_projection_disables_controller_options_and_rejects_all_choices_without_callbacks() {
    let before_doc = base_document();
    let (mut state, host) =
        state_with_settings(before_doc.clone(), vec![settings("conv-1", Vec::new(), None, None)]);
    let agent_id = NodeId::from("agent");
    assert!(state.open_context_menu(agent_id.clone(), Point::default()));
    let entries = state.context_agent_settings();
    assert!(entries.iter().all(|entry| entry.hint.contains("宿主未提供模型/思考选项")));
    assert_entries_unavailable_and_reject_all(&mut state, &host, &before_doc);

    // Losing the matching projection while the submenu is open clears the submenu state too.
    let (mut transitioned, transitioned_host) = state_with_settings(before_doc.clone(), vec![settings_a()]);
    assert!(transitioned.open_context_menu(agent_id, Point::default()));
    assert!(transitioned.open_agent_settings_menu(AgentSettingsSection::Model));
    let mut changed = before_doc.clone();
    let agent_node = changed.nodes.iter_mut().find(|node| node.id.as_str() == "agent").unwrap();
    agent_node.kind = NodeKind::agent("missing-conversation");
    transitioned.apply_document(changed);
    assert!(transitioned.context_menu_state().is_some());
    assert_eq!(transitioned.agent_settings_section(), None);
    let changed_doc = transitioned.document().clone();
    assert_entries_unavailable_and_reject_all(&mut transitioned, &transitioned_host, &changed_doc);
}

#[test]
fn all_models_disabled_without_selection_rejects_all_controller_choices_without_callbacks() {
    let mut disabled_a = model_a();
    disabled_a.enabled = false;
    let mut disabled_b = model_b();
    disabled_b.enabled = false;
    let before_doc = base_document();
    let projection = settings("conv-1", vec![disabled_a, disabled_b], None, None);
    let (mut state, host) = state_with_settings(before_doc.clone(), vec![projection]);
    assert!(state.open_context_menu(NodeId::from("agent"), Point::default()));
    let entries = state.context_agent_settings();
    assert!(entries.iter().all(|entry| entry.hint.contains("宿主未提供模型/思考选项")));
    assert_entries_unavailable_and_reject_all(&mut state, &host, &before_doc);
}

#[test]
fn read_only_projection_disables_controller_options_and_rejects_all_choices_without_callbacks() {
    let before_doc = base_document();
    let (mut state, host) = state_with_settings(before_doc.clone(), vec![settings_a()]);
    state.apply_editable(false);
    assert!(state.open_context_menu(NodeId::from("agent"), Point::default()));
    let entries = state.context_agent_settings();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|entry| !entry.enabled && entry.hint.contains("只读")));
    assert_entries_unavailable_and_reject_all(&mut state, &host, &before_doc);
}
