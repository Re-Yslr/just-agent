//! Public input/output types for the embeddable workflow map view.

use std::collections::BTreeMap;

use just_contracts::{ModelSpec, ThinkingLevel};
use just_flow_core::{
    ConversationId, EdgeId, FlowNode, NodeId, NodeKind, NodeRunState, NodeRunStatus, NodeTypeId,
    NodeTypeRegistry, Point, PortRef, RunStatus, WorkflowDocument,
};
use just_ui::theme::ThemeMode;

/// What is currently selected in the canvas.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FlowSelection {
    #[default]
    None,
    Node(NodeId),
    /// Marquee-selected nodes (more than one; single selections stay [`Self::Node`]).
    Nodes(Vec<NodeId>),
    Edge(EdgeId),
}

impl FlowSelection {
    pub fn node(id: impl Into<NodeId>) -> Self {
        Self::Node(id.into())
    }

    pub fn edge(id: impl Into<EdgeId>) -> Self {
        Self::Edge(id.into())
    }

    /// Normalize a node list: empty → None, one → Node, many → Nodes (deduplicated).
    pub fn nodes(ids: impl IntoIterator<Item = NodeId>) -> Self {
        let mut nodes: Vec<NodeId> = Vec::new();
        for id in ids {
            if !nodes.contains(&id) {
                nodes.push(id);
            }
        }
        match nodes.len() {
            0 => Self::None,
            1 => Self::Node(nodes.remove(0)),
            _ => Self::Nodes(nodes),
        }
    }

    pub fn contains_node(&self, node_id: &NodeId) -> bool {
        match self {
            Self::Node(id) => id == node_id,
            Self::Nodes(ids) => ids.iter().any(|id| id == node_id),
            _ => false,
        }
    }

    pub fn node_ids(&self) -> Vec<&NodeId> {
        match self {
            Self::Node(id) => vec![id],
            Self::Nodes(ids) => ids.iter().collect(),
            _ => Vec::new(),
        }
    }

    pub fn as_node(&self) -> Option<&NodeId> {
        match self {
            Self::Node(id) => Some(id),
            _ => None,
        }
    }

    pub fn as_edge(&self) -> Option<&EdgeId> {
        match self {
            Self::Edge(id) => Some(id),
            _ => None,
        }
    }
}

/// A conversation the host offers for binding to an Agent node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationOption {
    pub id: ConversationId,
    pub title: String,
}

impl ConversationOption {
    pub fn new(id: impl Into<ConversationId>, title: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into() }
    }
}

/// Host-provided in-memory session settings for one bound conversation.
///
/// This mirrors the model/thinking subset of `just-session` `SessionOptions`
/// (`models`, `selected_model`, `selected_thinking`). It is only a UI projection:
/// it is never stored in [`WorkflowDocument`] or any node configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationSettingsOption {
    pub conversation_id: ConversationId,
    /// Enabled models allowed for this workspace/conversation (host-provided order).
    pub models: Vec<ModelSpec>,
    /// Explicit local `ModelSpec.id`; `None` follows the global/pi default.
    pub selected_model: Option<String>,
    /// Explicit thinking level string (`ThinkingLevel::as_str`); `None` follows default.
    pub selected_thinking: Option<String>,
}

impl ConversationSettingsOption {
    pub fn new(conversation_id: impl Into<ConversationId>, models: Vec<ModelSpec>) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            models,
            selected_model: None,
            selected_thinking: None,
        }
    }

    pub fn with_selection(
        mut self,
        selected_model: Option<String>,
        selected_thinking: Option<String>,
    ) -> Self {
        self.selected_model = selected_model;
        self.selected_thinking = selected_thinking;
        self
    }

    /// Models marked `enabled` by the host, preserving host order.
    pub fn enabled_models(&self) -> Vec<&ModelSpec> {
        self.models.iter().filter(|model| model.enabled).collect()
    }

    /// Spec for the current explicit model selection, including a disabled entry so reasoning
    /// levels remain tied to the actual selected model.
    pub fn selected_model_spec(&self) -> Option<&ModelSpec> {
        let selected = self.selected_model.as_deref()?;
        self.models.iter().find(|model| model.id == selected)
    }

    /// Current selection label (`跟随全局默认` when explicit model is None).
    pub fn selected_model_label(&self) -> String {
        match self.selected_model.as_deref() {
            None => "跟随全局默认".to_string(),
            Some(id) => match self.models.iter().find(|model| model.id == id) {
                Some(model) => model_display_label(model),
                None => format!("未知模型（{id}）"),
            },
        }
    }

    /// Parsed explicit thinking level; unknown raw strings are ignored.
    pub fn selected_thinking_level(&self) -> Option<ThinkingLevel> {
        let raw = self.selected_thinking.as_deref()?;
        ThinkingLevel::ALL.into_iter().find(|level| level.as_str() == raw)
    }

    /// Current thinking label (`默认` when explicit thinking is None).
    pub fn selected_thinking_label(&self) -> String {
        match self.selected_thinking.as_deref() {
            None => "默认".to_string(),
            Some(raw) => ThinkingLevel::ALL
                .into_iter()
                .find(|level| level.as_str() == raw)
                .map(|level| level.label_zh().to_string())
                .unwrap_or_else(|| format!("未知档位（{raw}）")),
        }
    }
}

