//! Pure interaction state for the workflow map. No GPUI view or window is required.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use just_contracts::{ModelSpec, ThinkingLevel};
use just_flow_core::{
    ConversationId, EdgeId, LoaderType, NodeId, NodeKind, NodeRunStatus, NodeTypeDescriptor, NodeTypeId,
    NodeTypeRegistry, Point, PortRef, Viewport, WorkflowDocument,
};
use just_ui::motion::{MotionSpeed, RevealSpec};
use just_ui::theme::Theme;
use serde_json::Value;

use crate::geometry::{
    ConnectionCheck, HitTarget, PORT_HIT_RADIUS_PX, clamp_zoom, connection_check as check_connection,
    hit_test, reveal_viewport, screen_to_world, world_to_screen, zoom_at, zoom_factor_from_scroll,
};
use crate::inspector::{
    InspectorError, InspectorField, InspectorFieldKey, InspectorModel, TextValueKind, add_dispatch_target,
    inspector_model_with_loader_type, loader_config_from_value, move_dispatch_target, parse_text_value,
    remove_dispatch_target, update_plugin_text_field, update_plugin_value, validate_node_name,
};
use crate::model::{
    AgentModelOption, AgentSettingsEntry, AgentSettingsSection, AgentThinkingOption, ContextAction,
    ContextActionItem, ConversationSettingsOption, FlowSelection, GhostMarker, RunOverlay, SubagentActivity,
    WorkflowIntent, WorkflowMapHost, WorkflowMapProps, context_actions_for, model_display_label,
    model_ref_label,
};
use crate::palette::palette_entries;
use crate::scene::DerivedScene;

#[derive(Debug, Clone)]
pub(crate) struct PaletteState {
    pub world_position: Point,
    pub screen_position: Point,
    pub query: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ContextMenuState {
    pub node_id: NodeId,
    pub screen_position: Point,
}

#[derive(Debug, Clone)]
pub(crate) struct FieldEdit {
    pub node_id: NodeId,
    pub key: InspectorFieldKey,
    pub kind: TextValueKind,
    pub draft: String,
}

#[derive(Debug, Clone)]
pub(crate) enum DragState {
    Pan {
        start_screen: Point,
        start_viewport: Viewport,
    },
    Node {
        node_id: NodeId,
        offset: Point,
        moved: bool,
        position: Point,
        press_pointer: Point,
        initial_position: Point,
        /// Other selected nodes with their positions at drag start.
        others: Vec<(NodeId, Point)>,
    },
    Marquee {
        start_world: Point,
        current_world: Point,
    },
    Link {
        from: PortRef,
        pointer_world: Point,
    },
    Cut {
        start_screen: Point,
        end_screen: Point,
    },
}

/// Minimum screen-space movement (in logical pixels) before a press becomes a node drag.
pub const NODE_DRAG_THRESHOLD_PX: f32 = 3.0;

/// What the host view should do after a primary-button press on the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrimaryPress {
    /// Selection, double-click actions, link drag, node drag or pan were handled by the state.
    Handled,
    /// A double-click on empty space requests the searchable node palette at these positions.
    OpenPalette { world: Point, screen: Point },
}

/// Pure map state used directly by tests and by [`crate::WorkflowMapView`].
pub struct WorkflowMapState {
    pub(crate) props: WorkflowMapProps,
    viewport: Viewport,
    pub(crate) scene: Rc<RefCell<DerivedScene>>,
    pending_intents: Vec<WorkflowIntent>,
    host: Option<Arc<dyn WorkflowMapHost>>,
    pub(crate) focused_node: Option<NodeId>,
    pub(crate) inspector_open: bool,
    pub(crate) editing: Option<FieldEdit>,
    pending_loader_type: Option<(NodeId, LoaderType)>,
    pub(crate) inspector_errors: Vec<InspectorError>,
    pub(crate) palette: Option<PaletteState>,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) settings_submenu: Option<AgentSettingsSection>,
    pub(crate) drag: Option<DragState>,
    pub(crate) link_hover: Option<(PortRef, ConnectionCheck)>,
    canvas_width: f32,
    canvas_height: f32,
    /// Monotonic key that advances when an inspector/menu/palette opens, closes or changes.
    transition_epoch: u64,
}

impl WorkflowMapState {
    pub fn new(props: WorkflowMapProps) -> Self {
        let viewport = normalise_viewport(props.document.viewport.unwrap_or_default());
        let scene = Rc::new(RefCell::new(DerivedScene::build(&props.document, &props.registry)));
        Self {
            props,
            viewport,
            scene,
            pending_intents: Vec::new(),
            host: None,
            focused_node: None,
            inspector_open: false,
            editing: None,
            pending_loader_type: None,
            inspector_errors: Vec::new(),
            palette: None,
            context_menu: None,
            settings_submenu: None,
            drag: None,
            link_hover: None,
            canvas_width: 800.0,
            canvas_height: 600.0,
            transition_epoch: 0,
        }
    }

    fn bump_transition(&mut self) {
        self.transition_epoch = self.transition_epoch.wrapping_add(1);
    }

    /// Whether local reveal transitions are enabled (false when the host asked to reduce motion).
    pub fn motion_enabled(&self) -> bool {
        !self.props.reduce_motion
    }

    /// Monotonic transition key used in view animation ids; changes only on surface changes.
    pub fn transition_epoch(&self) -> u64 {
        self.transition_epoch
    }

