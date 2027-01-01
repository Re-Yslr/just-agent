mod common;

use just_flow_core::*;
use serde_json::json;

#[test]
fn flow_value_roundtrips_with_attachments_and_refs() {
    let value = FlowValue::text("预算 42")
        .with_json(json!({"amount": 42, "currency": "CNY"}))
        .with_attachment(AttachmentRef::new("att-1").with_name("budget.csv").with_path("docs/budget.csv"))
        .with_skill(CapabilityRef::new("skill.write").with_name("写作"))
        .with_mcp(CapabilityRef::new("mcp.search"));
    let encoded = serde_json::to_value(&value).unwrap();
    assert_eq!(encoded["text"], json!("预算 42"));
    assert_eq!(encoded["json"]["amount"], json!(42));
    assert_eq!(encoded["attachments"][0]["id"], json!("att-1"));
    assert_eq!(encoded["skill_refs"][0]["id"], json!("skill.write"));
    assert_eq!(encoded["mcp_refs"][0]["id"], json!("mcp.search"));
    let decoded: FlowValue = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, value);

    let minimal: FlowValue = serde_json::from_str(r#"{"text":"x"}"#).unwrap();
    assert_eq!(minimal, FlowValue::text("x"));
    assert!(FlowValue::default().is_empty());
}

#[test]
fn flow_signal_and_batch_roundtrip() {
    let skipped = FlowSignal::Skipped;
    assert_eq!(serde_json::to_value(&skipped).unwrap(), json!({"kind": "skipped"}));
    assert!(skipped.is_skipped());
    assert!(!skipped.is_failure());

    let value = FlowSignal::Value(FlowValue::text("hi"));
    let encoded = serde_json::to_value(&value).unwrap();
    assert_eq!(encoded["kind"], json!("value"));
    assert_eq!(encoded["text"], json!("hi"));
    let decoded: FlowSignal = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, value);
    assert_eq!(value.as_value(), Some(&FlowValue::text("hi")));
    assert!(value.as_batch().is_none());

    let batch = FlowBatch::from_entries(vec![
        FlowBatchEntry::new("n1", "节点一", "output", FlowValue::text("a")),
        FlowBatchEntry::new("n2", "节点二", "output", FlowValue::text("b")),
    ]);
    assert_eq!(batch.len(), 2);
    assert_eq!(batch.values(), vec![FlowValue::text("a"), FlowValue::text("b")]);
    let batch_signal = FlowSignal::Batch(batch);
    let encoded = serde_json::to_value(&batch_signal).unwrap();
    assert_eq!(encoded["kind"], json!("batch"));
    assert_eq!(encoded["entries"].as_array().unwrap().len(), 2);
    let decoded: FlowSignal = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, batch_signal);

    let failure = FlowFailure::new("E_DEMO", "出错").retryable();
    let encoded = serde_json::to_value(FlowSignal::Failure(failure.clone())).unwrap();
    assert_eq!(encoded["kind"], json!("failure"));
    assert_eq!(encoded["retryable"], json!(true));
    let decoded: FlowSignal = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, FlowSignal::Failure(failure));
    assert!(decoded.is_failure());
}

#[test]
fn edge_envelope_carries_source_round_sequence_and_payload() {
    let envelope =
        EdgeEnvelope::new("run-1", "leader", "output", 3, FlowSignal::Value(FlowValue::text("done")))
            .with_round_id(Some(RoundId::from("round-1")))
            .with_edge_id("e1");
    let encoded = serde_json::to_value(&envelope).unwrap();
    assert_eq!(encoded["run_id"], json!("run-1"));
    assert_eq!(encoded["round_id"], json!("round-1"));
    assert_eq!(encoded["source_node_id"], json!("leader"));
    assert_eq!(encoded["source_port"], json!("output"));
    assert_eq!(encoded["sequence"], json!(3));
    assert_eq!(encoded["edge_id"], json!("e1"));
    assert_eq!(encoded["payload"]["kind"], json!("value"));
    let decoded: EdgeEnvelope = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, envelope);

    let root = EdgeEnvelope::new("run-1", "leader", "output", 0, FlowSignal::Skipped);
    assert!(root.round_id.is_none());
    assert!(root.edge_id.is_none());
}

