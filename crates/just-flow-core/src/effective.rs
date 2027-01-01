//! Effective Graph：按 `enabled` 求执行图。
//!
//! - 启用的节点/边进入有效图。
//! - 被屏蔽且声明 `bypassable`、单入单出、端口类型兼容的节点（如 relay）
//!   把上游直接重连到下游，并记录在 `bypassed_nodes` / `EffectiveEdge::bypassed_through`。
//! - 无法一一对应的被屏蔽节点连同相关边移除，记录在 `blocked_nodes` /
//!   `removed_edge_ids`；它们不产生输出，也不计入下游等待。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::graph::{FlowEdge, FlowNode, NodeKind, PortRef, WorkflowDocument};
use crate::ids::{EdgeId, NodeId};
use crate::port_desc::{NodePorts, NodeTypeRegistry, PortDataType, is_builtin_type_id};

/// 被屏蔽节点无法旁路的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    /// 节点类型未注册、未声明 bypassable，或插件未知。
    NotBypassable,
    /// 不是单入单出（图上的入/出边数量或声明的端口数量不是 1 对 1）。
    NotSingleInSingleOut,
    /// 上下游端口类型不兼容，不能安全透传。
    PortsIncompatible,
}

impl BlockedReason {
    /// 中文说明。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::NotBypassable => "节点类型不支持旁路",
            Self::NotSingleInSingleOut => "不是单入单出，无法一一对应",
            Self::PortsIncompatible => "上下游端口类型不兼容",
        }
    }
}

/// 一条有效边：端点可能来自原始边，也可能跨过被旁路的节点链。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveEdge {
    /// 有效边 ID：原始边保持原 ID；穿过旁路链的边为 `bypass:<起始原始边 id>`。
    pub id: EdgeId,
    pub from: PortRef,
    pub to: PortRef,
    /// 被旁路透传的节点链（按从上游到下游顺序；原始边为空）。
    #[serde(default)]
    pub bypassed_through: Vec<NodeId>,
    /// 这条有效边吸收的原始边 ID（原始边只有一个；旁路链按顺序包含每段）。
    #[serde(default)]
    pub original_edge_ids: Vec<EdgeId>,
}

impl EffectiveEdge {
    /// 是否由旁路节点重连而来。
    pub fn is_bypassed(&self) -> bool {
        !self.bypassed_through.is_empty()
    }
}

/// 被成功旁路（上游直连下游）的禁用节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BypassedNode {
    pub node_id: NodeId,
    pub node_name: String,
}

/// 被屏蔽且无法旁路、被移出有效图的节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedNode {
    pub node_id: NodeId,
    pub node_name: String,
    pub reason: BlockedReason,
}

/// 执行用有效图 + UI 展示旁路/屏蔽所需的信息。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EffectiveGraph {
    /// 启用节点（保持文档顺序）。
    pub nodes: Vec<FlowNode>,
    /// 有效边（原始边 + 旁路重连边）。
    pub edges: Vec<EffectiveEdge>,
    /// 被成功旁路的禁用节点。
    pub bypassed_nodes: Vec<BypassedNode>,
    /// 被移除、不可旁路的禁用节点。
    pub blocked_nodes: Vec<BlockedNode>,
    /// 原始边中没有进入任何有效边的 ID（被移除的边）。
    pub removed_edge_ids: Vec<EdgeId>,
}

impl EffectiveGraph {
    /// 按 ID 查找启用的节点。
    pub fn node(&self, node_id: &NodeId) -> Option<&FlowNode> {
        self.nodes.iter().find(|node| &node.id == node_id)
    }

    /// 按 ID 查找有效边。
    pub fn edge(&self, edge_id: &EdgeId) -> Option<&EffectiveEdge> {
        self.edges.iter().find(|edge| &edge.id == edge_id)
    }

    /// 该节点是否被成功旁路。
    pub fn bypassed_node(&self, node_id: &NodeId) -> Option<&BypassedNode> {
        self.bypassed_nodes.iter().find(|node| &node.node_id == node_id)
    }

    /// 该节点是否被屏蔽移除。
    pub fn blocked_node(&self, node_id: &NodeId) -> Option<&BlockedNode> {
        self.blocked_nodes.iter().find(|node| &node.node_id == node_id)
    }

    /// 该节点是否被成功旁路。
    pub fn is_bypassed(&self, node_id: &NodeId) -> bool {
        self.bypassed_node(node_id).is_some()
    }

