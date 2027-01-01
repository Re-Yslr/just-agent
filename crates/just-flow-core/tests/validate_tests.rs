mod common;

use just_flow_core::*;
use serde_json::json;

fn update_dispatch_targets(document: &mut WorkflowDocument, targets: &[&str]) {
    let dispatch_id = NodeId::from("dispatch");
    let node = document.node_mut(&dispatch_id).expect("dispatch node");
    node.kind = NodeKind::dispatch(targets.iter().copied());
}

#[test]
fn valid_graph_with_cycle_and_loader_context_passes() {
    let document = common::valid_cycle_graph();
    let report = validate_graph(&document);
    assert!(report.is_valid(), "unexpected diagnostics: {:?}", report.diagnostics);

    let registry = NodeTypeRegistry::builtin();
    let report = validate_graph_with_types(&document, &registry);
    assert!(report.is_valid(), "unexpected diagnostics: {:?}", report.diagnostics);
    assert!(report.diagnostics().is_empty());
    assert!(ports_compatible(PortDataType::Flow, PortDataType::Text));

    // 自环也属于允许的环
    let mut with_self_loop = common::valid_cycle_graph();
    with_self_loop.push_edge(common::link("self", "leader", "output", "leader", "input"));
    let report = validate_graph(&with_self_loop);
    assert!(report.is_valid(), "self loop should be allowed: {:?}", report.diagnostics);

    let mut wrong_version = common::valid_cycle_graph();
    wrong_version.schema_version = 99;
    let report = validate_graph(&wrong_version);
    assert!(report.has_code(GraphDiagnosticCode::UnsupportedSchemaVersion));

    let report = GraphDiagnostic::global(GraphDiagnosticCode::LeaderMissing, "x");
    assert_eq!(report.code.as_str(), "leader_missing");
}

#[test]
fn leader_must_exist_be_enabled_agent() {
    let mut document = common::valid_cycle_graph();
    document.leader_node_id = None;
    assert!(validate_graph(&document).has_code(GraphDiagnosticCode::LeaderMissing));

    document.leader_node_id = Some(NodeId::from("ghost"));
    assert!(validate_graph(&document).has_code(GraphDiagnosticCode::LeaderNotFound));

    document.leader_node_id = Some(NodeId::from("loader"));
    assert!(validate_graph(&document).has_code(GraphDiagnosticCode::LeaderNotAgent));

    document.leader_node_id = Some(NodeId::from("leader"));
    document.node_mut(&NodeId::from("leader")).unwrap().enabled = false;
    let report = validate_graph(&document);
    assert!(report.has_code(GraphDiagnosticCode::LeaderDisabled));

    // 首领判断不能只比较 type_id 字符串：插件节点即使 type_id 写成 "agent" 也不是 Agent
    let mut lookalike = common::valid_cycle_graph();
    lookalike.node_mut(&NodeId::from("leader")).unwrap().kind = NodeKind::plugin("agent", json!({}));
    assert!(validate_graph(&lookalike).has_code(GraphDiagnosticCode::LeaderNotAgent));
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == GraphDiagnosticCode::LeaderDisabled)
        .unwrap();
    assert_eq!(diagnostic.node_id, Some(NodeId::from("leader")));
}