#[test]
fn document_roundtrips_all_node_kinds_and_loader_subtypes() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("agent", "代理", "conv-agent"),
        common::loader("l-prompt", "提示加载", LoaderConfig::prompt("背景文本")),
        common::loader("l-file", "文件加载", LoaderConfig::file("docs/spec.md")),
        common::loader("l-skill", "技能加载", LoaderConfig::skill("skill.write")),
        common::loader("l-mcp", "MCP 加载", LoaderConfig::mcp("mcp.search")),
        common::relay("relay", "中转"),
        common::dispatch("dispatch", "分发", &["代理", "角色"]),
        common::merge("merge", "汇合"),
        common::judge("judge", "判断", "结果是否完整"),
        common::plugin("plugin", "插件", "demo.unique", json!({"text": "hi"})),
    ];
    document.edges = vec![
        common::link("e1", "agent", "output", "dispatch", "input"),
        common::link("e2", "relay", "output", "merge", "input"),
    ];
    document.set_leader("agent");

    let encoded = serde_json::to_value(&document).unwrap();
    let nodes = encoded["nodes"].as_array().unwrap();
    assert_eq!(nodes[0]["kind"], json!("agent"));
    assert_eq!(nodes[0]["conversation_id"], json!("conv-agent"));
    assert_eq!(nodes[1]["kind"], json!("loader"));
    assert_eq!(nodes[1]["config"]["loader_type"], json!("prompt"));
    assert_eq!(nodes[1]["config"]["text"], json!("背景文本"));
    assert_eq!(nodes[2]["config"]["loader_type"], json!("file"));
    assert_eq!(nodes[2]["config"]["path"], json!("docs/spec.md"));
    assert_eq!(nodes[3]["config"]["loader_type"], json!("skill"));
    assert_eq!(nodes[3]["config"]["skill_id"], json!("skill.write"));
    assert_eq!(nodes[4]["config"]["loader_type"], json!("mcp"));
    assert_eq!(nodes[4]["config"]["mcp_id"], json!("mcp.search"));
    assert_eq!(nodes[5]["kind"], json!("relay"));
    assert_eq!(nodes[6]["kind"], json!("dispatch"));
    assert_eq!(nodes[6]["targets"], json!(["代理", "角色"]));
    assert_eq!(nodes[7]["kind"], json!("merge"));
    assert_eq!(nodes[8]["kind"], json!("judge"));
    assert_eq!(nodes[8]["condition"], json!("结果是否完整"));
    assert_eq!(nodes[9]["kind"], json!("plugin"));
    assert_eq!(nodes[9]["type_id"], json!("demo.unique"));
    assert_eq!(nodes[9]["params"]["text"], json!("hi"));
    assert_eq!(encoded["leader_node_id"], json!("agent"));
    assert_eq!(encoded["schema_version"], json!(SCHEMA_VERSION));

    let decoded: WorkflowDocument = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, document);

    let node: FlowNode = serde_json::from_str(r#"{"id":"n1","name":"N","kind":"relay"}"#).unwrap();
    assert!(node.enabled);
    assert_eq!(node.position, Point::default());
    let empty_doc: WorkflowDocument = serde_json::from_str("{}").unwrap();
    assert_eq!(empty_doc.schema_version, SCHEMA_VERSION);
    assert_eq!(empty_doc.revision, 0);
}

#[test]
fn builtin_descriptors_match_contract_ports() {
    let registry = NodeTypeRegistry::builtin();
    assert_eq!(registry.list().len(), 6);

    let agent_desc = registry.get_by_str(NODE_TYPE_AGENT).unwrap();
    let agent_inputs: Vec<&str> = agent_desc.inputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(agent_inputs, vec![PORT_INPUT, PORT_CONTEXT]);
    assert_eq!(agent_desc.inputs[0].data_type, PortDataType::Flow);
    assert_eq!(agent_desc.inputs[1].data_type, PortDataType::Context);
    assert!(agent_desc.inputs.iter().all(|p| p.multi));
    assert_eq!(agent_desc.outputs[0].name, PORT_OUTPUT);
    assert_eq!(agent_desc.outputs[0].data_type, PortDataType::Flow);

    let loader_desc = registry.get_by_str(NODE_TYPE_LOADER).unwrap();
    assert!(loader_desc.inputs.is_empty());
    assert_eq!(loader_desc.outputs[0].name, PORT_CONTEXT);
    assert_eq!(loader_desc.outputs[0].data_type, PortDataType::Context);

    let relay_desc = registry.get_by_str(NODE_TYPE_RELAY).unwrap();
    assert_eq!(relay_desc.inputs[0].name, PORT_INPUT);
    assert_eq!(relay_desc.outputs[0].name, PORT_OUTPUT);
    assert!(relay_desc.bypassable);

    let dispatch_desc = registry.get_by_str(NODE_TYPE_DISPATCH).unwrap();
    assert_eq!(dispatch_desc.inputs[0].name, PORT_INPUT);
    assert!(dispatch_desc.outputs.is_empty());
    let dispatch_node = common::dispatch("d", "分发", &["甲", "乙"]);
    let ports = registry.ports_for_node(&dispatch_node).unwrap();
    let output_names: Vec<&str> = ports.outputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(output_names, vec!["甲", "乙"]);
    assert!(ports.outputs.iter().all(|p| p.data_type == PortDataType::Flow && p.multi));

    let merge_desc = registry.get_by_str(NODE_TYPE_MERGE).unwrap();
    assert_eq!(merge_desc.inputs[0].data_type, PortDataType::Flow);
    assert_eq!(merge_desc.outputs[0].data_type, PortDataType::Batch);

    let judge_desc = registry.get_by_str(NODE_TYPE_JUDGE).unwrap();
    let judge_outputs: Vec<&str> = judge_desc.outputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(judge_outputs, vec![PORT_YES, PORT_NO]);

    for descriptor in registry.list() {
        assert!(descriptor.params_schema.is_object());
        assert!(!descriptor.name.is_empty());
    }
}