/// Readable model name: `ModelSpec.name` (trimmed) or upstream `model_id` when unnamed.
pub fn model_display_label(model: &ModelSpec) -> String {
    let name = model.name.trim();
    if name.is_empty() { model.model_id.clone() } else { name.to_string() }
}

/// Human-readable label for an optional model reference (judge nodes store a local model id).
pub fn model_ref_label(model_ref: Option<&str>, models: &[ModelSpec]) -> String {
    match model_ref {
        None => "跟随全局默认".to_string(),
        Some(id) => models
            .iter()
            .find(|model| model.id == id)
            .map(model_display_label)
            .unwrap_or_else(|| format!("未知模型（{id}）")),
    }
}

/// Transient subagents owned by one Agent node. Ghosts never enter the map document,
/// ports, hit testing, or layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentActivity {
    pub agent_node_id: NodeId,
    pub names: Vec<String>,
}

impl SubagentActivity {
    pub fn new(agent_node_id: impl Into<NodeId>, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { agent_node_id: agent_node_id.into(), names: names.into_iter().map(Into::into).collect() }
    }
}

/// Projection state for one edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EdgeRunStatus {
    #[default]
    Idle,
    Active,
    Completed,
    Skipped,
    Failed,
    Interrupted,
}

/// Capped ghost markers derived from transient subagent activity for one parent Agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhostMarker {
    pub agent_node_id: NodeId,
    pub names: Vec<String>,
    pub overflow: usize,
}

impl EdgeRunStatus {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Idle => "待命",
            Self::Active => "传输中",
            Self::Completed => "完成",
            Self::Skipped => "跳过",
            Self::Failed => "失败",
            Self::Interrupted => "已中断",
        }
    }
}

/// Explicit state for one port in the run overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortRunState {
    pub port: PortRef,
    pub status: NodeRunStatus,
}

/// Optional run projection supplied by the host. It is read-only to this view.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunOverlay {
    pub run_status: Option<RunStatus>,
    pub nodes: BTreeMap<NodeId, NodeRunStatus>,
    pub edges: BTreeMap<EdgeId, EdgeRunStatus>,
    pub ports: Vec<PortRunState>,
}

impl RunOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_run_status(mut self, run_status: RunStatus) -> Self {
        self.run_status = Some(run_status);
        self
    }

    pub fn with_node(mut self, node_id: impl Into<NodeId>, status: NodeRunStatus) -> Self {
        self.nodes.insert(node_id.into(), status);
        self
    }

    pub fn with_node_state(mut self, state: NodeRunState) -> Self {
        self.nodes.insert(state.node_id, state.status);
        self
    }

    pub fn with_edge(mut self, edge_id: impl Into<EdgeId>, status: EdgeRunStatus) -> Self {
        self.edges.insert(edge_id.into(), status);
        self
    }

    pub fn with_port(mut self, port: PortRef, status: NodeRunStatus) -> Self {
        self.ports.push(PortRunState { port, status });
        self
    }

    pub fn node_status(&self, node_id: &NodeId) -> NodeRunStatus {
        self.nodes.get(node_id).copied().unwrap_or_default()
    }

    pub fn edge_status(&self, edge_id: &EdgeId) -> Option<EdgeRunStatus> {
        self.edges.get(edge_id).copied()
    }

    pub fn port_status(&self, port: &PortRef) -> Option<NodeRunStatus> {
        self.ports.iter().find(|state| &state.port == port).map(|state| state.status)
    }
}