#[test]
fn node_name_conversation_loader_dispatch_and_judge_diagnostics() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        FlowNode::new("dup", "D1", NodeKind::relay()),
        FlowNode::new("dup", "D2", NodeKind::relay()),
        FlowNode::new("empty-name", "   ", NodeKind::relay()),
        FlowNode::new("same1", "同名", NodeKind::relay()),
        FlowNode::new("same2", "同名", NodeKind::relay()),
        FlowNode::new("agent-empty", "空对话", NodeKind::agent("")),
        FlowNode::new("agent-a", "甲", NodeKind::agent("conv-shared")),
        FlowNode::new("agent-b", "乙", NodeKind::agent("conv-shared")),
        common::loader("l-prompt", "加载1", LoaderConfig::Prompt { text: " ".to_string() }),
        common::loader("l-file", "加载2", LoaderConfig::File { path: String::new() }),
        common::loader("l-skill", "加载3", LoaderConfig::Skill { skill_id: " ".to_string() }),
        common::loader("l-mcp", "加载4", LoaderConfig::Mcp { mcp_id: String::new() }),
        common::judge("j-empty", "条件空", "   "),
        FlowNode::new("plugin-empty", "插件空", NodeKind::plugin("", json!({}))),
        common::dispatch("dispatch-empty", "空分发", &[]),
        common::dispatch("dispatch-bad", "坏分发", &["甲", "甲", "不存在", "丁丁"]),
        common::judge("j-ding", "丁丁", "成立吗"),
    ];
    document.set_leader("agent-a");

    let report = validate_graph(&document);
    for code in [
        GraphDiagnosticCode::DuplicateNodeId,
        GraphDiagnosticCode::EmptyNodeName,
        GraphDiagnosticCode::DuplicateNodeName,
        GraphDiagnosticCode::AgentConversationMissing,
        GraphDiagnosticCode::AgentConversationDuplicate,
        GraphDiagnosticCode::LoaderConfigInvalid,
        GraphDiagnosticCode::JudgeConditionEmpty,
        GraphDiagnosticCode::PluginTypeMissing,
        GraphDiagnosticCode::DispatchNoTargets,
        GraphDiagnosticCode::DispatchTargetDuplicate,
        GraphDiagnosticCode::DispatchTargetNotFound,
        GraphDiagnosticCode::DispatchTargetNotAgent,
    ] {
        assert!(report.has_code(code), "missing {code:?}: {:?}", report.diagnostics);
    }
    assert_eq!(
        report.diagnostics.iter().filter(|d| d.code == GraphDiagnosticCode::LoaderConfigInvalid).count(),
        4
    );
    let duplicate_node =
        report.diagnostics.iter().find(|d| d.code == GraphDiagnosticCode::DuplicateNodeId).unwrap();
    assert_eq!(duplicate_node.node_id, Some(NodeId::from("dup")));
    let duplicate_name = report
        .diagnostics
        .iter()
        .filter(|d| d.code == GraphDiagnosticCode::DuplicateNodeName)
        .collect::<Vec<_>>();
    assert_eq!(duplicate_name.len(), 1);
    assert_eq!(duplicate_name[0].node_id, Some(NodeId::from("same2")));
    let conversation_dup = report
        .diagnostics
        .iter()
        .find(|d| d.code == GraphDiagnosticCode::AgentConversationDuplicate)
        .unwrap();
    assert_eq!(conversation_dup.node_id, Some(NodeId::from("agent-b")));
    for diagnostic in &report.diagnostics {
        assert!(!diagnostic.message.is_empty());
    }
}

