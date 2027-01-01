mod common;

use just_flow_core::*;
use serde_json::json;

fn node_ids(nodes: &[FlowNode]) -> Vec<&str> {
    nodes.iter().map(|node| node.id.as_str()).collect()
}

fn edge_ids(edges: &[EffectiveEdge]) -> Vec<&str> {
    edges.iter().map(|edge| edge.id.as_str()).collect()
}

#[test]
fn relay_bypass_reconnects_upstream_to_downstream() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::agent("role", "角色", "conv-role"),
        common::relay("relay", "中转").with_enabled(false),
    ];
    document.edges = vec![
        common::link("e1", "leader", "output", "relay", "input"),
        common::link("e2", "relay", "output", "role", "input"),
    ];
    document.set_leader("leader");

    let effective = effective_graph(&document);
    assert_eq!(node_ids(&effective.nodes), vec!["leader", "role"]);
    assert_eq!(effective.edges.len(), 1);
    let edge = &effective.edges[0];
    assert_eq!(edge.id, EdgeId::from("bypass:e1"));
    assert_eq!(edge.from, PortRef::new("leader", "output"));
    assert_eq!(edge.to, PortRef::new("role", "input"));
    assert_eq!(edge.bypassed_through, vec![NodeId::from("relay")]);
    assert_eq!(edge.original_edge_ids, vec![EdgeId::from("e1"), EdgeId::from("e2")]);
    assert!(edge.is_bypassed());
    assert_eq!(effective.bypassed_nodes.len(), 1);
    assert_eq!(effective.bypassed_nodes[0].node_id, NodeId::from("relay"));
    assert_eq!(effective.bypassed_nodes[0].node_name, "中转");
    assert!(effective.blocked_nodes.is_empty());
    assert!(effective.removed_edge_ids.is_empty());

    let relay_id = NodeId::from("relay");
    assert!(effective.is_bypassed(&relay_id));
    assert!(!effective.is_blocked(&relay_id));
    assert!(effective.bypassed_node(&relay_id).is_some());
    assert!(effective.blocked_node(&relay_id).is_none());
    let role_id = NodeId::from("role");
    assert_eq!(effective.incoming_edges(&role_id).len(), 1);
    assert_eq!(effective.outgoing_edges(&NodeId::from("leader")).len(), 1);
    assert_eq!(effective.node(&role_id).unwrap().name, "角色");
    assert!(effective.edge(&EdgeId::from("bypass:e1")).is_some());

    let with_types = effective_graph_with_types(&document, &NodeTypeRegistry::builtin());
    assert_eq!(with_types, effective);
}

#[test]
fn chain_of_disabled_relays_collapses_to_one_effective_edge() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::relay("r1", "中转1").with_enabled(false),
        common::relay("r2", "中转2").with_enabled(false),
        common::agent("role", "角色", "conv-role"),
    ];
    document.edges = vec![
        common::link("e1", "leader", "output", "r1", "input"),
        common::link("e2", "r1", "output", "r2", "input"),
        common::link("e3", "r2", "output", "role", "input"),
    ];
    let effective = effective_graph(&document);
    assert_eq!(effective.edges.len(), 1);
    let edge = &effective.edges[0];
    assert_eq!(edge.id, EdgeId::from("bypass:e1"));
    assert_eq!(edge.from, PortRef::new("leader", "output"));
    assert_eq!(edge.to, PortRef::new("role", "input"));
    assert_eq!(edge.bypassed_through, vec![NodeId::from("r1"), NodeId::from("r2")]);
    assert_eq!(edge.original_edge_ids, vec![EdgeId::from("e1"), EdgeId::from("e2"), EdgeId::from("e3")]);
    let bypassed: Vec<&str> = effective.bypassed_nodes.iter().map(|node| node.node_id.as_str()).collect();
    assert_eq!(bypassed, vec!["r1", "r2"]);
    assert!(effective.blocked_nodes.is_empty());
    assert!(effective.removed_edge_ids.is_empty());
}