/// User intent emitted by the view. The host owns the document and applies these;
/// the view never writes backend state directly.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkflowIntent {
    CreateNode {
        type_id: NodeTypeId,
        position: Point,
        conversation_id: Option<ConversationId>,
    },
    MoveNode {
        node_id: NodeId,
        position: Point,
    },
    /// Move a marquee-selected group in one host save.
    MoveNodes {
        moves: Vec<(NodeId, Point)>,
    },
    ConnectEdge {
        from: PortRef,
        to: PortRef,
    },
    RenameNode {
        node_id: NodeId,
        name: String,
    },
    /// Replace the kind/config of a node (loader config, dispatch targets, judge config,
    /// plugin params, etc.). The host validates and persists the resulting document.
    UpdateNodeConfig {
        node_id: NodeId,
        kind: NodeKind,
    },
    /// Bind an Agent node to a conversation from the host-provided conversation list.
    BindConversation {
        node_id: NodeId,
        conversation_id: ConversationId,
    },
    /// Ask the host to call just-session `set_model` for the Agent bound conversation.
    /// `model_id` is a local `ModelSpec.id`, or None to follow the global default.
    /// Model selection lives in conversation metadata and is never written into the graph.
    SetAgentModel {
        node_id: NodeId,
        conversation_id: ConversationId,
        model_id: Option<String>,
    },
    /// Ask the host to call just-session `set_thinking` for the Agent bound conversation.
    /// `None` follows the conversation/global default; levels are validated by the host.
    SetAgentThinking {
        node_id: NodeId,
        conversation_id: ConversationId,
        thinking_level: Option<ThinkingLevel>,
    },
    /// Ask the host to store a judge node's optional model reference.
    SetJudgeModel {
        node_id: NodeId,
        model_id: Option<String>,
    },
    SetLeader {
        node_id: NodeId,
    },
    SetNodeEnabled {
        node_id: NodeId,
        enabled: bool,
    },
    DeleteNode {
        node_id: NodeId,
    },
    /// Delete several selected nodes in one host save (leader exclusion is enforced by the host).
    DeleteNodes {
        node_ids: Vec<NodeId>,
    },
    DeleteEdge {
        edge_id: EdgeId,
    },
    Select {
        selection: FlowSelection,
    },
    OpenConversation {
        node_id: NodeId,
        conversation_id: ConversationId,
    },
    OpenInspector {
        node_id: NodeId,
    },
}

/// Callback boundary for hosts that prefer push-style events. The view also keeps a
/// queue drained with `drain_intents()` for pull-style integrations and tests.
pub trait WorkflowMapHost {
    fn on_intent(&self, _intent: &WorkflowIntent) {}
}

/// No-op host useful for previews and tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopWorkflowMapHost;

impl WorkflowMapHost for NoopWorkflowMapHost {}

/// Complete input snapshot for [`crate::WorkflowMapView`].
#[derive(Debug, Clone)]
pub struct WorkflowMapProps {
    pub document: WorkflowDocument,
    pub registry: NodeTypeRegistry,
    pub selection: FlowSelection,
    pub overlay: RunOverlay,
    pub subagent_activities: Vec<SubagentActivity>,
    pub available_conversations: Vec<ConversationOption>,
    /// Host-provided, in-memory model/thinking projection per bound conversation.
    pub conversation_settings: Vec<ConversationSettingsOption>,
    /// Host-enabled models available to judge nodes (in host-provided order).
    pub judge_models: Vec<ModelSpec>,
    /// Host controls editability (for example false while a run snapshot is locked).
    pub editable: bool,
    /// Disable periodic ghost fade and other motion when true.
    pub reduce_motion: bool,
    /// Maximum number of ghost markers shown per parent Agent; the rest are summarized.
    pub ghost_limit: usize,
    pub theme: ThemeMode,
}