#[test]
fn edge_endpoint_port_type_context_and_duplicate_diagnostics() {
    let mut document = common::valid_cycle_graph();
    document.edges.push(common::link("e-src-missing", "ghost", "output", "leader", "input"));
    document.edges.push(common::link("e-dst-missing", "leader", "output", "ghost", "input"));
    document.edges.push(common::link("e-src-port", "leader", "nope", "role1", "input"));
    document.edges.push(common::link("e-dst-port", "leader", "output", "role1", "nope"));
    document.edges.push(common::link("e-type", "loader", "context", "role1", "input"));
    document.edges.push(common::link("e-ctx", "role1", "output", "leader", "context"));
    document.edges.push(common::link("e-dangling", "dispatch", "已移除", "role1", "input"));
    document.edges.push(common::link("e-dup-conn", "leader", "output", "dispatch", "input"));
    document.edges.push(common::link("e-dup-id", "leader", "output", "role2", "input"));
    document.edges.push(common::link("e-dup-id", "role2", "output", "role1", "input"));

    let report = validate_graph(&document);
    for code in [
        GraphDiagnosticCode::EdgeSourceNodeMissing,
        GraphDiagnosticCode::EdgeTargetNodeMissing,
        GraphDiagnosticCode::EdgeSourcePortMissing,
        GraphDiagnosticCode::EdgeTargetPortMissing,
        GraphDiagnosticCode::IncompatiblePortTypes,
        GraphDiagnosticCode::ContextRequiresLoader,
        GraphDiagnosticCode::DanglingDynamicPort,
        GraphDiagnosticCode::DuplicateEdge,
        GraphDiagnosticCode::DuplicateEdgeId,
    ] {
        assert!(report.has_code(code), "missing {code:?}: {:?}", report.diagnostics);
    }
    let by_edge = |edge_id: &str, code: GraphDiagnosticCode| {
        report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.edge_id == Some(EdgeId::from(edge_id)) && diagnostic.code == code)
    };
    assert!(by_edge("e-src-missing", GraphDiagnosticCode::EdgeSourceNodeMissing));
    assert!(by_edge("e-dst-missing", GraphDiagnosticCode::EdgeTargetNodeMissing));
    assert!(by_edge("e-src-port", GraphDiagnosticCode::EdgeSourcePortMissing));
    assert!(by_edge("e-dst-port", GraphDiagnosticCode::EdgeTargetPortMissing));
    assert!(by_edge("e-type", GraphDiagnosticCode::IncompatiblePortTypes));
    assert!(by_edge("e-ctx", GraphDiagnosticCode::ContextRequiresLoader));
    assert!(by_edge("e-ctx", GraphDiagnosticCode::IncompatiblePortTypes));
    assert!(by_edge("e-dangling", GraphDiagnosticCode::DanglingDynamicPort));
    assert!(by_edge("e-dup-conn", GraphDiagnosticCode::DuplicateEdge));
    assert!(by_edge("e-dup-id", GraphDiagnosticCode::DuplicateEdgeId));
}

#[test]
fn removing_a_dispatch_target_makes_its_port_dangling() {
    let mut document = common::valid_cycle_graph();
    let registry = NodeTypeRegistry::builtin();
    let dispatch_id = NodeId::from("dispatch");
    let ports = registry.ports_for_node(document.node(&dispatch_id).unwrap()).unwrap();
    assert_eq!(ports.outputs.len(), 2);

    update_dispatch_targets(&mut document, &["研究员"]);
    let ports = registry.ports_for_node(document.node(&dispatch_id).unwrap()).unwrap();
    let names: Vec<&str> = ports.outputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["研究员"]);

    let report = validate_graph(&document);
    assert!(report.has_code(GraphDiagnosticCode::DanglingDynamicPort));
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == GraphDiagnosticCode::DanglingDynamicPort)
        .unwrap();
    assert_eq!(diagnostic.edge_id, Some(EdgeId::from("e3")));
    assert!(diagnostic.message.contains("写作者"));
}