    /// 该节点是否被屏蔽移除。
    pub fn is_blocked(&self, node_id: &NodeId) -> bool {
        self.blocked_node(node_id).is_some()
    }

    /// 进入某节点的有效边。
    pub fn incoming_edges(&self, node_id: &NodeId) -> Vec<&EffectiveEdge> {
        self.edges.iter().filter(|edge| &edge.to.node_id == node_id).collect()
    }

    /// 离开某节点的有效边。
    pub fn outgoing_edges(&self, node_id: &NodeId) -> Vec<&EffectiveEdge> {
        self.edges.iter().filter(|edge| &edge.from.node_id == node_id).collect()
    }
}

/// 用内置节点描述求有效图（插件节点因无描述而不会被视为可旁路）。
pub fn effective_graph(graph: &WorkflowDocument) -> EffectiveGraph {
    effective_graph_with_types(graph, &NodeTypeRegistry::builtin())
}

/// 带节点类型注册表求有效图。
pub fn effective_graph_with_types(graph: &WorkflowDocument, types: &NodeTypeRegistry) -> EffectiveGraph {
    let mut node_map: HashMap<NodeId, &FlowNode> = HashMap::new();
    for node in &graph.nodes {
        node_map.entry(node.id.clone()).or_insert(node);
    }
    let nodes: Vec<FlowNode> = graph.nodes.iter().filter(|node| node.enabled).cloned().collect();

    let mut ports_by_node: HashMap<NodeId, Option<NodePorts>> = HashMap::new();
    for node in &graph.nodes {
        let reserved_builtin_as_plugin = match &node.kind {
            NodeKind::Plugin { type_id, .. } => is_builtin_type_id(type_id.as_str()),
            _ => false,
        };
        let ports = if reserved_builtin_as_plugin || types.descriptor_for_node(node).is_none() {
            None
        } else {
            types.ports_for_node(node).ok()
        };
        ports_by_node.insert(node.id.clone(), ports);
    }

    let mut incoming: HashMap<NodeId, Vec<&FlowEdge>> = HashMap::new();
    let mut outgoing: HashMap<NodeId, Vec<&FlowEdge>> = HashMap::new();
    for edge in &graph.edges {
        if node_map.contains_key(&edge.from.node_id) {
            outgoing.entry(edge.from.node_id.clone()).or_default().push(edge);
        }
        if node_map.contains_key(&edge.to.node_id) {
            incoming.entry(edge.to.node_id.clone()).or_default().push(edge);
        }
    }

    let port_type = |node_id: &NodeId, port: &str, output: bool| -> Option<PortDataType> {
        let ports = ports_by_node.get(node_id)?.as_ref()?;
        let list = if output { &ports.outputs } else { &ports.inputs };
        list.iter().find(|descriptor| descriptor.name == port).map(|descriptor| descriptor.data_type)
    };

    let mut bypassable_ids: HashSet<NodeId> = HashSet::new();
    let mut blocked_reasons: HashMap<NodeId, BlockedReason> = HashMap::new();

    for node in &graph.nodes {
        if node.enabled {
            continue;
        }
        let mut reason: Option<BlockedReason> = None;
        let reserved_builtin_as_plugin = match &node.kind {
            NodeKind::Plugin { type_id, .. } => is_builtin_type_id(type_id.as_str()),
            _ => false,
        };
        let descriptor = if reserved_builtin_as_plugin { None } else { types.descriptor_for_node(node) };

        if !descriptor.map(|descriptor| descriptor.bypassable).unwrap_or(false) {
            reason = Some(BlockedReason::NotBypassable);
        } else {
            let ports = ports_by_node.get(&node.id).and_then(|ports| ports.as_ref());
            let in_edges = incoming.get(&node.id).map(Vec::as_slice).unwrap_or(&[]);
            let out_edges = outgoing.get(&node.id).map(Vec::as_slice).unwrap_or(&[]);
            match ports {
                Some(ports)
                    if ports.inputs.len() == 1
                        && ports.outputs.len() == 1
                        && in_edges.len() == 1
                        && out_edges.len() == 1 =>
                {
                    let input_port = &ports.inputs[0];
                    let output_port = &ports.outputs[0];
                    let in_edge = in_edges[0];
                    let out_edge = out_edges[0];
                    if in_edge.to.port.as_str() != input_port.name.as_str()
                        || out_edge.from.port.as_str() != output_port.name.as_str()
                        || in_edge.from.node_id == node.id
                        || out_edge.to.node_id == node.id
                    {
                        reason = Some(BlockedReason::NotSingleInSingleOut);
                    } else {
                        let source_type = port_type(&in_edge.from.node_id, &in_edge.from.port, true);
                        let target_type = port_type(&out_edge.to.node_id, &out_edge.to.port, false);
                        let input_ok = source_type
                            .map(|data_type| data_type.is_compatible_with(input_port.data_type))
                            .unwrap_or(false);
                        let output_ok = target_type
                            .map(|data_type| output_port.data_type.is_compatible_with(data_type))
                            .unwrap_or(false);
                        let inner_ok = input_port.data_type.is_compatible_with(output_port.data_type);
                        if !(input_ok && output_ok && inner_ok) {
                            reason = Some(BlockedReason::PortsIncompatible);
                        }
                    }
                }
                _ => reason = Some(BlockedReason::NotSingleInSingleOut),
            }
        }

        if let Some(reason) = reason {
            blocked_reasons.insert(node.id.clone(), reason);
        } else {
            bypassable_ids.insert(node.id.clone());
        }
    }

    let mut effective_edges: Vec<EffectiveEdge> = Vec::new();
    for start_edge in &graph.edges {
        let Some(source_node) = node_map.get(&start_edge.from.node_id) else {
            continue;
        };
        if !source_node.enabled || !node_map.contains_key(&start_edge.to.node_id) {
            continue;
        }

        let mut current_edge = start_edge;
        let mut through: Vec<NodeId> = Vec::new();
        let mut original_edge_ids: Vec<EdgeId> = vec![start_edge.id.clone()];
        let mut visited: HashSet<NodeId> = HashSet::new();

        let final_to = loop {
            let Some(target_node) = node_map.get(&current_edge.to.node_id) else {
                break None;
            };
            if target_node.enabled {
                break Some(current_edge.to.clone());
            }
            if !bypassable_ids.contains(&target_node.id) {
                break None;
            }
            if !visited.insert(target_node.id.clone()) {
                break None;
            }
            let Some(next_edge) = outgoing.get(&target_node.id).and_then(|edges| edges.first()).copied()
            else {
                break None;
            };
            through.push(target_node.id.clone());
            original_edge_ids.push(next_edge.id.clone());
            current_edge = next_edge;
        };

        if let Some(to) = final_to {
            let bypassed_through = through;
            let can_emit = if bypassed_through.is_empty() {
                true
            } else {
                let source_type = port_type(&start_edge.from.node_id, &start_edge.from.port, true);
                let target_type = port_type(&to.node_id, &to.port, false);
                match (source_type, target_type) {
                    (Some(source_type), Some(target_type)) => source_type.is_compatible_with(target_type),
                    _ => false,
                }
            };
            if can_emit {
                let id = if bypassed_through.is_empty() {
                    start_edge.id.clone()
                } else {
                    EdgeId::new(format!("bypass:{}", start_edge.id))
                };
                effective_edges.push(EffectiveEdge {
                    id,
                    from: start_edge.from.clone(),
                    to,
                    bypassed_through,
                    original_edge_ids,
                });
            } else {
                for node_id in &bypassed_through {
                    blocked_reasons.insert(node_id.clone(), BlockedReason::PortsIncompatible);
                }
            }
        }
    }

    let used_original_edges: HashSet<EdgeId> =
        effective_edges.iter().flat_map(|edge| edge.original_edge_ids.iter().cloned()).collect();
    let removed_edge_ids: Vec<EdgeId> = graph
        .edges
        .iter()
        .filter(|edge| !used_original_edges.contains(&edge.id))
        .map(|edge| edge.id.clone())
        .collect();

    let bypassed_nodes: Vec<BypassedNode> = graph
        .nodes
        .iter()
        .filter(|node| {
            !node.enabled && !blocked_reasons.contains_key(&node.id) && bypassable_ids.contains(&node.id)
        })
        .map(|node| BypassedNode { node_id: node.id.clone(), node_name: node.name.clone() })
        .collect();
    let blocked_nodes: Vec<BlockedNode> = graph
        .nodes
        .iter()
        .filter_map(|node| {
            if node.enabled {
                return None;
            }
            blocked_reasons.get(&node.id).map(|reason| BlockedNode {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                reason: *reason,
            })
        })
        .collect();

    EffectiveGraph { nodes, edges: effective_edges, bypassed_nodes, blocked_nodes, removed_edge_ids }
}