#[test]
fn disabled_non_bypassable_node_is_removed_with_its_edges() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::merge("merge", "汇合").with_enabled(false),
        common::agent("role", "角色", "conv-role"),
    ];
    document.edges = vec![
        common::link("e1", "leader", "output", "merge", "input"),
        common::link("e2", "merge", "output", "role", "input"),
    ];

    let effective = effective_graph(&document);
    assert_eq!(node_ids(&effective.nodes), vec!["leader", "role"]);
    assert!(effective.edges.is_empty());
    assert!(effective.bypassed_nodes.is_empty());
    assert_eq!(effective.blocked_nodes.len(), 1);
    let blocked = &effective.blocked_nodes[0];
    assert_eq!(blocked.node_id, NodeId::from("merge"));
    assert_eq!(blocked.reason, BlockedReason::NotBypassable);
    assert!(!blocked.reason.label_zh().is_empty());
    assert_eq!(effective.removed_edge_ids, vec![EdgeId::from("e1"), EdgeId::from("e2")]);
    let merge_id = NodeId::from("merge");
    assert!(effective.is_blocked(&merge_id));
    assert_eq!(effective.blocked_node(&merge_id).unwrap().reason, BlockedReason::NotBypassable);
}

#[test]
fn disabled_relay_with_multiple_inputs_is_blocked_not_bypassed() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::agent("role", "角色", "conv-role"),
        common::relay("relay", "中转").with_enabled(false),
    ];
    document.edges = vec![
        common::link("e1", "leader", "output", "relay", "input"),
        common::link("e2", "role", "output", "relay", "input"),
        common::link("e3", "relay", "output", "role", "input"),
    ];

    let effective = effective_graph(&document);
    assert!(effective.edges.is_empty());
    assert!(effective.bypassed_nodes.is_empty());
    assert_eq!(effective.blocked_nodes.len(), 1);
    assert_eq!(effective.blocked_nodes[0].reason, BlockedReason::NotSingleInSingleOut);
    assert_eq!(effective.removed_edge_ids.len(), 3);
}

#[test]
fn disabled_relay_with_incompatible_upstream_types_is_blocked() {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::loader("loader", "资料", LoaderConfig::prompt("背景")),
        common::relay("relay", "中转").with_enabled(false),
        common::agent("role", "角色", "conv-role"),
    ];
    document.edges = vec![
        common::link("e1", "loader", "context", "relay", "input"),
        common::link("e2", "relay", "output", "role", "input"),
    ];

    let effective = effective_graph(&document);
    assert_eq!(node_ids(&effective.nodes), vec!["loader", "role"]);
    assert!(effective.edges.is_empty());
    assert!(effective.bypassed_nodes.is_empty());
    assert_eq!(effective.blocked_nodes.len(), 1);
    assert_eq!(effective.blocked_nodes[0].node_id, NodeId::from("relay"));
    assert_eq!(effective.blocked_nodes[0].reason, BlockedReason::PortsIncompatible);
    assert_eq!(effective.removed_edge_ids.len(), 2);
}