#[test]
fn unique_ports_and_plugin_params_are_checked_with_registry() {
    let mut registry = NodeTypeRegistry::builtin();
    let mut unique = common::plugin_descriptor("demo.unique", "唯一口插件");
    unique.inputs = vec![PortDescriptor::unique("input", PortDataType::Text)];
    unique.outputs = vec![PortDescriptor::unique("output", PortDataType::Text)];
    registry.register(unique).unwrap();

    let mut form = common::plugin_descriptor("demo.form", "表单插件");
    form.inputs = vec![PortDescriptor::new("input", PortDataType::Flow)];
    form.outputs = vec![PortDescriptor::new("output", PortDataType::Flow)];
    form.params_schema = json!({
        "type": "object",
        "required": ["title"],
        "properties": {
            "title": { "type": "string", "minLength": 2 },
            "count": { "type": "integer", "default": 1, "minimum": 1 }
        },
        "additionalProperties": false
    });
    registry.register(form).unwrap();

    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::agent("role", "角色", "conv-role"),
        common::plugin("unique", "唯一口", "demo.unique", json!({})),
        common::plugin("form", "表单", "demo.form", json!({"title": "x", "extra": true})),
    ];
    document.set_leader("leader");
    document.edges = vec![
        common::link("u-in-1", "leader", "output", "unique", "input"),
        common::link("u-in-2", "role", "output", "unique", "input"),
        common::link("u-out-1", "unique", "output", "leader", "input"),
        common::link("u-out-2", "unique", "output", "role", "input"),
    ];

    let report = validate_graph_with_types(&document, &registry);
    let unique_errors: Vec<&GraphDiagnostic> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == GraphDiagnosticCode::UniquePortViolation)
        .collect();
    assert_eq!(unique_errors.len(), 2, "diagnostics: {:?}", report.diagnostics);
    assert!(
        unique_errors
            .iter()
            .any(|d| d.edge_id == Some(EdgeId::from("u-in-2")) && d.message.contains("唯一输入口"))
    );
    assert!(
        unique_errors
            .iter()
            .any(|d| d.edge_id == Some(EdgeId::from("u-out-2")) && d.message.contains("唯一输出口"))
    );

    let param_errors: Vec<&GraphDiagnostic> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == GraphDiagnosticCode::PluginParamsInvalid)
        .collect();
    assert_eq!(param_errors.len(), 2, "diagnostics: {:?}", report.diagnostics);
    assert!(param_errors.iter().all(|d| d.node_id == Some(NodeId::from("form"))));
    assert!(param_errors.iter().any(|d| d.message.contains("$.title") && d.message.contains("长度")));
    assert!(
        param_errors.iter().any(|d| d.message.contains("$.extra") && d.message.contains("不允许未知字段"))
    );
    assert_eq!(report.diagnostics.len(), 4, "unexpected diagnostics: {:?}", report.diagnostics);
}

#[test]
fn plugin_types_are_permissive_without_registry_and_checked_with_types() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::plugin("p", "外部节点", "unknown.type", json!({"x": 1})),
    ];
    document.set_leader("leader");

    let permissive = validate_graph(&document);
    assert!(
        permissive.is_valid(),
        "default validation should tolerate unknown plugin type: {:?}",
        permissive.diagnostics
    );

    let strict = validate_graph_with_types(&document, &NodeTypeRegistry::builtin());
    assert!(strict.has_code(GraphDiagnosticCode::UnknownNodeType));
    let diagnostic = strict
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == GraphDiagnosticCode::UnknownNodeType)
        .unwrap();
    assert_eq!(diagnostic.node_id, Some(NodeId::from("p")));

    let mut reserved = document.clone();
    reserved.node_mut(&NodeId::from("p")).unwrap().kind = NodeKind::plugin("agent", json!({}));
    let report = validate_graph(&reserved);
    assert!(report.has_code(GraphDiagnosticCode::UnknownNodeType));
}

#[test]
fn empty_node_and_edge_ids_are_rejected() {
    let mut document = common::valid_cycle_graph();
    document.push_node(FlowNode::new("", "空 ID 节点", NodeKind::relay()));
    document.push_edge(common::link("", "leader", "output", "role1", "input"));

    let report = validate_graph(&document);
    assert!(report.has_code(GraphDiagnosticCode::EmptyNodeId));
    assert!(report.has_code(GraphDiagnosticCode::EmptyEdgeId));

    let node_diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == GraphDiagnosticCode::EmptyNodeId)
        .unwrap();
    assert_eq!(node_diagnostic.node_id, Some(NodeId::from("")));
    assert!(node_diagnostic.message.contains("不能为空"));
    let edge_diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == GraphDiagnosticCode::EmptyEdgeId)
        .unwrap();
    assert_eq!(edge_diagnostic.edge_id, Some(EdgeId::from("")));
    assert!(edge_diagnostic.message.contains("不能为空"));
}