#[test]
fn port_descriptor_defaults_and_type_compatibility() {
    assert!(PortDescriptor::new("x", PortDataType::Flow).multi);
    assert!(!PortDescriptor::unique("x", PortDataType::Flow).multi);
    assert!(!PortDescriptor::new("x", PortDataType::Flow).with_multi(false).multi);
    assert_eq!(PortDescriptor::new("x", PortDataType::Text).with_description("说明").description, "说明");

    assert!(PortDataType::Flow.is_compatible_with(PortDataType::Text));
    assert!(PortDataType::Text.is_compatible_with(PortDataType::Flow));
    assert!(PortDataType::Flow.is_compatible_with(PortDataType::Batch));
    assert!(PortDataType::Flow.is_compatible_with(PortDataType::Json));
    assert!(PortDataType::Any.is_compatible_with(PortDataType::Context));
    assert!(PortDataType::Context.is_compatible_with(PortDataType::Context));
    assert!(!PortDataType::Context.is_compatible_with(PortDataType::Flow));
    assert!(!PortDataType::Flow.is_compatible_with(PortDataType::Context));
    assert!(!PortDataType::Text.is_compatible_with(PortDataType::Json));
}

#[test]
fn registry_accepts_plugin_descriptors_and_rejects_invalid_ones() {
    let mut registry = NodeTypeRegistry::builtin();
    let mut descriptor = common::plugin_descriptor("demo.unique", "唯一口插件");
    descriptor.inputs = vec![PortDescriptor::unique("input", PortDataType::Text)];
    descriptor.outputs = vec![PortDescriptor::unique("output", PortDataType::Text)];
    registry.register(descriptor.clone()).unwrap();
    assert_eq!(registry.get_by_str("demo.unique"), Some(&descriptor));

    let plugin_node = common::plugin("p", "插件", "demo.unique", json!({}));
    let ports = registry.ports_for_node(&plugin_node).unwrap();
    assert_eq!(ports.inputs, descriptor.inputs);
    assert_eq!(ports.outputs, descriptor.outputs);

    let duplicate = registry.register(descriptor.clone()).unwrap_err();
    assert_eq!(duplicate.code(), "conflict");
    assert!(duplicate.message().contains("已注册"));
    let reserved = registry.register(common::plugin_descriptor("agent", "保留名")).unwrap_err();
    assert_eq!(reserved.code(), "conflict");
    assert!(reserved.message().contains("内置保留名"));
    let empty_name = registry.register(common::plugin_descriptor("demo.empty-name", " ")).unwrap_err();
    assert_eq!(empty_name.code(), "invalid_input");
    assert!(empty_name.message().contains("缺少显示名"));
    let mut bad_port = common::plugin_descriptor("demo.bad-port", "坏端口");
    bad_port.inputs = vec![PortDescriptor::new("", PortDataType::Text)];
    let empty_port = registry.register(bad_port).unwrap_err();
    assert_eq!(empty_port.code(), "invalid_input");
    assert!(empty_port.message().contains("输入口名不能为空"));
    let mut duplicate_port = common::plugin_descriptor("demo.dup-port", "重复端口");
    duplicate_port.outputs =
        vec![PortDescriptor::new("out", PortDataType::Text), PortDescriptor::new("out", PortDataType::Text)];
    let duplicate_port = registry.register(duplicate_port).unwrap_err();
    assert_eq!(duplicate_port.code(), "invalid_input");
    assert!(duplicate_port.message().contains("输出口 `out` 重复"));
    let mut bad_schema = common::plugin_descriptor("demo.bad-schema", "坏 Schema");
    bad_schema.params_schema = json!("not-an-object");
    let bad_schema = registry.register(bad_schema).unwrap_err();
    assert_eq!(bad_schema.code(), "invalid_input");
    assert!(bad_schema.message().contains("参数 Schema 无效"));

    let unknown = common::plugin("p2", "未知插件", "demo.unknown", json!({}));
    let error = registry.ports_for_node(&unknown).unwrap_err();
    assert_eq!(error.code(), "not_found");
}

#[test]
fn point_viewport_and_context_contribution_defaults() {
    assert_eq!(Point::new(1.5, -2.0).x, 1.5);
    assert_eq!(Viewport::default().zoom, 1.0);
    let skill = ContextContribution::Skill {
        loader_node_id: NodeId::from("l1"),
        skill_id: "skill.write".to_string(),
    };
    assert_eq!(skill.loader_type(), LoaderType::Skill);
    assert_eq!(skill.loader_node_id(), &NodeId::from("l1"));
    let prompt =
        ContextContribution::Prompt { loader_node_id: NodeId::from("l2"), text: "背景".to_string() };
    assert_eq!(prompt.loader_type(), LoaderType::Prompt);
}
