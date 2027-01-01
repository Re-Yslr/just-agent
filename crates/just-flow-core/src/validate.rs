//! 图文档校验：返回可定位到 node/edge 的结构化诊断，不 panic、不静默修正坏图。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::graph::{FlowNode, NodeKind, SCHEMA_VERSION, WorkflowDocument};
use crate::ids::{EdgeId, NodeId};
use crate::port_desc::{NodePorts, NodeTypeRegistry, PORT_CONTEXT, PortDataType, is_builtin_type_id};
use crate::schema::validate_params;

/// 图校验诊断的稳定代码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphDiagnosticCode {
    UnsupportedSchemaVersion,
    DuplicateNodeId,
    EmptyNodeId,
    EmptyNodeName,
    DuplicateNodeName,
    LeaderMissing,
    LeaderNotFound,
    LeaderNotAgent,
    LeaderDisabled,
    AgentConversationMissing,
    AgentConversationDuplicate,
    LoaderConfigInvalid,
    DispatchNoTargets,
    DispatchTargetDuplicate,
    DispatchTargetNotFound,
    DispatchTargetNotAgent,
    JudgeConditionEmpty,
    PluginTypeMissing,
    UnknownNodeType,
    PluginParamsInvalid,
    DuplicateEdgeId,
    EmptyEdgeId,
    DuplicateEdge,
    EdgeSourceNodeMissing,
    EdgeTargetNodeMissing,
    EdgeSourcePortMissing,
    EdgeTargetPortMissing,
    DanglingDynamicPort,
    IncompatiblePortTypes,
    ContextRequiresLoader,
    UniquePortViolation,
}

impl GraphDiagnosticCode {
    /// 稳定字符串名（与 serde 的 snake_case 一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedSchemaVersion => "unsupported_schema_version",
            Self::DuplicateNodeId => "duplicate_node_id",
            Self::EmptyNodeId => "empty_node_id",
            Self::EmptyNodeName => "empty_node_name",
            Self::DuplicateNodeName => "duplicate_node_name",
            Self::LeaderMissing => "leader_missing",
            Self::LeaderNotFound => "leader_not_found",
            Self::LeaderNotAgent => "leader_not_agent",
            Self::LeaderDisabled => "leader_disabled",
            Self::AgentConversationMissing => "agent_conversation_missing",
            Self::AgentConversationDuplicate => "agent_conversation_duplicate",
            Self::LoaderConfigInvalid => "loader_config_invalid",
            Self::DispatchNoTargets => "dispatch_no_targets",
            Self::DispatchTargetDuplicate => "dispatch_target_duplicate",
            Self::DispatchTargetNotFound => "dispatch_target_not_found",
            Self::DispatchTargetNotAgent => "dispatch_target_not_agent",
            Self::JudgeConditionEmpty => "judge_condition_empty",
            Self::PluginTypeMissing => "plugin_type_missing",
            Self::UnknownNodeType => "unknown_node_type",
            Self::PluginParamsInvalid => "plugin_params_invalid",
            Self::DuplicateEdgeId => "duplicate_edge_id",
            Self::EmptyEdgeId => "empty_edge_id",
            Self::DuplicateEdge => "duplicate_edge",
            Self::EdgeSourceNodeMissing => "edge_source_node_missing",
            Self::EdgeTargetNodeMissing => "edge_target_node_missing",
            Self::EdgeSourcePortMissing => "edge_source_port_missing",
            Self::EdgeTargetPortMissing => "edge_target_port_missing",
            Self::DanglingDynamicPort => "dangling_dynamic_port",
            Self::IncompatiblePortTypes => "incompatible_port_types",
            Self::ContextRequiresLoader => "context_requires_loader",
            Self::UniquePortViolation => "unique_port_violation",
        }
    }
}

/// 一条图诊断：code + 中文说明 + 可选的 node_id / edge_id 定位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDiagnostic {
    pub code: GraphDiagnosticCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<EdgeId>,
}