#[test]
fn custom_plugin_bypassable_node_uses_registry_descriptor() {
    let mut registry = NodeTypeRegistry::builtin();
    let descriptor = NodeTypeDescriptor {
        type_id: NodeTypeId::from("demo.passthrough"),
        name: "透传插件".to_string(),
        description: "测试旁路插件".to_string(),
        category: NodeCategory::Plugin,
        inputs: vec![PortDescriptor::new("input", PortDataType::Flow)],
        outputs: vec![PortDescriptor::new("output", PortDataType::Flow)],
        params_schema: json!({"type": "object"}),
        bypassable: true,
    };
    registry.register(descriptor).unwrap();

    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("leader", "首领", "conv-leader"),
        common::agent("role", "角色", "conv-role"),
        common::plugin("p", "透传插件", "demo.passthrough", json!({})).with_enabled(false),
    ];
    document.edges = vec![
        common::link("e1", "leader", "output", "p", "input"),
        common::link("e2", "p", "output", "role", "input"),
    ];

    let with_types = effective_graph_with_types(&document, &registry);
    assert_eq!(edge_ids(&with_types.edges), vec!["bypass:e1"]);
    assert_eq!(with_types.edges[0].to, PortRef::new("role", "input"));
    assert_eq!(with_types.bypassed_nodes.len(), 1);
    assert_eq!(with_types.bypassed_nodes[0].node_id, NodeId::from("p"));
    assert!(with_types.blocked_nodes.is_empty());

    let without_types = effective_graph(&document);
    assert!(without_types.edges.is_empty());
    assert!(without_types.bypassed_nodes.is_empty());
    assert_eq!(without_types.blocked_nodes.len(), 1);
    assert_eq!(without_types.blocked_nodes[0].reason, BlockedReason::NotBypassable);
}

#[test]
fn enabled_nodes_and_edges_are_preserved_in_order() {
    let document = common::valid_cycle_graph();
    let effective = effective_graph(&document);
    assert_eq!(effective.nodes.len(), document.nodes.len());
    assert_eq!(effective.edges.len(), document.edges.len());
    assert!(effective.bypassed_nodes.is_empty());
    assert!(effective.blocked_nodes.is_empty());
    assert!(effective.removed_edge_ids.is_empty());
    for (effective_edge, original) in effective.edges.iter().zip(&document.edges) {
        assert_eq!(effective_edge.id, original.id);
        assert_eq!(effective_edge.from, original.from);
        assert_eq!(effective_edge.to, original.to);
        assert!(effective_edge.bypassed_through.is_empty());
        assert_eq!(effective_edge.original_edge_ids, vec![original.id.clone()]);
        assert!(!effective_edge.is_bypassed());
    }
}

fn typed_endpoint_descriptor(
    type_id: &str,
    name: &str,
    inputs: Vec<PortDescriptor>,
    outputs: Vec<PortDescriptor>,
) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        type_id: NodeTypeId::from(type_id),
        name: name.to_string(),
        description: "类型测试插件".to_string(),
        category: NodeCategory::Plugin,
        inputs,
        outputs,
        params_schema: json!({"type": "object"}),
        bypassable: false,
    }
}

fn typed_relay_chain_graph(
    source_type: PortDataType,
    target_type: PortDataType,
    relay_count: usize,
) -> (WorkflowDocument, NodeTypeRegistry) {
    let mut registry = NodeTypeRegistry::builtin();
    registry
        .register(typed_endpoint_descriptor(
            "demo.source",
            "类型源",
            vec![],
            vec![PortDescriptor::new("output", source_type)],
        ))
        .unwrap();
    registry
        .register(typed_endpoint_descriptor(
            "demo.sink",
            "类型汇",
            vec![PortDescriptor::new("input", target_type)],
            vec![],
        ))
        .unwrap();

    let mut document = WorkflowDocument::new();
    document.push_node(common::plugin("source", "源", "demo.source", json!({})));
    let mut previous_node = "source".to_string();
    let mut previous_port = "output".to_string();
    for index in 1..=relay_count {
        let relay_id = format!("r{index}");
        document.push_node(common::relay(&relay_id, &format!("中转{index}")).with_enabled(false));
        document.push_edge(common::link(
            &format!("e{index}a"),
            &previous_node,
            &previous_port,
            &relay_id,
            "input",
        ));
        previous_node = relay_id;
        previous_port = "output".to_string();
    }
    document.push_node(common::plugin("sink", "目标", "demo.sink", json!({})));
    document.push_edge(common::link(
        &format!("e{relay_count}b"),
        &previous_node,
        &previous_port,
        "sink",
        "input",
    ));
    (document, registry)
}

