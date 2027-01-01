#![allow(dead_code)]

use just_flow_core::*;
use serde_json::json;

pub fn agent(id: &str, name: &str, conversation: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::agent(conversation))
}

pub fn loader(id: &str, name: &str, config: LoaderConfig) -> FlowNode {
    FlowNode::new(id, name, NodeKind::loader(config))
}

pub fn relay(id: &str, name: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::relay())
}

pub fn dispatch(id: &str, name: &str, targets: &[&str]) -> FlowNode {
    FlowNode::new(id, name, NodeKind::dispatch(targets.iter().copied()))
}

pub fn merge(id: &str, name: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::merge())
}

pub fn judge(id: &str, name: &str, condition: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::judge(condition))
}

pub fn plugin(id: &str, name: &str, type_id: &str, params: serde_json::Value) -> FlowNode {
    FlowNode::new(id, name, NodeKind::plugin(type_id, params))
}

pub fn link(id: &str, from_node: &str, from_port: &str, to_node: &str, to_port: &str) -> FlowEdge {
    FlowEdge::new(id, PortRef::new(from_node, from_port), PortRef::new(to_node, to_port))
}

pub fn valid_cycle_graph() -> WorkflowDocument {
    let mut document = WorkflowDocument::new();
    document.nodes = vec![
        agent("leader", "首领", "conv-leader"),
        agent("role1", "研究员", "conv-role-1"),
        agent("role2", "写作者", "conv-role-2"),
        dispatch("dispatch", "分发", &["研究员", "写作者"]),
        merge("merge", "汇合"),
        loader("loader", "资料", LoaderConfig::prompt("项目背景")),
    ];
    document.edges = vec![
        link("e1", "leader", "output", "dispatch", "input"),
        link("e2", "dispatch", "研究员", "role1", "input"),
        link("e3", "dispatch", "写作者", "role2", "input"),
        link("e4", "role1", "output", "merge", "input"),
        link("e5", "role2", "output", "merge", "input"),
        link("e6", "merge", "output", "leader", "input"),
        link("e7", "loader", "context", "leader", "context"),
    ];
    document.set_leader("leader");
    document
}

pub fn plugin_descriptor(type_id: &str, name: &str) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        type_id: NodeTypeId::from(type_id),
        name: name.to_string(),
        description: "测试插件节点".to_string(),
        category: NodeCategory::Plugin,
        inputs: vec![PortDescriptor::new("input", PortDataType::Text)],
        outputs: vec![PortDescriptor::new("output", PortDataType::Text)],
        params_schema: json!({ "type": "object" }),
        bypassable: false,
    }
}