impl GraphDiagnostic {
    /// 全图级诊断。
    pub fn global(code: GraphDiagnosticCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), node_id: None, edge_id: None }
    }

    /// 定位到节点的诊断。
    pub fn at_node(
        code: GraphDiagnosticCode,
        node_id: impl Into<NodeId>,
        message: impl Into<String>,
    ) -> Self {
        Self { code, message: message.into(), node_id: Some(node_id.into()), edge_id: None }
    }

    /// 定位到边的诊断。
    pub fn at_edge(
        code: GraphDiagnosticCode,
        edge_id: impl Into<EdgeId>,
        message: impl Into<String>,
    ) -> Self {
        Self { code, message: message.into(), node_id: None, edge_id: Some(edge_id.into()) }
    }
}

/// 校验结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub diagnostics: Vec<GraphDiagnostic>,
}

impl ValidationReport {
    /// 没有诊断即有效。
    pub fn is_valid(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// 诊断列表。
    pub fn diagnostics(&self) -> &[GraphDiagnostic] {
        &self.diagnostics
    }

    /// 取出诊断列表。
    pub fn into_diagnostics(self) -> Vec<GraphDiagnostic> {
        self.diagnostics
    }

    /// 是否包含某个代码。
    pub fn has_code(&self, code: GraphDiagnosticCode) -> bool {
        self.diagnostics.iter().any(|diagnostic| diagnostic.code == code)
    }
}

/// 用内置节点描述校验图（插件节点的端口检查需用 [`validate_graph_with_types`] 提供注册表）。
///
/// 允许环；不检查插件节点未知的端口（因为没有描述），但仍检查端点存在、id、名称、
/// 首领、Dispatch 目标与内置节点的端口/类型/唯一性。
pub fn validate_graph(graph: &WorkflowDocument) -> ValidationReport {
    validate_graph_impl(graph, &NodeTypeRegistry::builtin(), false)
}

/// 带节点类型注册表的完整校验：可校验插件节点的端口、类型、参数 Schema。
pub fn validate_graph_with_types(graph: &WorkflowDocument, types: &NodeTypeRegistry) -> ValidationReport {
    validate_graph_impl(graph, types, true)
}

fn validate_graph_impl(
    graph: &WorkflowDocument,
    types: &NodeTypeRegistry,
    strict_plugin_types: bool,
) -> ValidationReport {
    let mut report = ValidationReport::default();

    if graph.schema_version != SCHEMA_VERSION {
        report.diagnostics.push(GraphDiagnostic::global(
            GraphDiagnosticCode::UnsupportedSchemaVersion,
            format!("不支持的图文档 schema_version={}（当前支持 {SCHEMA_VERSION}）", graph.schema_version),
        ));
    }

    // 节点索引（重复 id 保留第一个，并报诊断）
    let mut node_by_id: HashMap<NodeId, &FlowNode> = HashMap::new();
    for node in &graph.nodes {
        if node.id.as_str().trim().is_empty() {
            report.diagnostics.push(GraphDiagnostic::at_node(
                GraphDiagnosticCode::EmptyNodeId,
                node.id.clone(),
                "节点 id 不能为空",
            ));
        }
        if node_by_id.contains_key(&node.id) {
            report.diagnostics.push(GraphDiagnostic::at_node(
                GraphDiagnosticCode::DuplicateNodeId,
                node.id.clone(),
                format!("节点 id `{}` 重复", node.id),
            ));
        } else {
            node_by_id.insert(node.id.clone(), node);
        }
    }

    // 名称、类型配置、对话绑定
    let mut nodes_by_name: HashMap<String, &FlowNode> = HashMap::new();
    for node in &graph.nodes {
        nodes_by_name.entry(node.name.clone()).or_insert(node);
    }
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut seen_conversations: HashMap<String, NodeId> = HashMap::new();
    let mut ports_by_node: HashMap<NodeId, Option<NodePorts>> = HashMap::new();

    for node in &graph.nodes {
        let trimmed_name = node.name.trim().to_string();
        if trimmed_name.is_empty() {
            report.diagnostics.push(GraphDiagnostic::at_node(
                GraphDiagnosticCode::EmptyNodeName,
                node.id.clone(),
                format!("节点 `{}` 的名称不能为空", node.id),
            ));
        } else {
            if !seen_names.insert(trimmed_name.clone()) {
                report.diagnostics.push(GraphDiagnostic::at_node(
                    GraphDiagnosticCode::DuplicateNodeName,
                    node.id.clone(),
                    format!("节点名称 `{}` 在地图内重复", node.name),
                ));
            }
        }

        match &node.kind {
            NodeKind::Agent { conversation_id } => {
                let conversation = conversation_id.as_str().to_string();
                if conversation.trim().is_empty() {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::AgentConversationMissing,
                        node.id.clone(),
                        format!("Agent 节点 `{}` 必须绑定 conversation_id", node.name),
                    ));
                } else if let Some(first_node) = seen_conversations.get(&conversation) {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::AgentConversationDuplicate,
                        node.id.clone(),
                        format!(
                            "对话 `{conversation}` 同时绑定到节点 `{first_node}` 与 `{}`（必须一对一）",
                            node.id
                        ),
                    ));
                } else {
                    seen_conversations.insert(conversation, node.id.clone());
                }
            }
            NodeKind::Loader { config } => {
                let invalid = match config {
                    crate::graph::LoaderConfig::Prompt { text } => text.trim().is_empty(),
                    crate::graph::LoaderConfig::File { path } => path.trim().is_empty(),
                    crate::graph::LoaderConfig::Skill { skill_id } => skill_id.trim().is_empty(),
                    crate::graph::LoaderConfig::Mcp { mcp_id } => mcp_id.trim().is_empty(),
                };
                if invalid {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::LoaderConfigInvalid,
                        node.id.clone(),
                        format!(
                            "Loader 节点 `{}` 的 {} 配置不能为空",
                            node.name,
                            config.loader_type().label_zh()
                        ),
                    ));
                }
            }
            NodeKind::Relay | NodeKind::Merge => {}
            NodeKind::Dispatch { targets } => {
                if targets.is_empty() {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::DispatchNoTargets,
                        node.id.clone(),
                        format!("分发节点 `{}` 至少需要一个目标 Agent", node.name),
                    ));
                }
                let mut seen_targets: HashSet<&str> = HashSet::new();
                for target in targets {
                    if !seen_targets.insert(target.as_str()) {
                        report.diagnostics.push(GraphDiagnostic::at_node(
                            GraphDiagnosticCode::DispatchTargetDuplicate,
                            node.id.clone(),
                            format!("分发节点 `{}` 的目标 `{target}` 重复", node.name),
                        ));
                        continue;
                    }
                    match nodes_by_name.get(target) {
                        None => report.diagnostics.push(GraphDiagnostic::at_node(
                            GraphDiagnosticCode::DispatchTargetNotFound,
                            node.id.clone(),
                            format!("分发节点 `{}` 的目标 `{target}` 不存在于地图", node.name),
                        )),
                        Some(target_node) => {
                            if !target_node.kind.is_agent() {
                                report.diagnostics.push(GraphDiagnostic::at_node(
                                    GraphDiagnosticCode::DispatchTargetNotAgent,
                                    node.id.clone(),
                                    format!("分发节点 `{}` 的目标 `{target}` 不是 Agent 节点", node.name),
                                ));
                            }
                        }
                    }
                }
            }
            NodeKind::Judge { condition, .. } => {
                if condition.trim().is_empty() {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::JudgeConditionEmpty,
                        node.id.clone(),
                        format!("判断节点 `{}` 的条件不能为空", node.name),
                    ));
                }
            }
            NodeKind::Plugin { type_id, params } => {
                if type_id.as_str().trim().is_empty() {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::PluginTypeMissing,
                        node.id.clone(),
                        format!("插件节点 `{}` 缺少 type_id", node.name),
                    ));
                } else if is_builtin_type_id(type_id.as_str()) {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::UnknownNodeType,
                        node.id.clone(),
                        format!("插件节点 `{}` 不能使用内置类型名 `{type_id}`", node.name),
                    ));
                } else if let Some(descriptor) = types.get(type_id)
                    && let Err(errors) = validate_params(&descriptor.params_schema, params)
                {
                    for error in errors {
                        report.diagnostics.push(GraphDiagnostic::at_node(
                            GraphDiagnosticCode::PluginParamsInvalid,
                            node.id.clone(),
                            format!("插件节点 `{}` 参数无效：{}", node.name, error.message),
                        ));
                    }
                }
            }
        }

        // 解析实际端口；未知插件类型在严格模式报 UnknownNodeType，否则宽松跳过端口检查。
        let type_id = node.kind.type_id();
        let reserved_builtin_as_plugin =
            matches!(node.kind, NodeKind::Plugin { .. }) && is_builtin_type_id(type_id.as_str());
        let descriptor = if reserved_builtin_as_plugin { None } else { types.get(&type_id) };
        let resolved = match descriptor {
            Some(_) => types.ports_for_node(node).ok(),
            None => {
                if strict_plugin_types
                    && matches!(node.kind, NodeKind::Plugin { .. })
                    && !type_id.as_str().trim().is_empty()
                    && !reserved_builtin_as_plugin
                {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::UnknownNodeType,
                        node.id.clone(),
                        format!("插件节点 `{}` 的类型 `{type_id}` 未注册", node.name),
                    ));
                }
                None
            }
        };
        ports_by_node.insert(node.id.clone(), resolved);
    }

    // 首领
    match &graph.leader_node_id {
        None => report.diagnostics.push(GraphDiagnostic::global(
            GraphDiagnosticCode::LeaderMissing,
            "地图必须指定唯一的首领节点 leader_node_id",
        )),
        Some(leader_id) => match node_by_id.get(leader_id) {
            None => report.diagnostics.push(GraphDiagnostic::at_node(
                GraphDiagnosticCode::LeaderNotFound,
                leader_id.clone(),
                format!("首领节点 `{leader_id}` 不存在"),
            )),
            Some(leader) => {
                if !leader.kind.is_agent() {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::LeaderNotAgent,
                        leader_id.clone(),
                        format!("首领节点 `{}` 不是 Agent", leader.name),
                    ));
                } else if !leader.enabled {
                    report.diagnostics.push(GraphDiagnostic::at_node(
                        GraphDiagnosticCode::LeaderDisabled,
                        leader_id.clone(),
                        format!("首领节点 `{}` 已被屏蔽，首领必须是启用的 Agent", leader.name),
                    ));
                }
            }
        },
    }

    // 边
    let mut seen_edge_ids: HashSet<EdgeId> = HashSet::new();
    let mut seen_connections: HashSet<(NodeId, String, NodeId, String)> = HashSet::new();
    let mut source_counts: HashMap<(NodeId, String), usize> = HashMap::new();
    let mut target_counts: HashMap<(NodeId, String), usize> = HashMap::new();

    for edge in &graph.edges {
        if edge.id.as_str().trim().is_empty() {
            report.diagnostics.push(GraphDiagnostic::at_edge(
                GraphDiagnosticCode::EmptyEdgeId,
                edge.id.clone(),
                "边 id 不能为空",
            ));
        }
        if !seen_edge_ids.insert(edge.id.clone()) {
            report.diagnostics.push(GraphDiagnostic::at_edge(
                GraphDiagnosticCode::DuplicateEdgeId,
                edge.id.clone(),
                format!("边 id `{}` 重复", edge.id),
            ));
        }
        let connection = (
            edge.from.node_id.clone(),
            edge.from.port.clone(),
            edge.to.node_id.clone(),
            edge.to.port.clone(),
        );
        if !seen_connections.insert(connection) {
            report.diagnostics.push(GraphDiagnostic::at_edge(
                GraphDiagnosticCode::DuplicateEdge,
                edge.id.clone(),
                format!(
                    "重复的边：{}:{} → {}:{}",
                    edge.from.node_id, edge.from.port, edge.to.node_id, edge.to.port
                ),
            ));
        }

        let source_node = node_by_id.get(&edge.from.node_id).copied();
        let target_node = node_by_id.get(&edge.to.node_id).copied();
        if source_node.is_none() {
            report.diagnostics.push(GraphDiagnostic::at_edge(
                GraphDiagnosticCode::EdgeSourceNodeMissing,
                edge.id.clone(),
                format!("边 `{}` 的源节点 `{}` 不存在", edge.id, edge.from.node_id),
            ));
        }
        if target_node.is_none() {
            report.diagnostics.push(GraphDiagnostic::at_edge(
                GraphDiagnosticCode::EdgeTargetNodeMissing,
                edge.id.clone(),
                format!("边 `{}` 的目标节点 `{}` 不存在", edge.id, edge.to.node_id),
            ));
        }
        let (Some(source_node), Some(target_node)) = (source_node, target_node) else {
            continue;
        };

        let source_ports = ports_by_node.get(&edge.from.node_id).and_then(Option::as_ref);
        let target_ports = ports_by_node.get(&edge.to.node_id).and_then(Option::as_ref);
        let mut output_port = None;
        let mut input_port = None;

        if let Some(ports) = source_ports {
            match ports.output(&edge.from.port) {
                Some(port) => output_port = Some(port),
                None => {
                    if matches!(source_node.kind, NodeKind::Dispatch { .. }) {
                        report.diagnostics.push(GraphDiagnostic::at_edge(
                            GraphDiagnosticCode::DanglingDynamicPort,
                            edge.id.clone(),
                            format!(
                                "边 `{}` 引用了分发节点 `{}` 已不存在的动态输出口 `{}`",
                                edge.id, source_node.name, edge.from.port
                            ),
                        ));
                    } else {
                        report.diagnostics.push(GraphDiagnostic::at_edge(
                            GraphDiagnosticCode::EdgeSourcePortMissing,
                            edge.id.clone(),
                            format!(
                                "边 `{}` 的源节点 `{}` 不存在输出口 `{}`",
                                edge.id, source_node.name, edge.from.port
                            ),
                        ));
                    }
                }
            }
        }
        if let Some(ports) = target_ports {
            match ports.input(&edge.to.port) {
                Some(port) => input_port = Some(port),
                None => report.diagnostics.push(GraphDiagnostic::at_edge(
                    GraphDiagnosticCode::EdgeTargetPortMissing,
                    edge.id.clone(),
                    format!(
                        "边 `{}` 的目标节点 `{}` 不存在输入口 `{}`",
                        edge.id, target_node.name, edge.to.port
                    ),
                )),
            }
        }

        if let (Some(output), Some(input)) = (output_port, input_port) {
            if !output.data_type.is_compatible_with(input.data_type) {
                report.diagnostics.push(GraphDiagnostic::at_edge(
                    GraphDiagnosticCode::IncompatiblePortTypes,
                    edge.id.clone(),
                    format!(
                        "边 `{}` 端口类型不兼容：{}（{}）→ {}（{}）",
                        edge.id,
                        edge.from.port,
                        output.data_type.label_zh(),
                        edge.to.port,
                        input.data_type.label_zh()
                    ),
                ));
            }
            if matches!(target_node.kind, NodeKind::Agent { .. })
                && edge.to.port == PORT_CONTEXT
                && !matches!(source_node.kind, NodeKind::Loader { .. })
            {
                report.diagnostics.push(GraphDiagnostic::at_edge(
                    GraphDiagnosticCode::ContextRequiresLoader,
                    edge.id.clone(),
                    format!(
                        "边 `{}` 连到 Agent 的 context 口，但源节点 `{}` 不是 Loader",
                        edge.id, source_node.name
                    ),
                ));
            }

            let source_key = (edge.from.node_id.clone(), edge.from.port.clone());
            let source_uses = source_counts.entry(source_key).or_insert(0);
            *source_uses += 1;
            if !output.multi && *source_uses > 1 {
                report.diagnostics.push(GraphDiagnostic::at_edge(
                    GraphDiagnosticCode::UniquePortViolation,
                    edge.id.clone(),
                    format!(
                        "唯一输出口 `{}:{}:{}` 只能连接一条边",
                        source_node.name, edge.from.node_id, edge.from.port
                    ),
                ));
            }
            let target_key = (edge.to.node_id.clone(), edge.to.port.clone());
            let target_uses = target_counts.entry(target_key).or_insert(0);
            *target_uses += 1;
            if !input.multi && *target_uses > 1 {
                report.diagnostics.push(GraphDiagnostic::at_edge(
                    GraphDiagnosticCode::UniquePortViolation,
                    edge.id.clone(),
                    format!(
                        "唯一输入口 `{}:{}:{}` 只能连接一条边",
                        target_node.name, edge.to.node_id, edge.to.port
                    ),
                ));
            }
        }
    }

    report
}

/// 仅校验端口类型兼容的便捷函数（UI 连线时的快速反馈）。
pub fn ports_compatible(from: PortDataType, to: PortDataType) -> bool {
    from.is_compatible_with(to)
}