    /// Short eased reveal used by the view for overlays/menus inside this map. Returns `None`
    /// when `reduce_motion` is on, so no animation element is mounted.
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.props.theme), speed, self.props.reduce_motion, rise_px)
    }

    pub fn from_document(document: WorkflowDocument, registry: NodeTypeRegistry) -> Self {
        Self::new(WorkflowMapProps::new(document, registry))
    }

    pub fn with_host(mut self, host: Arc<dyn WorkflowMapHost>) -> Self {
        self.host = Some(host);
        self
    }

    pub fn set_host(&mut self, host: Arc<dyn WorkflowMapHost>) {
        self.host = Some(host);
    }

    pub fn props(&self) -> &WorkflowMapProps {
        &self.props
    }

    pub fn document(&self) -> &WorkflowDocument {
        &self.props.document
    }

    pub fn registry(&self) -> &NodeTypeRegistry {
        &self.props.registry
    }

    pub fn selection(&self) -> &FlowSelection {
        &self.props.selection
    }

    pub fn overlay(&self) -> &RunOverlay {
        &self.props.overlay
    }

    pub fn editable(&self) -> bool {
        self.props.editable
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    pub fn focused_node(&self) -> Option<&NodeId> {
        self.focused_node.as_ref()
    }

    pub fn pending_intents(&self) -> &[WorkflowIntent] {
        &self.pending_intents
    }

    pub fn drain_intents(&mut self) -> Vec<WorkflowIntent> {
        std::mem::take(&mut self.pending_intents)
    }

    fn emit_intent(&mut self, intent: WorkflowIntent) {
        if let Some(host) = &self.host {
            host.on_intent(&intent);
        }
        self.pending_intents.push(intent);
    }

    pub fn set_canvas_size(&mut self, width: f32, height: f32) {
        if width.is_finite() && width > 0.0 {
            self.canvas_width = width;
        }
        if height.is_finite() && height > 0.0 {
            self.canvas_height = height;
        }
    }

    pub fn canvas_size(&self) -> (f32, f32) {
        (self.canvas_width, self.canvas_height)
    }

    pub fn apply_document(&mut self, document: WorkflowDocument) {
        let node_override = match &self.drag {
            Some(DragState::Node { node_id, position, .. }) => Some((node_id.clone(), *position)),
            _ => None,
        };
        let link_from = match &self.drag {
            Some(DragState::Link { from, .. }) => Some(from.clone()),
            _ => None,
        };
        self.props.document = document;
        *self.scene.borrow_mut() = DerivedScene::build(&self.props.document, &self.props.registry);
        if let Some((node_id, position)) = node_override {
            if self.props.document.node(&node_id).is_some() {
                self.scene.borrow_mut().move_node(&node_id, position);
            } else {
                self.drag = None;
                self.link_hover = None;
            }
        }
        if let Some(from) = link_from {
            let still_exists =
                self.scene.borrow().node(&from.node_id).and_then(|node| node.output(&from.port)).is_some();
            if !still_exists {
                self.drag = None;
                self.link_hover = None;
            }
        }
        match &self.props.selection {
            FlowSelection::Node(node_id) if self.props.document.node(node_id).is_none() => {
                self.props.selection = FlowSelection::None;
            }
            FlowSelection::Nodes(node_ids) => {
                let valid: Vec<NodeId> = node_ids
                    .iter()
                    .filter(|node_id| self.props.document.node(node_id).is_some())
                    .cloned()
                    .collect();
                if valid.len() != node_ids.len() {
                    self.props.selection = FlowSelection::nodes(valid);
                }
            }
            _ => {}
        }
        if let FlowSelection::Edge(edge_id) = &self.props.selection {
            if self.props.document.edge(edge_id).is_none() {
                self.props.selection = FlowSelection::None;
            }
        }
        if self.context_menu.as_ref().is_some_and(|menu| self.props.document.node(&menu.node_id).is_none()) {
            self.context_menu = None;
            self.settings_submenu = None;
        } else if self.settings_submenu.is_some()
            && self.context_menu.as_ref().is_some_and(|menu| {
                self.props
                    .document
                    .node(&menu.node_id)
                    .is_some_and(|node| !node.kind.is_agent() && !matches!(node.kind, NodeKind::Judge { .. }))
            })
        {
            self.settings_submenu = None;
        }
        self.sync_settings_submenu_availability();
        if let Some(edit) = &self.editing {
            if self.props.document.node(&edit.node_id).is_none() {
                self.editing = None;
            }
        }
        if self.inspector_open && self.props.selection.as_node().is_none() {
            self.inspector_open = false;
            self.editing = None;
        }
        let keep_pending = self.inspector_open
            && self.pending_loader_type.as_ref().is_some_and(|(node_id, pending)| {
                matches!(
                    self.props.document.node(node_id).map(|node| &node.kind),
                    Some(NodeKind::Loader { config }) if config.loader_type() != *pending
                )
            });
        if !keep_pending {
            self.pending_loader_type = None;
        }
        self.inspector_errors.clear();
    }

    pub fn apply_registry(&mut self, registry: NodeTypeRegistry) {
        self.props.registry = registry;
        self.rebuild_scene_preserving_drag();
    }

    fn rebuild_scene_preserving_drag(&mut self) {
        let node_override = match &self.drag {
            Some(DragState::Node { node_id, position, .. }) => Some((node_id.clone(), *position)),
            _ => None,
        };
        *self.scene.borrow_mut() = DerivedScene::build(&self.props.document, &self.props.registry);
        if let Some((node_id, position)) = node_override {
            if self.props.document.node(&node_id).is_some() {
                self.scene.borrow_mut().move_node(&node_id, position);
            } else {
                self.drag = None;
                self.link_hover = None;
            }
        }
    }

    pub fn apply_selection(&mut self, selection: FlowSelection) {
        let same_selection = self.props.selection == selection;
        self.props.selection = selection;
        self.bump_transition();
        self.context_menu = None;
        self.settings_submenu = None;
        self.inspector_errors.clear();
        if self.editing.is_some() {
            self.editing = None;
        }
        if !same_selection {
            self.inspector_open = false;
            self.pending_loader_type = None;
        }
    }

    pub fn apply_overlay(&mut self, overlay: RunOverlay) {
        self.props.overlay = overlay;
    }

    pub fn apply_subagent_activities(&mut self, activities: Vec<SubagentActivity>) {
        self.props.subagent_activities = activities;
    }

    pub fn apply_available_conversations(&mut self, conversations: Vec<crate::model::ConversationOption>) {
        self.props.available_conversations = conversations;
    }

    /// Replace the host-provided, in-memory model/thinking projection for bound conversations.
    /// This never mutates the workflow document or any node config.
    pub fn apply_conversation_settings(&mut self, settings: Vec<ConversationSettingsOption>) {
        self.props.conversation_settings = settings;
        self.sync_settings_submenu_availability();
    }

    pub fn apply_judge_models(&mut self, models: Vec<ModelSpec>) {
        self.props.judge_models = models;
        self.sync_settings_submenu_availability();
    }

    /// Look up injected session settings for one conversation id.
    pub fn conversation_settings(
        &self,
        conversation_id: &ConversationId,
    ) -> Option<&ConversationSettingsOption> {
        self.props.conversation_settings.iter().find(|settings| &settings.conversation_id == conversation_id)
    }

    pub fn apply_theme(&mut self, theme: just_ui::theme::ThemeMode) {
        self.props.theme = theme;
    }

    pub fn apply_reduce_motion(&mut self, reduce_motion: bool) {
        self.props.reduce_motion = reduce_motion;
    }

    pub fn apply_ghost_limit(&mut self, limit: usize) {
        self.props.ghost_limit = limit;
    }

    pub fn apply_editable(&mut self, editable: bool) {
        self.props.editable = editable;
        if !editable {
            let had_drag = self.drag.is_some();
            self.drag = None;
            self.link_hover = None;
            self.palette = None;
            self.context_menu = None;
            self.settings_submenu = None;
            self.editing = None;
            self.pending_loader_type = None;
            if had_drag {
                *self.scene.borrow_mut() = DerivedScene::build(&self.props.document, &self.props.registry);
            }
        }
    }

    pub fn apply_viewport(&mut self, viewport: Viewport) -> bool {
        let next = normalise_viewport(viewport);
        let changed = (next.x - self.viewport.x).abs() > 0.0001
            || (next.y - self.viewport.y).abs() > 0.0001
            || (next.zoom - self.viewport.zoom).abs() > 0.0001;
        self.viewport = next;
        changed
    }

    pub fn zoom_at_local(&mut self, anchor_screen: Point, factor: f32) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let next = zoom_at(&self.viewport, anchor_screen, self.viewport.zoom * factor);
        let changed = (next.zoom - self.viewport.zoom).abs() > 0.0001
            || (next.x - self.viewport.x).abs() > 0.0001
            || (next.y - self.viewport.y).abs() > 0.0001;
        self.viewport = next;
        changed
    }

    /// Apply a wheel delta (pixels) around a local screen anchor.
    pub fn scroll_zoom(&mut self, anchor_screen: Point, delta_y_px: f32) -> bool {
        let factor = zoom_factor_from_scroll(delta_y_px);
        self.zoom_at_local(anchor_screen, factor)
    }

    pub fn reveal_node(&mut self, node_id: &NodeId) -> bool {
        let Some(center) = self.scene.borrow().node(node_id).map(|node| node.rect.center()) else {
            return false;
        };
        self.viewport = reveal_viewport(&self.viewport, center, self.canvas_width, self.canvas_height);
        self.focused_node = Some(node_id.clone());
        true
    }

    pub fn clear_focus(&mut self) {
        self.focused_node = None;
    }

    pub fn hit_test(&self, local_screen_point: Point) -> HitTarget {
        let scene = self.scene.borrow();
        hit_test(&self.viewport, local_screen_point, &scene.nodes, &scene.edges, self.viewport.zoom)
    }

    pub fn connection_check(&self, from: &PortRef, to: &PortRef) -> ConnectionCheck {
        if !self.props.editable {
            return ConnectionCheck::ReadOnly;
        }
        check_connection(&self.props.document, &self.props.registry, from, to)
    }

    pub fn connect(&mut self, from: &PortRef, to: &PortRef) -> ConnectionCheck {
        let check = self.connection_check(from, to);
        if check.is_valid() {
            self.emit_intent(WorkflowIntent::ConnectEdge { from: from.clone(), to: to.clone() });
        }
        check
    }

    pub fn select(&mut self, selection: FlowSelection) {
        let same_selection = self.props.selection == selection;
        self.props.selection = selection.clone();
        self.context_menu = None;
        self.settings_submenu = None;
        self.palette = None;
        self.inspector_errors.clear();
        self.editing = None;
        if !same_selection {
            self.inspector_open = false;
            self.pending_loader_type = None;
        }
        self.emit_intent(WorkflowIntent::Select { selection });
    }

    pub fn delete_node(&mut self, node_id: &NodeId) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        if self.props.document.leader_node_id.as_ref() == Some(node_id) {
            return false;
        }
        let _ = node;
        self.emit_intent(WorkflowIntent::DeleteNode { node_id: node_id.clone() });
        self.after_delete_node(node_id);
        true
    }

    pub fn delete_nodes(&mut self, node_ids: &[NodeId]) -> bool {
        if !self.props.editable {
            return false;
        }
        let leader = self.props.document.leader_node_id.as_ref();
        let existing: Vec<NodeId> = node_ids
            .iter()
            .filter(|node_id| leader != Some(*node_id) && self.props.document.node(node_id).is_some())
            .cloned()
            .collect();
        if existing.is_empty() {
            return false;
        }
        self.emit_intent(WorkflowIntent::DeleteNodes { node_ids: existing });
        self.props.selection = FlowSelection::None;
        self.inspector_open = false;
        self.editing = None;
        self.pending_loader_type = None;
        self.inspector_errors.clear();
        true
    }

    fn after_delete_node(&mut self, node_id: &NodeId) {
        match &self.props.selection {
            FlowSelection::Node(id) if id == node_id => {
                self.props.selection = FlowSelection::None;
            }
            FlowSelection::Nodes(ids) if ids.contains(node_id) => {
                let remaining: Vec<NodeId> = ids.iter().filter(|id| *id != node_id).cloned().collect();
                self.props.selection = FlowSelection::nodes(remaining);
            }
            _ => {}
        }
        if self.editing.as_ref().is_some_and(|edit| &edit.node_id == node_id) {
            self.editing = None;
        }
        if self.inspector_open && self.props.selection.as_node().is_none() {
            self.inspector_open = false;
        }
        if self.pending_loader_type.as_ref().is_some_and(|(id, _)| id == node_id) {
            self.pending_loader_type = None;
        }
    }

    pub fn delete_selected(&mut self) -> bool {
        if !self.props.editable {
            return false;
        }
        match self.props.selection.clone() {
            FlowSelection::Node(node_id) => self.delete_node(&node_id),
            FlowSelection::Nodes(node_ids) => self.delete_nodes(&node_ids),
            FlowSelection::Edge(edge_id) => {
                if self.props.document.edge(&edge_id).is_none() {
                    return false;
                }
                self.emit_intent(WorkflowIntent::DeleteEdge { edge_id });
                self.props.selection = FlowSelection::None;
                self.inspector_open = false;
                self.editing = None;
                self.pending_loader_type = None;
                true
            }
            FlowSelection::None => false,
        }
    }

    pub fn set_leader(&mut self, node_id: &NodeId) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        if !node.is_enabled_agent() || self.props.document.leader_node_id.as_ref() == Some(node_id) {
            return false;
        }
        self.emit_intent(WorkflowIntent::SetLeader { node_id: node_id.clone() });
        true
    }

    pub fn toggle_bypass(&mut self, node_id: &NodeId) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        if self.props.document.leader_node_id.as_ref() == Some(node_id) {
            return false;
        }
        self.emit_intent(WorkflowIntent::SetNodeEnabled { node_id: node_id.clone(), enabled: !node.enabled });
        true
    }

    pub fn rename_node(&mut self, node_id: &NodeId, name: &str) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(_) = self.props.document.node(node_id) else {
            return false;
        };
        match validate_node_name(&self.props.document, node_id, name) {
            Ok(name) => {
                self.inspector_errors.clear();
                self.emit_intent(WorkflowIntent::RenameNode { node_id: node_id.clone(), name });
                true
            }
            Err(error) => {
                self.inspector_errors = vec![error];
                false
            }
        }
    }

    pub fn bind_conversation(
        &mut self,
        node_id: &NodeId,
        conversation_id: impl Into<just_flow_core::ConversationId>,
    ) -> bool {
        if !self.props.editable {
            return false;
        }
        let conversation_id = conversation_id.into();
        if conversation_id.as_str().trim().is_empty() {
            self.inspector_errors = vec![InspectorError::new("$", "对话 ID 不能为空")];
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        if !node.kind.is_agent() {
            return false;
        }
        self.inspector_errors.clear();
        self.emit_intent(WorkflowIntent::BindConversation { node_id: node_id.clone(), conversation_id });
        true
    }

    pub fn open_inspector_for(&mut self, node_id: &NodeId) -> bool {
        if self.props.document.node(node_id).is_none() {
            return false;
        }
        if self.pending_loader_type.as_ref().is_some_and(|(id, _)| id != node_id) {
            self.pending_loader_type = None;
        }
        self.props.selection = FlowSelection::Node(node_id.clone());
        self.inspector_open = true;
        self.bump_transition();
        self.editing = None;
        self.inspector_errors.clear();
        self.context_menu = None;
        self.settings_submenu = None;
        self.emit_intent(WorkflowIntent::OpenInspector { node_id: node_id.clone() });
        true
    }

    pub fn close_inspector(&mut self) {
        if self.inspector_open {
            self.bump_transition();
        }
        self.inspector_open = false;
        self.editing = None;
        self.pending_loader_type = None;
        self.inspector_errors.clear();
    }

    pub fn open_conversation(&mut self, node_id: &NodeId) -> bool {
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        let Some(conversation_id) = node.conversation_id().cloned() else {
            return false;
        };
        self.emit_intent(WorkflowIntent::OpenConversation { node_id: node_id.clone(), conversation_id });
        true
    }

    pub fn inspector_model(&self) -> Option<InspectorModel> {
        if !self.inspector_open {
            return None;
        }
        let node_id = self.props.selection.as_node()?;
        let pending_loader_type = self
            .pending_loader_type
            .as_ref()
            .filter(|(pending_node, _)| pending_node == node_id)
            .map(|(_, loader_type)| *loader_type);
        let mut model = inspector_model_with_loader_type(
            &self.props.document,
            node_id,
            &self.props.registry,
            &self.props.available_conversations,
            self.props.editable,
            pending_loader_type,
        )?;
        if let Some(NodeKind::Judge { model_ref, .. }) =
            self.props.document.node(node_id).map(|node| &node.kind)
        {
            if let Some(InspectorField::Text { value, .. }) = model.fields.iter_mut().find(|field| {
                matches!(field, InspectorField::Text { key: InspectorFieldKey::JudgeModelRef, .. })
            }) {
                *value = model_ref_label(model_ref.as_deref(), &self.props.judge_models);
            }
        }
        Some(model)
    }

    pub fn inspector_errors(&self) -> &[InspectorError] {
        &self.inspector_errors
    }

    pub fn editing_key(&self) -> Option<&InspectorFieldKey> {
        self.editing.as_ref().map(|edit| &edit.key)
    }

    pub fn editing_value(&self) -> Option<&str> {
        self.editing.as_ref().map(|edit| edit.draft.as_str())
    }

    pub fn begin_edit_field(
        &mut self,
        key: InspectorFieldKey,
        value: impl Into<String>,
        kind: TextValueKind,
    ) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node_id) = self.props.selection.as_node().cloned() else {
            return false;
        };
        if !self.inspector_open || self.props.document.node(&node_id).is_none() {
            return false;
        }
        self.inspector_errors.clear();
        self.editing = Some(FieldEdit { node_id, key, kind, draft: value.into() });
        true
    }

    pub fn update_edit_draft(&mut self, draft: impl Into<String>) {
        if let Some(edit) = &mut self.editing {
            edit.draft = draft.into();
        }
    }

    pub fn cancel_edit_field(&mut self) {
        self.editing = None;
        self.inspector_errors.clear();
    }

    pub fn apply_edit_field(&mut self, text: &str) -> bool {
        let Some(edit) = self.editing.clone() else {
            return false;
        };
        self.update_edit_draft(text);
        let ok = self.apply_field_text_for(&edit.node_id, &edit.key, edit.kind, text);
        if ok {
            self.editing = None;
        }
        ok
    }

    pub fn apply_field_text(&mut self, key: InspectorFieldKey, kind: TextValueKind, text: &str) -> bool {
        let Some(node_id) = self.props.selection.as_node().cloned() else {
            return false;
        };
        self.apply_field_text_for(&node_id, &key, kind, text)
    }

    fn apply_field_text_for(
        &mut self,
        node_id: &NodeId,
        key: &InspectorFieldKey,
        kind: TextValueKind,
        text: &str,
    ) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id).cloned() else {
            return false;
        };
        match key {
            InspectorFieldKey::Name => self.rename_node(node_id, text),
            InspectorFieldKey::LoaderValue => {
                let NodeKind::Loader { config } = &node.kind else {
                    return false;
                };
                let target_type = self
                    .pending_loader_type
                    .as_ref()
                    .filter(|(pending_node, _)| pending_node == node_id)
                    .map(|(_, loader_type)| *loader_type)
                    .unwrap_or_else(|| config.loader_type());
                match loader_config_from_value(loader_type_slug(target_type), text) {
                    Ok(config) => {
                        if self.pending_loader_type.as_ref().is_some_and(|(id, _)| id == node_id) {
                            self.pending_loader_type = None;
                        }
                        self.inspector_errors.clear();
                        self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                            node_id: node_id.clone(),
                            kind: NodeKind::Loader { config },
                        });
                        true
                    }
                    Err(error) => {
                        self.inspector_errors = vec![error];
                        false
                    }
                }
            }
            InspectorFieldKey::JudgeCondition => {
                let NodeKind::Judge { model_ref, .. } = &node.kind else {
                    return false;
                };
                let condition = text.trim();
                if condition.is_empty() {
                    self.inspector_errors = vec![InspectorError::new("$.condition", "判断条件不能为空")];
                    return false;
                }
                self.inspector_errors.clear();
                self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                    node_id: node_id.clone(),
                    kind: NodeKind::Judge { condition: condition.to_string(), model_ref: model_ref.clone() },
                });
                true
            }
            InspectorFieldKey::JudgeModelRef => {
                let NodeKind::Judge { condition, .. } = &node.kind else {
                    return false;
                };
                if condition.trim().is_empty() {
                    self.inspector_errors = vec![InspectorError::new("$.condition", "先填写判断条件")];
                    return false;
                }
                let model_ref = text.trim();
                self.inspector_errors.clear();
                self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                    node_id: node_id.clone(),
                    kind: NodeKind::Judge {
                        condition: condition.clone(),
                        model_ref: if model_ref.is_empty() { None } else { Some(model_ref.to_string()) },
                    },
                });
                true
            }
            InspectorFieldKey::PluginParam(path) => {
                let NodeKind::Plugin { type_id, params } = &node.kind else {
                    return false;
                };
                let Some(descriptor) = self.props.registry.get(type_id) else {
                    self.inspector_errors =
                        vec![InspectorError::new("$", format!("未注册的节点类型 `{type_id}`"))];
                    return false;
                };
                match update_plugin_text_field(&descriptor.params_schema, params, path, kind, text) {
                    Ok(params) => {
                        self.inspector_errors.clear();
                        self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                            node_id: node_id.clone(),
                            kind: NodeKind::Plugin { type_id: type_id.clone(), params },
                        });
                        true
                    }
                    Err(errors) => {
                        self.inspector_errors = errors;
                        false
                    }
                }
            }
            InspectorFieldKey::PluginRawJson => {
                let NodeKind::Plugin { type_id, params } = &node.kind else {
                    return false;
                };
                let parsed = match parse_text_value(TextValueKind::Json, text) {
                    Ok(value) => value,
                    Err(error) => {
                        self.inspector_errors = vec![error];
                        return false;
                    }
                };
                let Some(descriptor) = self.props.registry.get(type_id) else {
                    self.inspector_errors =
                        vec![InspectorError::new("$", format!("未注册的节点类型 `{type_id}`"))];
                    return false;
                };
                match update_plugin_value(&descriptor.params_schema, params, &[], parsed) {
                    Ok(params) => {
                        self.inspector_errors.clear();
                        self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                            node_id: node_id.clone(),
                            kind: NodeKind::Plugin { type_id: type_id.clone(), params },
                        });
                        true
                    }
                    Err(errors) => {
                        self.inspector_errors = errors;
                        false
                    }
                }
            }
            InspectorFieldKey::LoaderType => false,
        }
    }

    pub fn apply_inspector_choice(&mut self, key: &InspectorFieldKey, value: Value) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node_id) = self.props.selection.as_node().cloned() else {
            return false;
        };
        let Some(node) = self.props.document.node(&node_id).cloned() else {
            return false;
        };
        match key {
            InspectorFieldKey::LoaderType => {
                let Some(slug) = value.as_str() else {
                    self.inspector_errors = vec![InspectorError::new("$.loader_type", "加载类型无效")];
                    return false;
                };
                let Some(loader_type) = parse_loader_type(slug) else {
                    self.inspector_errors = vec![InspectorError::new("$.loader_type", "未知的加载类型")];
                    return false;
                };
                let NodeKind::Loader { config } = &node.kind else {
                    return false;
                };
                if loader_type == config.loader_type() {
                    if self.pending_loader_type.as_ref().is_some_and(|(id, _)| id == &node_id) {
                        self.pending_loader_type = None;
                    }
                    self.inspector_errors.clear();
                    return true;
                }
                // Type switching is a preview only: keep the current persisted config and wait
                // for a non-empty value before emitting a single UpdateNodeConfig.
                self.pending_loader_type = Some((node_id, loader_type));
                self.editing = None;
                self.inspector_errors.clear();
                true
            }
            InspectorFieldKey::PluginParam(path) => {
                let NodeKind::Plugin { type_id, params } = &node.kind else {
                    return false;
                };
                let Some(descriptor) = self.props.registry.get(type_id) else {
                    self.inspector_errors =
                        vec![InspectorError::new("$", format!("未注册的节点类型 `{type_id}`"))];
                    return false;
                };
                match update_plugin_value(&descriptor.params_schema, params, path, value) {
                    Ok(params) => {
                        self.inspector_errors.clear();
                        self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                            node_id,
                            kind: NodeKind::Plugin { type_id: type_id.clone(), params },
                        });
                        true
                    }
                    Err(errors) => {
                        self.inspector_errors = errors;
                        false
                    }
                }
            }
            _ => false,
        }
    }

    pub fn apply_inspector_bool(&mut self, path: &[String], value: bool) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node_id) = self.props.selection.as_node().cloned() else {
            return false;
        };
        let Some(node) = self.props.document.node(&node_id) else {
            return false;
        };
        let NodeKind::Plugin { type_id, params } = &node.kind else {
            return false;
        };
        let Some(descriptor) = self.props.registry.get(type_id) else {
            self.inspector_errors = vec![InspectorError::new("$", format!("未注册的节点类型 `{type_id}`"))];
            return false;
        };
        match update_plugin_value(&descriptor.params_schema, params, path, Value::Bool(value)) {
            Ok(params) => {
                self.inspector_errors.clear();
                let kind = NodeKind::Plugin { type_id: type_id.clone(), params };
                let node_id = node_id.clone();
                self.emit_intent(WorkflowIntent::UpdateNodeConfig { node_id, kind });
                true
            }
            Err(errors) => {
                self.inspector_errors = errors;
                false
            }
        }
    }

    pub fn add_dispatch_target(&mut self, node_id: &NodeId, target: &str) -> bool {
        if !self.props.editable {
            return false;
        }
        let target = target.trim();
        if !self.props.document.nodes.iter().any(|node| node.kind.is_agent() && node.name == target) {
            self.inspector_errors =
                vec![InspectorError::new("$.targets", format!("目标 Agent `{target}` 不存在"))];
            return false;
        }
        self.update_dispatch_targets(node_id, |targets| add_dispatch_target(targets, target))
    }

    pub fn remove_dispatch_target(&mut self, node_id: &NodeId, index: usize) -> bool {
        self.update_dispatch_targets(node_id, |targets| remove_dispatch_target(targets, index))
    }

    pub fn move_dispatch_target(&mut self, node_id: &NodeId, index: usize, delta: isize) -> bool {
        self.update_dispatch_targets(node_id, |targets| move_dispatch_target(targets, index, delta))
    }

    fn update_dispatch_targets(
        &mut self,
        node_id: &NodeId,
        change: impl FnOnce(&[String]) -> Result<Vec<String>, InspectorError>,
    ) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        let NodeKind::Dispatch { targets } = &node.kind else {
            return false;
        };
        match change(targets) {
            Ok(targets) => {
                self.inspector_errors.clear();
                self.emit_intent(WorkflowIntent::UpdateNodeConfig {
                    node_id: node_id.clone(),
                    kind: NodeKind::Dispatch { targets },
                });
                true
            }
            Err(error) => {
                self.inspector_errors = vec![error];
                false
            }
        }
    }

    pub fn open_context_menu(&mut self, node_id: NodeId, screen_position: Point) -> bool {
        if self.props.document.node(&node_id).is_none() {
            return false;
        }
        self.context_menu = Some(ContextMenuState { node_id, screen_position });
        self.settings_submenu = None;
        self.bump_transition();
        true
    }

    /// Open the model picker for an Agent or Judge node without requiring a prior right-click.
    pub fn open_model_picker_for_node(&mut self, node_id: &NodeId, screen_position: Point) -> bool {
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        if !node.kind.is_agent() && !matches!(node.kind, NodeKind::Judge { .. }) {
            return false;
        }
        if self.props.selection.as_node() != Some(node_id) {
            self.select(FlowSelection::Node(node_id.clone()));
        }
        self.open_context_menu(node_id.clone(), screen_position);
        self.open_agent_settings_menu(AgentSettingsSection::Model)
    }

    pub fn close_context_menu(&mut self) {
        if self.context_menu.is_some() || self.settings_submenu.is_some() {
            self.bump_transition();
        }
        self.context_menu = None;
        self.settings_submenu = None;
    }

    pub fn context_actions(&self) -> Vec<ContextActionItem> {
        let Some(menu) = &self.context_menu else {
            return Vec::new();
        };
        let Some(node) = self.props.document.node(&menu.node_id) else {
            return Vec::new();
        };
        context_actions_for(&self.props.document, node)
    }

    fn context_agent_target(&self) -> Option<(NodeId, ConversationId)> {
        let menu = self.context_menu.as_ref()?;
        let node = self.props.document.node(&menu.node_id)?;
        if !node.kind.is_agent() {
            return None;
        }
        let conversation_id = node.conversation_id()?.clone();
        Some((node.id.clone(), conversation_id))
    }

    fn context_judge_target(&self) -> Option<NodeId> {
        let menu = self.context_menu.as_ref()?;
        let node = self.props.document.node(&menu.node_id)?;
        if matches!(node.kind, NodeKind::Judge { .. }) { Some(node.id.clone()) } else { None }
    }

    fn sync_settings_submenu_availability(&mut self) {
        if let Some(section) = self.settings_submenu {
            let remains_enabled = self
                .context_agent_settings()
                .into_iter()
                .any(|entry| entry.section == section && entry.enabled);
            if !remains_enabled {
                self.settings_submenu = None;
            }
        }
    }

    /// Root context-menu entries for Agent session settings (models and thinking strength).
    /// Non-Agent nodes and closed menus return an empty list. When the host has not injected
    /// matching conversation settings, both entries stay visible but disabled with a Chinese
    /// status and cannot open a submenu or emit an intent.
    pub fn context_agent_settings(&self) -> Vec<AgentSettingsEntry> {
        if let Some(node_id) = self.context_judge_target() {
            let Some(node) = self.props.document.node(&node_id) else {
                return Vec::new();
            };
            let NodeKind::Judge { model_ref, .. } = &node.kind else {
                return Vec::new();
            };
            let has_models = self.props.judge_models.iter().any(|model| model.enabled);
            let has_selected = model_ref.is_some();
            let has_data = has_models || has_selected;
            let enabled = has_data && self.props.editable;
            let hint = if !self.props.editable {
                "当前为只读模式，不能修改模型".to_string()
            } else if !has_data {
                "宿主未提供已启用的模型".to_string()
            } else {
                String::new()
            };
            return vec![AgentSettingsEntry {
                section: AgentSettingsSection::Model,
                label: "模型".to_string(),
                current_label: model_ref_label(model_ref.as_deref(), &self.props.judge_models),
                enabled,
                hint,
            }];
        }
        let Some((_node_id, conversation_id)) = self.context_agent_target() else {
            return Vec::new();
        };
        let unavailable = || {
            vec![
                AgentSettingsEntry {
                    section: AgentSettingsSection::Model,
                    label: "模型".to_string(),
                    current_label: "宿主未提供模型/思考选项".to_string(),
                    enabled: false,
                    hint: "宿主未提供模型/思考选项".to_string(),
                },
                AgentSettingsEntry {
                    section: AgentSettingsSection::Thinking,
                    label: "思考强度".to_string(),
                    current_label: "宿主未提供模型/思考选项".to_string(),
                    enabled: false,
                    hint: "宿主未提供模型/思考选项".to_string(),
                },
            ]
        };
        let Some(settings) = self.conversation_settings(&conversation_id) else {
            return unavailable();
        };
        let has_enabled_models = settings.models.iter().any(|model| model.enabled);
        let has_explicit_model = settings.selected_model.is_some();
        let model_data = has_enabled_models || has_explicit_model;
        let thinking_data = model_data || settings.selected_thinking.is_some();
        if !thinking_data {
            return unavailable();
        }
        let read_only = !self.props.editable;
        let read_only_hint = "当前为只读模式，不能修改模型或思考强度".to_string();
        let model_entry = if model_data {
            AgentSettingsEntry {
                section: AgentSettingsSection::Model,
                label: "模型".to_string(),
                current_label: settings.selected_model_label(),
                enabled: !read_only,
                hint: if read_only { read_only_hint.clone() } else { String::new() },
            }
        } else {
            AgentSettingsEntry {
                section: AgentSettingsSection::Model,
                label: "模型".to_string(),
                current_label: "宿主未提供已启用的模型".to_string(),
                enabled: false,
                hint: "宿主未提供已启用的模型".to_string(),
            }
        };
        let thinking_entry = AgentSettingsEntry {
            section: AgentSettingsSection::Thinking,
            label: "思考强度".to_string(),
            current_label: settings.selected_thinking_label(),
            enabled: !read_only,
            hint: if read_only { read_only_hint } else { String::new() },
        };
        vec![model_entry, thinking_entry]
    }

    /// Options for the Agent model submenu. `model_id == None` follows the global default;
    /// only host-enabled models are offered. A selected-but-disabled/unknown model is shown as
    /// a disabled row so it can be safely reset to the default.
    pub fn context_model_options(&self) -> Vec<AgentModelOption> {
        if !self
            .context_agent_settings()
            .into_iter()
            .any(|entry| entry.section == AgentSettingsSection::Model && entry.enabled)
        {
            return Vec::new();
        }
        if let Some(node_id) = self.context_judge_target() {
            let Some(node) = self.props.document.node(&node_id) else {
                return Vec::new();
            };
            let NodeKind::Judge { model_ref, .. } = &node.kind else {
                return Vec::new();
            };
            let mut options = vec![AgentModelOption {
                model_id: None,
                label: "跟随全局默认".to_string(),
                upstream_id: None,
                selected: model_ref.is_none(),
                enabled: true,
                hint: "不显式指定模型，使用全局默认模型".to_string(),
            }];
            for model in &self.props.judge_models {
                if !model.enabled {
                    continue;
                }
                options.push(AgentModelOption {
                    model_id: Some(model.id.clone()),
                    label: model_display_label(model),
                    upstream_id: Some(model.model_id.clone()),
                    selected: model_ref.as_deref() == Some(model.id.as_str()),
                    enabled: true,
                    hint: String::new(),
                });
            }
            if let Some(selected_id) = model_ref.as_deref() {
                let selected_enabled =
                    self.props.judge_models.iter().any(|model| model.enabled && model.id == selected_id);
                if !selected_enabled
                    && !options.iter().any(|option| option.model_id.as_deref() == Some(selected_id))
                {
                    let (label, upstream_id, hint) =
                        match self.props.judge_models.iter().find(|model| model.id == selected_id) {
                            Some(model) => (
                                model_display_label(model),
                                Some(model.model_id.clone()),
                                "当前选择的模型不可用，请选择其他模型或跟随全局默认".to_string(),
                            ),
                            None => (
                                format!("未知模型（{selected_id}）"),
                                None,
                                "当前选择的模型不在宿主提供的模型列表中，请重新选择".to_string(),
                            ),
                        };
                    options.push(AgentModelOption {
                        model_id: Some(selected_id.to_string()),
                        label,
                        upstream_id,
                        selected: true,
                        enabled: false,
                        hint,
                    });
                }
            }
            return options;
        }
        let Some((_node_id, conversation_id)) = self.context_agent_target() else {
            return Vec::new();
        };
        let Some(settings) = self.conversation_settings(&conversation_id) else {
            return Vec::new();
        };
        let mut options = vec![AgentModelOption {
            model_id: None,
            label: "跟随全局默认".to_string(),
            upstream_id: None,
            selected: settings.selected_model.is_none(),
            enabled: true,
            hint: "不显式指定模型，使用全局/pi 默认模型".to_string(),
        }];
        for model in &settings.models {
            if !model.enabled {
                continue;
            }
            options.push(AgentModelOption {
                model_id: Some(model.id.clone()),
                label: model_display_label(model),
                upstream_id: Some(model.model_id.clone()),
                selected: settings.selected_model.as_deref() == Some(model.id.as_str()),
                enabled: true,
                hint: String::new(),
            });
        }
        if let Some(selected_id) = settings.selected_model.as_deref() {
            let selected_enabled =
                settings.models.iter().any(|model| model.enabled && model.id == selected_id);
            if !selected_enabled
                && !options.iter().any(|option| option.model_id.as_deref() == Some(selected_id))
            {
                let (label, upstream_id, hint) =
                    match settings.models.iter().find(|model| model.id == selected_id) {
                        Some(model) => (
                            model_display_label(model),
                            Some(model.model_id.clone()),
                            "当前选择的模型未启用，请选择已启用模型或跟随全局默认".to_string(),
                        ),
                        None => (
                            format!("未知模型（{selected_id}）"),
                            None,
                            "当前选择的模型不在宿主提供的模型列表中，请重新选择".to_string(),
                        ),
                    };
                options.push(AgentModelOption {
                    model_id: Some(selected_id.to_string()),
                    label,
                    upstream_id,
                    selected: true,
                    enabled: false,
                    hint,
                });
            }
        }
        options
    }

    /// Options for the Agent thinking-strength submenu: default plus the seven shared
    /// `ThinkingLevel` labels. When an explicit model is selected, unsupported levels are
    /// disabled with a Chinese hint derived from its `reasoning_levels`.
    pub fn context_thinking_options(&self) -> Vec<AgentThinkingOption> {
        if !self
            .context_agent_settings()
            .into_iter()
            .any(|entry| entry.section == AgentSettingsSection::Thinking && entry.enabled)
        {
            return Vec::new();
        }
        let Some((_node_id, conversation_id)) = self.context_agent_target() else {
            return Vec::new();
        };
        let Some(settings) = self.conversation_settings(&conversation_id) else {
            return Vec::new();
        };
        let selected_raw = settings.selected_thinking.as_deref();
        let mut options = vec![AgentThinkingOption {
            level: None,
            label: "默认".to_string(),
            selected: selected_raw.is_none(),
            enabled: true,
            hint: "清除显式思考强度，跟随模型/全局默认".to_string(),
        }];
        for level in ThinkingLevel::ALL {
            let (enabled, hint) = match settings.selected_model.as_deref() {
                None => (true, String::new()),
                Some(model_id) => match settings.models.iter().find(|model| model.id == model_id) {
                    None => (
                        false,
                        format!(
                            "当前模型不在宿主提供的模型列表中，无法确定是否支持「{}」档位",
                            level.label_zh()
                        ),
                    ),
                    Some(model) => {
                        let label = model_display_label(model);
                        if model.reasoning_levels.contains(&level) {
                            (true, String::new())
                        } else if model.reasoning_levels.is_empty() {
                            (false, format!("当前模型「{label}」不支持思考强度档位"))
                        } else {
                            (false, format!("当前模型「{label}」不支持「{}」档位", level.label_zh()))
                        }
                    }
                },
            };
            options.push(AgentThinkingOption {
                level: Some(level),
                label: level.label_zh().to_string(),
                selected: selected_raw == Some(level.as_str()),
                enabled,
                hint,
            });
        }
        options
    }

    /// Currently expanded Agent settings submenu, if any.
    pub fn agent_settings_section(&self) -> Option<AgentSettingsSection> {
        self.context_menu.as_ref()?;
        self.settings_submenu
    }

    pub fn close_agent_settings_menu(&mut self) {
        if self.settings_submenu.is_some() {
            self.bump_transition();
        }
        self.settings_submenu = None;
    }

    /// Expand the model or thinking submenu for the currently open Agent context menu.
    /// Disabled entries (read-only, missing settings, or no usable options) reject expansion.
    pub fn open_agent_settings_menu(&mut self, section: AgentSettingsSection) -> bool {
        let Some(entry) = self.context_agent_settings().into_iter().find(|entry| entry.section == section)
        else {
            return false;
        };
        if !entry.enabled {
            return false;
        }
        let has_options = match section {
            AgentSettingsSection::Model => !self.context_model_options().is_empty(),
            AgentSettingsSection::Thinking => !self.context_thinking_options().is_empty(),
        };
        if !has_options {
            return false;
        }
        self.settings_submenu = Some(section);
        self.bump_transition();
        true
    }

    /// Choose a model from the opened Agent context menu. Emits `SetAgentModel` only when the
    /// host injected settings, the target is an Agent, the choice actually changes, and the
    /// requested model is enabled. The document and settings projection are not mutated.
    pub fn choose_context_model(&mut self, model_id: Option<String>) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(entry) = self
            .context_agent_settings()
            .into_iter()
            .find(|entry| entry.section == AgentSettingsSection::Model)
        else {
            return false;
        };
        if !entry.enabled {
            return false;
        }
        let Some(option) =
            self.context_model_options().into_iter().find(|option| option.model_id == model_id)
        else {
            return false;
        };
        if !option.enabled {
            return false;
        }
        if let Some(node_id) = self.context_judge_target() {
            let current = self.props.document.node(&node_id).and_then(|node| match &node.kind {
                NodeKind::Judge { model_ref, .. } => Some(model_ref.clone()),
                _ => None,
            });
            if current.as_ref().is_some_and(|current| current == &model_id) {
                self.close_context_menu();
                return false;
            }
            self.context_menu = None;
            self.settings_submenu = None;
            self.emit_intent(WorkflowIntent::SetJudgeModel { node_id, model_id });
            return true;
        }
        let Some((node_id, conversation_id)) = self.context_agent_target() else {
            return false;
        };
        let is_current = self
            .conversation_settings(&conversation_id)
            .is_some_and(|settings| settings.selected_model == model_id);
        if is_current {
            self.close_context_menu();
            return false;
        }
        self.context_menu = None;
        self.settings_submenu = None;
        self.emit_intent(WorkflowIntent::SetAgentModel { node_id, conversation_id, model_id });
        true
    }

    /// Choose a thinking level from the opened Agent context menu. Emits `SetAgentThinking`
    /// only when the entry is enabled, the option exists and is supported by the selected
    /// model (or default model), and the explicit choice actually changes.
    pub fn choose_context_thinking(&mut self, thinking_level: Option<ThinkingLevel>) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(entry) = self
            .context_agent_settings()
            .into_iter()
            .find(|entry| entry.section == AgentSettingsSection::Thinking)
        else {
            return false;
        };
        if !entry.enabled {
            return false;
        }
        let Some((node_id, conversation_id)) = self.context_agent_target() else {
            return false;
        };
        let Some(option) =
            self.context_thinking_options().into_iter().find(|option| option.level == thinking_level)
        else {
            return false;
        };
        if !option.enabled {
            return false;
        }
        let is_current = self.conversation_settings(&conversation_id).is_some_and(|settings| {
            settings.selected_thinking.as_deref() == thinking_level.map(ThinkingLevel::as_str)
        });
        if is_current {
            self.close_context_menu();
            return false;
        }
        self.context_menu = None;
        self.settings_submenu = None;
        self.emit_intent(WorkflowIntent::SetAgentThinking { node_id, conversation_id, thinking_level });
        true
    }

    pub fn invoke_context_action(&mut self, action: ContextAction) -> bool {
        let Some(menu) = self.context_menu.clone() else {
            return false;
        };
        let node_id = menu.node_id;
        self.context_menu = None;
        self.settings_submenu = None;
        match action {
            ContextAction::SetLeader => self.set_leader(&node_id),
            ContextAction::ToggleBypass => self.toggle_bypass(&node_id),
            ContextAction::Rename => {
                let Some(name) = self.props.document.node(&node_id).map(|node| node.name.clone()) else {
                    return false;
                };
                if self.open_inspector_for(&node_id) {
                    self.begin_edit_field(InspectorFieldKey::Name, name, TextValueKind::Text)
                } else {
                    false
                }
            }
            ContextAction::Delete => self.delete_node(&node_id),
            ContextAction::OpenInspector => self.open_inspector_for(&node_id),
        }
    }

    pub fn open_palette(&mut self, world_position: Point, screen_position: Point) -> bool {
        if !self.props.editable {
            return false;
        }
        self.palette = Some(PaletteState { world_position, screen_position, query: String::new() });
        self.context_menu = None;
        self.settings_submenu = None;
        self.bump_transition();
        true
    }

    pub fn close_palette(&mut self) {
        if self.palette.is_some() {
            self.bump_transition();
        }
        self.palette = None;
    }

    pub fn set_palette_query(&mut self, query: impl Into<String>) {
        if let Some(palette) = &mut self.palette {
            palette.query = query.into();
        }
    }

    pub fn palette_query(&self) -> &str {
        self.palette.as_ref().map(|palette| palette.query.as_str()).unwrap_or("")
    }

    pub fn palette_entries(&self) -> Vec<NodeTypeDescriptor> {
        palette_entries(&self.props.registry, self.palette_query())
    }

    pub fn create_node_from_palette(&mut self, type_id: &NodeTypeId) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(palette) = self.palette.clone() else {
            return false;
        };
        if self.props.registry.get(type_id).is_none() {
            return false;
        }
        self.emit_intent(WorkflowIntent::CreateNode {
            type_id: type_id.clone(),
            position: palette.world_position,
            conversation_id: None,
        });
        self.palette = None;
        true
    }

    pub fn begin_node_drag(&mut self, node_id: &NodeId, pointer_world: Point) -> bool {
        if !self.props.editable {
            return false;
        }
        let Some(node) = self.props.document.node(node_id) else {
            return false;
        };
        let position = self
            .scene
            .borrow()
            .node(node_id)
            .map(|node| node.rect)
            .map(|rect| Point::new(rect.x, rect.y))
            .unwrap_or(node.position);
        let group: Vec<NodeId> = match &self.props.selection {
            FlowSelection::Nodes(node_ids) if node_ids.contains(node_id) => node_ids.clone(),
            _ => vec![node_id.clone()],
        };
        let others: Vec<(NodeId, Point)> = group
            .into_iter()
            .filter(|id| id != node_id)
            .filter_map(|id| self.props.document.node(&id).map(|node| (id.clone(), node.position)))
            .collect();
        self.drag = Some(DragState::Node {
            node_id: node_id.clone(),
            offset: Point::new(pointer_world.x - position.x, pointer_world.y - position.y),
            moved: false,
            position,
            press_pointer: pointer_world,
            initial_position: position,
            others,
        });
        self.link_hover = None;
        true
    }

    pub fn begin_link_drag(&mut self, from: PortRef, pointer_world: Point) -> bool {
        if !self.props.editable {
            return false;
        }
        let valid =
            self.scene.borrow().node(&from.node_id).and_then(|node| node.output(&from.port)).is_some();
        if !valid {
            return false;
        }
        self.drag = Some(DragState::Link { from, pointer_world });
        self.link_hover = None;
        true
    }

    pub fn begin_pan(&mut self, pointer_screen: Point) -> bool {
        self.drag = Some(DragState::Pan { start_screen: pointer_screen, start_viewport: self.viewport });
        self.link_hover = None;
        true
    }

    pub fn update_pan(&mut self, pointer_screen: Point) -> bool {
        let Some(DragState::Pan { start_screen, start_viewport }) = self.drag.clone() else {
            return false;
        };
        let delta_x = pointer_screen.x - start_screen.x;
        let delta_y = pointer_screen.y - start_screen.y;
        self.viewport = Viewport {
            x: start_viewport.x + delta_x,
            y: start_viewport.y + delta_y,
            zoom: start_viewport.zoom,
        };
        true
    }

    /// Update the active node/link drag from a world-space pointer.
    pub fn move_drag(&mut self, pointer_world: Point) -> bool {
        match self.drag.clone() {
            Some(DragState::Node {
                node_id,
                offset,
                moved,
                position,
                press_pointer,
                initial_position,
                others,
            }) => {
                let next = Point::new(pointer_world.x - offset.x, pointer_world.y - offset.y);
                if !moved {
                    let zoom = self.viewport.zoom.max(0.01);
                    let threshold = NODE_DRAG_THRESHOLD_PX / zoom;
                    let dx = pointer_world.x - press_pointer.x;
                    let dy = pointer_world.y - press_pointer.y;
                    if dx * dx + dy * dy < threshold * threshold {
                        return false;
                    }
                    self.drag = Some(DragState::Node {
                        node_id: node_id.clone(),
                        offset,
                        moved: true,
                        position: next,
                        press_pointer,
                        initial_position,
                        others: others.clone(),
                    });
                    {
                        let mut scene = self.scene.borrow_mut();
                        scene.move_node(&node_id, next);
                        let delta_x = next.x - initial_position.x;
                        let delta_y = next.y - initial_position.y;
                        for (other_id, initial) in &others {
                            scene.move_node(other_id, Point::new(initial.x + delta_x, initial.y + delta_y));
                        }
                    }
                    return true;
                }
                if (next.x - position.x).abs() < 0.0001 && (next.y - position.y).abs() < 0.0001 {
                    return false;
                }
                self.drag = Some(DragState::Node {
                    node_id: node_id.clone(),
                    offset,
                    moved: true,
                    position: next,
                    press_pointer,
                    initial_position,
                    others: others.clone(),
                });
                {
                    let mut scene = self.scene.borrow_mut();
                    scene.move_node(&node_id, next);
                    let delta_x = next.x - initial_position.x;
                    let delta_y = next.y - initial_position.y;
                    for (other_id, initial) in &others {
                        scene.move_node(other_id, Point::new(initial.x + delta_x, initial.y + delta_y));
                    }
                }
                true
            }
            Some(DragState::Link { from, .. }) => {
                self.drag = Some(DragState::Link { from: from.clone(), pointer_world });
                let target = self.input_port_at_world(pointer_world);
                self.link_hover = target.map(|port| {
                    let check = check_connection(&self.props.document, &self.props.registry, &from, &port);
                    (port, check)
                });
                true
            }
            _ => false,
        }
    }

    fn input_port_at_world(&self, world: Point) -> Option<PortRef> {
        let scene = self.scene.borrow();
        let radius = PORT_HIT_RADIUS_PX / self.viewport.zoom.max(0.01);
        let mut best: Option<(f32, PortRef)> = None;
        for node in &scene.nodes {
            for port in &node.inputs {
                let dx = port.center.x - world.x;
                let dy = port.center.y - world.y;
                let distance = dx * dx + dy * dy;
                if distance <= radius * radius
                    && best.as_ref().is_none_or(|(best_distance, _)| distance < *best_distance)
                {
                    best = Some((distance, port.port.clone()));
                }
            }
        }
        best.map(|(_, port)| port)
    }

    /// Finish an active drag. Node moves and valid link drops emit an intent and return it.
    pub fn finish_drag(&mut self) -> Option<WorkflowIntent> {
        let drag = self.drag.take()?;
        let result = match drag {
            DragState::Node { node_id, moved, position, initial_position, others, .. } => {
                let changed = (position.x - initial_position.x).abs() > 0.0001
                    || (position.y - initial_position.y).abs() > 0.0001;
                if moved && changed {
                    let mut moves = vec![(node_id.clone(), position)];
                    let delta_x = position.x - initial_position.x;
                    let delta_y = position.y - initial_position.y;
                    for (other_id, initial) in others {
                        moves.push((other_id, Point::new(initial.x + delta_x, initial.y + delta_y)));
                    }
                    let intent = if moves.len() > 1 {
                        WorkflowIntent::MoveNodes { moves }
                    } else {
                        WorkflowIntent::MoveNode { node_id, position }
                    };
                    self.emit_intent(intent.clone());
                    Some(intent)
                } else {
                    None
                }
            }
            DragState::Link { from, .. } => match self.link_hover.clone() {
                Some((to, ConnectionCheck::Valid)) => {
                    let intent = WorkflowIntent::ConnectEdge { from, to };
                    self.emit_intent(intent.clone());
                    Some(intent)
                }
                _ => None,
            },
            DragState::Cut { start_screen, end_screen } => self.finish_cut_drag(start_screen, end_screen),
            DragState::Marquee { start_world, current_world } => {
                let nodes = self.nodes_in_marquee(start_world, current_world);
                let selection = FlowSelection::nodes(nodes);
                let emit = !matches!(selection, FlowSelection::None);
                if self.props.selection != selection {
                    self.props.selection = selection.clone();
                    self.inspector_open = false;
                    self.editing = None;
                    self.pending_loader_type = None;
                    self.inspector_errors.clear();
                    self.bump_transition();
                }
                if emit {
                    let intent = WorkflowIntent::Select { selection };
                    self.emit_intent(intent.clone());
                    Some(intent)
                } else {
                    None
                }
            }
            DragState::Pan { .. } => None,
        };
        self.link_hover = None;
        result
    }

    pub fn cancel_drag(&mut self) {
        let was_node = matches!(self.drag, Some(DragState::Node { .. }));
        self.drag = None;
        self.link_hover = None;
        if was_node {
            *self.scene.borrow_mut() = DerivedScene::build(&self.props.document, &self.props.registry);
        }
    }

    pub fn node_status(&self, node_id: &NodeId) -> NodeRunStatus {
        let Some(node) = self.props.document.node(node_id) else {
            return NodeRunStatus::Idle;
        };
        if !node.enabled {
            return NodeRunStatus::Bypassed;
        }
        self.props.overlay.node_status(node_id)
    }

    pub fn edge_status(&self, edge_id: &EdgeId) -> crate::model::EdgeRunStatus {
        use crate::model::EdgeRunStatus;
        if let Some(status) = self.props.overlay.edge_status(edge_id) {
            return status;
        }
        let Some(edge) = self.props.document.edge(edge_id) else {
            return EdgeRunStatus::Idle;
        };
        let derive = |status: NodeRunStatus| match status {
            NodeRunStatus::Running | NodeRunStatus::WaitingForUser => EdgeRunStatus::Active,
            NodeRunStatus::Completed => EdgeRunStatus::Completed,
            NodeRunStatus::Skipped | NodeRunStatus::Bypassed => EdgeRunStatus::Skipped,
            NodeRunStatus::Failed => EdgeRunStatus::Failed,
            NodeRunStatus::Interrupted => EdgeRunStatus::Interrupted,
            _ => EdgeRunStatus::Idle,
        };
        let target = derive(self.node_status(&edge.to.node_id));
        if target != EdgeRunStatus::Idle { target } else { derive(self.node_status(&edge.from.node_id)) }
    }

    pub fn port_status(&self, port: &PortRef) -> NodeRunStatus {
        self.props.overlay.port_status(port).unwrap_or_else(|| self.node_status(&port.node_id))
    }

    pub fn ghost_markers(&self) -> Vec<GhostMarker> {
        let limit = self.props.ghost_limit;
        let mut by_agent: Vec<(NodeId, Vec<String>)> = Vec::new();
        for activity in &self.props.subagent_activities {
            let Some(node) = self.props.document.node(&activity.agent_node_id) else {
                continue;
            };
            if !node.kind.is_agent() {
                continue;
            }
            if let Some((_, names)) = by_agent.iter_mut().find(|(id, _)| id == &activity.agent_node_id) {
                names.extend(activity.names.iter().cloned());
            } else {
                by_agent.push((activity.agent_node_id.clone(), activity.names.clone()));
            }
        }
        by_agent
            .into_iter()
            .filter_map(|(agent_node_id, names)| {
                if names.is_empty() {
                    return None;
                }
                let total = names.len();
                let shown: Vec<String> = names.into_iter().take(limit).collect();
                let overflow = total.saturating_sub(shown.len());
                Some(GhostMarker { agent_node_id, names: shown, overflow })
            })
            .collect()
    }

    pub fn palette_state(&self) -> Option<(&Point, &Point, &str)> {
        self.palette
            .as_ref()
            .map(|palette| (&palette.world_position, &palette.screen_position, palette.query.as_str()))
    }

    pub fn context_menu_state(&self) -> Option<(&NodeId, &Point)> {
        self.context_menu.as_ref().map(|menu| (&menu.node_id, &menu.screen_position))
    }

    pub fn link_draft(&self) -> Option<(&PortRef, Point)> {
        match &self.drag {
            Some(DragState::Link { from, pointer_world }) => Some((from, *pointer_world)),
            _ => None,
        }
    }

    pub fn node_drag_position(&self) -> Option<(&NodeId, Point)> {
        match &self.drag {
            Some(DragState::Node { node_id, position, .. }) => Some((node_id, *position)),
            _ => None,
        }
    }

    pub fn is_panning(&self) -> bool {
        matches!(self.drag, Some(DragState::Pan { .. }))
    }

    pub fn marquee_screen_rect(&self) -> Option<(Point, Point)> {
        let DragState::Marquee { start_world, current_world } = self.drag.as_ref()? else {
            return None;
        };
        Some((world_to_screen(&self.viewport, *start_world), world_to_screen(&self.viewport, *current_world)))
    }

    fn marquee_bounds(&self, start_world: Point, current_world: Point) -> (f32, f32, f32, f32) {
        (
            start_world.x.min(current_world.x),
            start_world.y.min(current_world.y),
            start_world.x.max(current_world.x),
            start_world.y.max(current_world.y),
        )
    }

    fn nodes_in_marquee(&self, start_world: Point, current_world: Point) -> Vec<NodeId> {
        let (left, top, right, bottom) = self.marquee_bounds(start_world, current_world);
        let scene = self.scene.borrow();
        scene
            .nodes
            .iter()
            .filter(|node| {
                node.rect.right() >= left
                    && node.rect.x <= right
                    && node.rect.bottom() >= top
                    && node.rect.y <= bottom
            })
            .map(|node| node.node_id.clone())
            .collect()
    }

    pub fn node_in_marquee(&self, node_id: &NodeId) -> bool {
        let Some(DragState::Marquee { start_world, current_world }) = self.drag.as_ref() else {
            return false;
        };
        let (left, top, right, bottom) = self.marquee_bounds(*start_world, *current_world);
        let scene = self.scene.borrow();
        scene.node(node_id).is_some_and(|node| {
            node.rect.right() >= left
                && node.rect.x <= right
                && node.rect.bottom() >= top
                && node.rect.y <= bottom
        })
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn scene_world_bounds(&self) -> Option<crate::geometry::WorldRect> {
        self.scene.borrow().world_bounds()
    }

    /// Cached scene cardinality `(nodes, edges)` used by tests and lightweight host diagnostics.
    pub fn scene_stats(&self) -> (usize, usize) {
        let scene = self.scene.borrow();
        (scene.nodes.len(), scene.edges.len())
    }

    pub fn world_to_local(&self, world: Point) -> Point {
        crate::geometry::world_to_screen(&self.viewport, world)
    }

    pub fn local_to_world(&self, local: Point) -> Point {
        screen_to_world(&self.viewport, local)
    }

    /// Primary-button press handling shared by `WorkflowMapView::on_mouse_down` and headless
    /// interaction tests. `local` is in canvas screen coordinates; `click_count` follows GPUI
    /// (2 means double-click). Returns only the palette request that needs window/input setup.
    pub fn pointer_down_primary(&mut self, local: Point, click_count: usize) -> PrimaryPress {
        self.context_menu = None;
        self.settings_submenu = None;
        self.palette = None;
        let hit = self.hit_test(local);
        if click_count >= 2 && matches!(hit, HitTarget::Empty) {
            return PrimaryPress::OpenPalette { world: self.local_to_world(local), screen: local };
        }
        match hit {
            HitTarget::Port(port) => {
                self.select(FlowSelection::Node(port.node_id.clone()));
                let world = self.local_to_world(local);
                self.begin_link_drag(port, world);
            }
            HitTarget::Node(node_id) => {
                let keep_group = matches!(&self.props.selection, FlowSelection::Nodes(_))
                    && self.props.selection.contains_node(&node_id);
                if !keep_group || click_count >= 2 {
                    self.select(FlowSelection::Node(node_id.clone()));
                }
                if click_count >= 2 {
                    let node = self.props.document.node(&node_id).cloned();
                    if let Some(node) = node {
                        if node.conversation_id().is_some() {
                            self.open_conversation(&node_id);
                        } else {
                            self.open_inspector_for(&node_id);
                        }
                    }
                } else if self.props.editable {
                    let world = self.local_to_world(local);
                    self.begin_node_drag(&node_id, world);
                }
            }
            HitTarget::Edge(edge_id) => {
                self.select(FlowSelection::Edge(edge_id));
            }
            HitTarget::Empty => {
                self.select(FlowSelection::None);
                self.clear_focus();
                let world = self.local_to_world(local);
                self.drag = Some(DragState::Marquee { start_world: world, current_world: world });
                self.link_hover = None;
            }
        }
        PrimaryPress::Handled
    }

    /// Secondary-button press on empty canvas starts panning; over a node/edge it returns false
    /// so the view can open its context menu instead.
    pub fn pointer_down_secondary(&mut self, local: Point) -> bool {
        if !matches!(self.hit_test(local), HitTarget::Empty) {
            return false;
        }
        self.context_menu = None;
        self.settings_submenu = None;
        self.palette = None;
        self.begin_pan(local)
    }

    /// Pointer movement in canvas screen coordinates for pan/link/node drags.
    pub fn pointer_move(&mut self, local: Point) -> bool {
        if let Some(DragState::Cut { start_screen, end_screen }) = self.drag.clone() {
            if (local.x - end_screen.x).abs() < 0.0001 && (local.y - end_screen.y).abs() < 0.0001 {
                return false;
            }
            self.drag = Some(DragState::Cut { start_screen, end_screen: local });
            return true;
        }
        if let Some(DragState::Marquee { start_world, current_world }) = self.drag.clone() {
            let world = self.local_to_world(local);
            if (world.x - current_world.x).abs() < 0.0001 && (world.y - current_world.y).abs() < 0.0001 {
                return false;
            }
            self.drag = Some(DragState::Marquee { start_world, current_world: world });
            return true;
        }
        if self.is_panning() {
            self.update_pan(local)
        } else if self.drag.is_some() {
            let world = self.local_to_world(local);
            self.move_drag(world)
        } else {
            false
        }
    }

    /// Primary-button release in canvas screen coordinates: update the active drag, then finish it.
    pub fn pointer_up(&mut self, local: Point) -> Option<WorkflowIntent> {
        self.drag.as_ref()?;
        if let Some(DragState::Marquee { start_world, .. }) = self.drag.clone() {
            self.drag = Some(DragState::Marquee { start_world, current_world: self.local_to_world(local) });
        } else if let Some(DragState::Cut { start_screen, .. }) = self.drag.clone() {
            self.drag = Some(DragState::Cut { start_screen, end_screen: local });
        } else if self.is_panning() {
            self.update_pan(local);
        } else {
            let world = self.local_to_world(local);
            self.move_drag(world);
        }
        self.finish_drag()
    }

    /// 开始 Ctrl+右键切断拖动：记录屏幕坐标，释放时删除路径穿过的所有连线。
    pub fn begin_cut_drag(&mut self, local: Point) {
        if !self.props.editable {
            return;
        }
        self.drag = Some(DragState::Cut { start_screen: local, end_screen: local });
        self.link_hover = None;
    }

    /// 当前切断线的屏幕坐标，用于绘制危险色虚线。
    pub fn cut_drag_line(&self) -> Option<(Point, Point)> {
        match self.drag {
            Some(DragState::Cut { start_screen, end_screen }) => Some((start_screen, end_screen)),
            _ => None,
        }
    }

    fn finish_cut_drag(&mut self, start_screen: Point, end_screen: Point) -> Option<WorkflowIntent> {
        if !self.props.editable {
            return None;
        }
        let start = self.local_to_world(start_screen);
        let end = self.local_to_world(end_screen);
        if (end.x - start.x).abs() < 0.001 && (end.y - start.y).abs() < 0.001 {
            return None;
        }
        let cut_edges: Vec<EdgeId> = {
            let scene = self.scene.borrow();
            scene
                .edges
                .iter()
                .filter(|curve| cut_line_hits_edge(start, end, curve))
                .map(|curve| curve.edge_id.clone())
                .collect()
        };
        let mut last = None;
        for edge_id in cut_edges {
            if matches!(&self.props.selection, FlowSelection::Edge(selected) if selected == &edge_id) {
                self.props.selection = FlowSelection::None;
            }
            let intent = WorkflowIntent::DeleteEdge { edge_id };
            self.emit_intent(intent.clone());
            last = Some(intent);
        }
        last
    }
}