#[test]
fn bypass_requires_final_source_to_target_type_compatibility() {
    for (source_type, target_type) in [
        (PortDataType::Text, PortDataType::Batch),
        (PortDataType::Batch, PortDataType::Text),
        (PortDataType::Text, PortDataType::Json),
    ] {
        let (document, registry) = typed_relay_chain_graph(source_type, target_type, 2);
        let effective = effective_graph_with_types(&document, &registry);
        assert!(
            effective.edges.is_empty(),
            "{source_type:?}->{target_type:?} must not bypass: {:?}",
            effective.edges
        );
        assert!(effective.bypassed_nodes.is_empty());
        assert_eq!(effective.blocked_nodes.len(), 2);
        assert!(
            effective.blocked_nodes.iter().all(|blocked| blocked.reason == BlockedReason::PortsIncompatible)
        );
        assert_eq!(effective.removed_edge_ids.len(), 3);

        // 单 relay 也一样
        let (document, registry) = typed_relay_chain_graph(source_type, target_type, 1);
        let effective = effective_graph_with_types(&document, &registry);
        assert!(effective.edges.is_empty());
        assert!(effective.bypassed_nodes.is_empty());
        assert_eq!(effective.blocked_nodes.len(), 1);
        assert_eq!(effective.blocked_nodes[0].node_id, NodeId::from("r1"));
        assert_eq!(effective.blocked_nodes[0].reason, BlockedReason::PortsIncompatible);
        assert_eq!(effective.removed_edge_ids.len(), 2);
    }

    // Flow 与 Batch 兼容：两段 relay 链应成功旁路成一条 source -> sink 边
    let (document, registry) = typed_relay_chain_graph(PortDataType::Flow, PortDataType::Batch, 2);
    let effective = effective_graph_with_types(&document, &registry);
    assert_eq!(effective.edges.len(), 1);
    let edge = &effective.edges[0];
    assert_eq!(edge.id, EdgeId::from("bypass:e1a"));
    assert_eq!(edge.from, PortRef::new("source", "output"));
    assert_eq!(edge.to, PortRef::new("sink", "input"));
    assert_eq!(edge.bypassed_through, vec![NodeId::from("r1"), NodeId::from("r2")]);
    assert_eq!(edge.original_edge_ids.len(), 3);
    assert!(effective.blocked_nodes.is_empty());
    assert_eq!(effective.bypassed_nodes.len(), 2);
    assert!(effective.removed_edge_ids.is_empty());
}

#[test]
fn bypass_requires_node_input_and_output_types_compatible() {
    let mut registry = NodeTypeRegistry::builtin();
    registry
        .register(NodeTypeDescriptor {
            type_id: NodeTypeId::from("demo.text-json"),
            name: "错配插件".to_string(),
            description: "输入输出类型不兼容的旁路插件".to_string(),
            category: NodeCategory::Plugin,
            inputs: vec![PortDescriptor::new("input", PortDataType::Text)],
            outputs: vec![PortDescriptor::new("output", PortDataType::Json)],
            params_schema: json!({"type": "object"}),
            bypassable: true,
        })
        .unwrap();

    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        common::agent("source", "源", "conv-source"),
        common::plugin("mismatch", "错配", "demo.text-json", json!({})).with_enabled(false),
        common::agent("target", "目标", "conv-target"),
    ];
    document.edges = vec![
        common::link("e1", "source", "output", "mismatch", "input"),
        common::link("e2", "mismatch", "output", "target", "input"),
    ];

    let effective = effective_graph_with_types(&document, &registry);
    assert!(effective.edges.is_empty());
    assert!(effective.bypassed_nodes.is_empty());
    assert_eq!(effective.blocked_nodes.len(), 1);
    assert_eq!(effective.blocked_nodes[0].node_id, NodeId::from("mismatch"));
    assert_eq!(effective.blocked_nodes[0].reason, BlockedReason::PortsIncompatible);
    assert_eq!(effective.removed_edge_ids.len(), 2);
}