impl WorkflowMapProps {
    pub fn new(document: WorkflowDocument, registry: NodeTypeRegistry) -> Self {
        Self {
            document,
            registry,
            selection: FlowSelection::None,
            overlay: RunOverlay::default(),
            subagent_activities: Vec::new(),
            available_conversations: Vec::new(),
            conversation_settings: Vec::new(),
            judge_models: Vec::new(),
            editable: true,
            reduce_motion: false,
            ghost_limit: 4,
            theme: ThemeMode::default(),
        }
    }

    pub fn with_selection(mut self, selection: FlowSelection) -> Self {
        self.selection = selection;
        self
    }

    pub fn with_overlay(mut self, overlay: RunOverlay) -> Self {
        self.overlay = overlay;
        self
    }

    pub fn with_subagent_activities(mut self, activities: Vec<SubagentActivity>) -> Self {
        self.subagent_activities = activities;
        self
    }

    pub fn with_available_conversations(mut self, conversations: Vec<ConversationOption>) -> Self {
        self.available_conversations = conversations;
        self
    }

    pub fn with_conversation_settings(mut self, settings: Vec<ConversationSettingsOption>) -> Self {
        self.conversation_settings = settings;
        self
    }

    pub fn with_judge_models(mut self, models: Vec<ModelSpec>) -> Self {
        self.judge_models = models;
        self
    }

    pub fn with_editable(mut self, editable: bool) -> Self {
        self.editable = editable;
        self
    }

    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    pub fn with_ghost_limit(mut self, ghost_limit: usize) -> Self {
        self.ghost_limit = ghost_limit;
        self
    }

    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }
}

/// Context menu actions offered for a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAction {
    SetLeader,
    ToggleBypass,
    Rename,
    Delete,
    OpenInspector,
}

/// One rendered context menu item with its current Chinese label and enabled state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextActionItem {
    pub action: ContextAction,
    pub label: String,
    pub enabled: bool,
}

impl ContextActionItem {
    pub fn new(action: ContextAction, label: impl Into<String>, enabled: bool) -> Self {
        Self { action, label: label.into(), enabled }
    }
}

/// Second-level Agent context menu section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentSettingsSection {
    Model,
    Thinking,
}

impl AgentSettingsSection {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Model => "模型",
            Self::Thinking => "思考强度",
        }
    }
}

/// Root context-menu row for an Agent model/thinking settings entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettingsEntry {
    pub section: AgentSettingsSection,
    pub label: String,
    /// Current selection label; when data is unavailable this carries the Chinese status.
    pub current_label: String,
    pub enabled: bool,
    /// Status/explanation for disabled entries (empty when enabled without extra status).
    pub hint: String,
}

/// One option in the Agent model submenu. `model_id == None` is “follow global default”.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelOption {
    /// Local `ModelSpec.id`, or None for the global default.
    pub model_id: Option<String>,
    pub label: String,
    /// Upstream provider model id (`ModelSpec.model_id`) for readable second line.
    pub upstream_id: Option<String>,
    pub selected: bool,
    pub enabled: bool,
    pub hint: String,
}

/// One option in the Agent thinking-strength submenu. `level == None` is “default”.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentThinkingOption {
    pub level: Option<ThinkingLevel>,
    pub label: String,
    pub selected: bool,
    pub enabled: bool,
    /// Chinese reason when disabled (for example the selected model lacks that level).
    pub hint: String,
}

/// Build context menu items for `node` given the document leader.
pub fn context_actions_for(document: &WorkflowDocument, node: &FlowNode) -> Vec<ContextActionItem> {
    let is_leader = document.leader_node_id.as_ref() == Some(&node.id);
    let mut actions = Vec::new();
    if node.kind.is_agent() {
        let enabled = node.enabled && !is_leader;
        let label = if is_leader { "已是首领" } else { "设为首领" };
        actions.push(ContextActionItem::new(ContextAction::SetLeader, label, enabled));
    }
    let (bypass_label, bypass_enabled) = if is_leader {
        ("首领不可屏蔽", false)
    } else if node.enabled {
        ("屏蔽", true)
    } else {
        ("恢复", true)
    };
    actions.push(ContextActionItem::new(ContextAction::ToggleBypass, bypass_label, bypass_enabled));
    actions.push(ContextActionItem::new(ContextAction::Rename, "重命名", true));
    actions.push(ContextActionItem::new(ContextAction::Delete, "删除", !is_leader));
    actions.push(ContextActionItem::new(ContextAction::OpenInspector, "打开参数", true));
    actions
}