fn cut_line_hits_edge(start: Point, end: Point, curve: &crate::geometry::EdgeCurve) -> bool {
    const STEPS: usize = 24;
    let mut previous = curve.start;
    for step in 1..=STEPS {
        let current = curve.point_at(step as f32 / STEPS as f32);
        if segments_intersect(start, end, previous, current) {
            return true;
        }
        previous = current;
    }
    false
}

fn segments_intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    let cross = |p: Point, q: Point, r: Point| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    let eps = 0.001_f32;
    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
    {
        return true;
    }
    let on_segment = |p: Point, q: Point, r: Point| {
        r.x >= p.x.min(q.x) - eps
            && r.x <= p.x.max(q.x) + eps
            && r.y >= p.y.min(q.y) - eps
            && r.y <= p.y.max(q.y) + eps
    };
    (d1.abs() <= eps && on_segment(c, d, a))
        || (d2.abs() <= eps && on_segment(c, d, b))
        || (d3.abs() <= eps && on_segment(a, b, c))
        || (d4.abs() <= eps && on_segment(a, b, d))
}

fn parse_loader_type(slug: &str) -> Option<LoaderType> {
    match slug {
        "prompt" => Some(LoaderType::Prompt),
        "file" => Some(LoaderType::File),
        "skill" => Some(LoaderType::Skill),
        "mcp" => Some(LoaderType::Mcp),
        _ => None,
    }
}

fn loader_type_slug(loader_type: LoaderType) -> &'static str {
    match loader_type {
        LoaderType::Prompt => "prompt",
        LoaderType::File => "file",
        LoaderType::Skill => "skill",
        LoaderType::Mcp => "mcp",
    }
}

fn normalise_viewport(viewport: Viewport) -> Viewport {
    Viewport {
        x: if viewport.x.is_finite() { viewport.x } else { 0.0 },
        y: if viewport.y.is_finite() { viewport.y } else { 0.0 },
        zoom: clamp_zoom(viewport.zoom),
    }
}
