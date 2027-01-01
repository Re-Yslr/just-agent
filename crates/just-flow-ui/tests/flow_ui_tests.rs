//! End-to-end state/controller tests for the JA-14 native workflow map UI.
//! These tests run headless and never open a GPUI window or touch storage.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use just_flow_core::{
    ConversationId, EdgeId, FlowEdge, FlowNode, LoaderConfig, LoaderType, NodeCategory, NodeId, NodeKind,
    NodeRunStatus, NodeTypeDescriptor, NodeTypeId, NodeTypeRegistry, Point, PortDataType, PortDescriptor,
    PortRef, RunStatus, Viewport, WorkflowDocument,
};
use just_flow_ui::{
    ConnectionCheck, ContextAction, ContextActionItem, ConversationOption, EdgeCurve, EdgeRunStatus,
    FlowSelection, HitTarget, InspectorField, InspectorFieldKey, InspectorModel, MAX_ZOOM, MIN_ZOOM,
    PrimaryPress, RunOverlay, SubagentActivity, TextValueKind, WorkflowIntent, WorkflowMapHost,
    WorkflowMapProps, WorkflowMapState, context_actions_for, geometry_for_node, measure_layout,
    palette_entries,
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

fn builtin() -> NodeTypeRegistry {
    NodeTypeRegistry::builtin()
}

fn n(id: &str, name: &str, kind: NodeKind, x: f32, y: f32) -> FlowNode {
    FlowNode::new(id, name, kind).with_position(Point::new(x, y))
}

fn relay(id: &str, name: &str, x: f32, y: f32) -> FlowNode {
    n(id, name, NodeKind::relay(), x, y)
}

fn agent(id: &str, name: &str, conversation: &str, x: f32, y: f32) -> FlowNode {
    n(id, name, NodeKind::agent(conversation), x, y)
}

fn doc(nodes: Vec<FlowNode>, edges: Vec<FlowEdge>) -> WorkflowDocument {
    let mut document = WorkflowDocument::new();
    document.nodes = nodes;
    document.edges = edges;
    document
}

fn plugin_descriptor(
    type_id: &str,
    name: &str,
    description: &str,
    schema: serde_json::Value,
) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        type_id: NodeTypeId::from(type_id),
        name: name.to_string(),
        description: description.to_string(),
        category: NodeCategory::Plugin,
        inputs: vec![PortDescriptor::new("input", PortDataType::Flow)],
        outputs: vec![PortDescriptor::new("output", PortDataType::Flow)],
        params_schema: schema,
        bypassable: false,
    }
}

fn state(document: WorkflowDocument) -> WorkflowMapState {
    WorkflowMapState::from_document(document, builtin())
}

fn state_with_registry(
    document: WorkflowDocument,
    registry: NodeTypeRegistry,
) -> (WorkflowMapState, Arc<RecordingHost>) {
    let host = Arc::new(RecordingHost::default());
    let host_handle: Arc<dyn WorkflowMapHost> = host.clone();
    let state = WorkflowMapState::new(WorkflowMapProps::new(document, registry)).with_host(host_handle);
    (state, host)
}

#[test]
fn motion_epoch_advances_on_surface_changes_and_reduce_motion_disables_specs() {
    use just_ui::motion::MotionSpeed;

    let mut state = state(doc(vec![relay("relay-1", "Relay", 0.0, 0.0)], vec![]));
    let initial = state.transition_epoch();
    let spec = state.reveal_spec(MotionSpeed::Normal, 4.0).expect("motion enabled");
    assert_eq!(spec.duration_ms, 180);
    assert_eq!(spec.opacity_at(0.0), 0.0);
    assert_eq!(spec.offset_y_at(0.0), 4.0);
    assert_eq!(spec.opacity_at(1.0), 1.0);
    assert_eq!(spec.offset_y_at(1.0), 0.0);
    assert!(state.motion_enabled());

    let relay_id = NodeId::from("relay-1");
    assert!(state.open_inspector_for(&relay_id));
    let after_open = state.transition_epoch();
    assert!(after_open > initial);
    assert_eq!(state.reveal_spec(MotionSpeed::Normal, 0.0).unwrap().duration_ms, 180);
    state.close_inspector();
    assert!(state.transition_epoch() > after_open);

    let before_menu = state.transition_epoch();
    assert!(state.open_context_menu(relay_id.clone(), Point::new(20.0, 20.0)));
    assert!(state.transition_epoch() > before_menu);
    let after_menu = state.transition_epoch();
    state.close_context_menu();
    assert!(state.transition_epoch() > after_menu);

    let before_palette = state.transition_epoch();
    assert!(state.open_palette(Point::new(80.0, 80.0), Point::new(120.0, 120.0)));
    assert!(state.transition_epoch() > before_palette);
    let after_palette = state.transition_epoch();
    state.set_palette_query("loader");
    assert_eq!(state.transition_epoch(), after_palette, "typing must not replay animations");
    state.close_palette();
    assert!(state.transition_epoch() > after_palette);

    state.apply_reduce_motion(true);
    assert!(!state.motion_enabled());
    assert!(state.reveal_spec(MotionSpeed::Fast, 0.0).is_none());
    assert!(state.reveal_spec(MotionSpeed::Normal, 4.0).is_none());
    state.apply_reduce_motion(false);
    assert!(state.motion_enabled());
    assert!(state.reveal_spec(MotionSpeed::Fast, 0.0).is_some());
}

fn apply_last_update(state: &mut WorkflowMapState) {
    let intents = state.drain_intents();
    let (node_id, kind) = intents
        .iter()
        .rev()
        .find_map(|intent| match intent {
            WorkflowIntent::UpdateNodeConfig { node_id, kind } => Some((node_id.clone(), kind.clone())),
            _ => None,
        })
        .expect("expected UpdateNodeConfig intent");
    let mut document = state.document().clone();
    let node = document.nodes.iter_mut().find(|node| node.id == node_id).expect("node to update");
    node.kind = kind;
    state.apply_document(document);
}

fn pending_update_kind(state: &WorkflowMapState) -> Option<NodeKind> {
    state.pending_intents().iter().rev().find_map(|intent| match intent {
        WorkflowIntent::UpdateNodeConfig { kind, .. } => Some(kind.clone()),
        _ => None,
    })
}

fn loader_config_value(config: &LoaderConfig) -> &str {
    match config {
        LoaderConfig::Prompt { text } => text,
        LoaderConfig::File { path } => path,
        LoaderConfig::Skill { skill_id } => skill_id,
        LoaderConfig::Mcp { mcp_id } => mcp_id,
    }
}

fn move_intent_count(state: &WorkflowMapState) -> usize {
    state.pending_intents().iter().filter(|intent| matches!(intent, WorkflowIntent::MoveNode { .. })).count()
}

fn find_field<'a>(model: &'a InspectorModel, key: &InspectorFieldKey) -> Option<&'a InspectorField> {
    model.fields.iter().find(|field| match field {
        InspectorField::Text { key: field_key, .. }
        | InspectorField::Bool { key: field_key, .. }
        | InspectorField::Choice { key: field_key, .. } => field_key == key,
    })
}

fn text_meta(
    model: &InspectorModel,
    key: &InspectorFieldKey,
) -> Option<(String, String, TextValueKind, bool)> {
    match find_field(model, key) {
        Some(InspectorField::Text { label, value, kind, required, .. }) => {
            Some((label.clone(), value.clone(), *kind, *required))
        }
        _ => None,
    }
}

fn text_value(model: &InspectorModel, key: &InspectorFieldKey) -> Option<String> {
    text_meta(model, key).map(|(_, value, _, _)| value)
}

fn bool_value(model: &InspectorModel, key: &InspectorFieldKey) -> Option<bool> {
    match find_field(model, key) {
        Some(InspectorField::Bool { value, .. }) => Some(*value),
        _ => None,
    }
}

fn choice_value(model: &InspectorModel, key: &InspectorFieldKey) -> Option<serde_json::Value> {
    match find_field(model, key) {
        Some(InspectorField::Choice { value, .. }) => Some(value.clone()),
        _ => None,
    }
}

fn choice_labels(model: &InspectorModel, key: &InspectorFieldKey) -> Vec<String> {
    match find_field(model, key) {
        Some(InspectorField::Choice { options, .. }) => {
            options.iter().map(|option| option.label.clone()).collect()
        }
        _ => Vec::new(),
    }
}

fn param_key(path: &[&str]) -> InspectorFieldKey {
    InspectorFieldKey::PluginParam(path.iter().map(|segment| (*segment).to_string()).collect())
}

fn action_item(items: &[ContextActionItem], action: ContextAction) -> Option<&ContextActionItem> {
    items.iter().find(|item| item.action == action)
}

#[test]
fn state_viewport_zoom_pan_reveal_and_normalisation() {
    let mut state = state(doc(vec![relay("a", "甲", 100.0, 100.0)], Vec::new()));
    state.set_canvas_size(800.0, 600.0);
    assert_eq!(state.canvas_size(), (800.0, 600.0));
    state.set_canvas_size(-10.0, 0.0);
    assert_eq!(state.canvas_size(), (800.0, 600.0));
    assert_eq!(state.world_to_local(Point::new(100.0, 100.0)), Point::new(100.0, 100.0));
    assert_eq!(state.local_to_world(Point::new(100.0, 100.0)), Point::new(100.0, 100.0));

    let anchor = Point::new(300.0, 200.0);
    let before = state.local_to_world(anchor);
    assert!(state.zoom_at_local(anchor, 2.0));
    assert_eq!(state.viewport().zoom, 2.0);
    let after = state.local_to_world(anchor);
    assert!((after.x - before.x).abs() < 0.001);
    assert!((after.y - before.y).abs() < 0.001);
    assert!(state.zoom_at_local(anchor, 100.0));
    assert_eq!(state.viewport().zoom, MAX_ZOOM);
    assert!(state.zoom_at_local(anchor, 0.0001));
    assert_eq!(state.viewport().zoom, MIN_ZOOM);
    assert!(!state.zoom_at_local(anchor, f32::NAN));
    assert!(!state.zoom_at_local(anchor, 0.0));

    assert!(state.apply_viewport(Viewport { x: 0.0, y: 0.0, zoom: 1.0 }));
    assert!(!state.apply_viewport(Viewport { x: 0.0, y: 0.0, zoom: 1.0 }));
    assert!(state.scroll_zoom(anchor, -120.0));
    let zoomed_in = state.viewport().zoom;
    assert!(zoomed_in > 1.0);
    assert!(state.scroll_zoom(anchor, 120.0));
    assert!(state.viewport().zoom < zoomed_in);

    assert!(state.apply_viewport(Viewport { x: f32::NAN, y: f32::INFINITY, zoom: 99.0 }));
    assert_eq!(state.viewport(), Viewport { x: 0.0, y: 0.0, zoom: MAX_ZOOM });

    let before_pan = state.viewport();
    assert!(state.begin_pan(Point::new(100.0, 100.0)));
    assert!(state.is_panning());
    assert!(state.update_pan(Point::new(150.0, 80.0)));
    let panned = state.viewport();
    assert!((panned.x - before_pan.x - 50.0).abs() < 0.001);
    assert!((panned.y - before_pan.y + 20.0).abs() < 0.001);
    assert_eq!(panned.zoom, before_pan.zoom);
    assert_eq!(state.finish_drag(), None);
    assert!(!state.is_panning());

    state.apply_viewport(Viewport { x: 123.0, y: -99.0, zoom: 1.25 });
    let node_id = NodeId::from("a");
    assert!(state.reveal_node(&node_id));
    let center = geometry_for_node(state.document().node(&node_id).unwrap(), state.registry()).rect.center();
    let screen = state.world_to_local(center);
    assert!((screen.x - 400.0).abs() < 0.001);
    assert!((screen.y - 300.0).abs() < 0.001);
    assert_eq!(state.viewport().zoom, 1.25);
    assert_eq!(state.focused_node(), Some(&node_id));
    state.clear_focus();
    assert!(state.focused_node().is_none());
    assert!(!state.reveal_node(&NodeId::from("missing")));
    assert!(state.focused_node().is_none());
}

#[test]
fn state_hit_test_priorities_selection_and_delete_selected() {
    let a = relay("a", "甲", 0.0, 0.0);
    let b = relay("b", "乙", 360.0, 0.0);
    let edge = FlowEdge::new("e0", PortRef::new("a", "output"), PortRef::new("b", "input"));
    let document = doc(vec![a.clone(), b.clone()], vec![edge.clone()]);
    let mut state = state(document.clone());
    let geometry_a = geometry_for_node(&a, state.registry());
    let geometry_b = geometry_for_node(&b, state.registry());
    let out_a = geometry_a.output("output").unwrap().center;
    let in_b = geometry_b.input("input").unwrap().center;

    assert_eq!(state.hit_test(state.world_to_local(out_a)), HitTarget::Port(PortRef::new("a", "output")));
    assert_eq!(
        state.hit_test(state.world_to_local(Point::new(100.0, 60.0))),
        HitTarget::Node(NodeId::from("a"))
    );
    let curve = EdgeCurve::new(&edge, out_a, in_b);
    assert_eq!(
        state.hit_test(state.world_to_local(curve.point_at(0.5))),
        HitTarget::Edge(EdgeId::from("e0"))
    );
    assert_eq!(state.hit_test(Point::new(5000.0, 5000.0)), HitTarget::Empty);

    assert!(state.zoom_at_local(Point::new(0.0, 0.0), 1.5));
    assert_eq!(state.viewport().zoom, 1.5);
    assert_eq!(state.hit_test(state.world_to_local(out_a)), HitTarget::Port(PortRef::new("a", "output")));
    assert_eq!(
        state.hit_test(state.world_to_local(Point::new(100.0, 60.0))),
        HitTarget::Node(NodeId::from("a"))
    );
    assert_eq!(
        state.hit_test(state.world_to_local(curve.point_at(0.5))),
        HitTarget::Edge(EdgeId::from("e0"))
    );

    assert!(!state.delete_selected());
    assert!(state.pending_intents().is_empty());
    state.select(FlowSelection::Node(NodeId::from("a")));
    assert_eq!(state.selection(), &FlowSelection::Node(NodeId::from("a")));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::Select { selection: FlowSelection::Node(NodeId::from("a")) }]
    );
    assert!(state.delete_selected());
    assert_eq!(state.selection(), &FlowSelection::None);
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::DeleteNode { node_id: NodeId::from("a") })
    );
    state.drain_intents();
    state.select(FlowSelection::Edge(EdgeId::from("e0")));
    state.drain_intents();
    assert!(state.delete_selected());
    assert_eq!(state.selection(), &FlowSelection::None);
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::DeleteEdge { edge_id: EdgeId::from("e0") })
    );

    let mut read_only = WorkflowMapState::from_document(document, builtin());
    read_only.apply_editable(false);
    read_only.select(FlowSelection::Node(NodeId::from("a")));
    read_only.drain_intents();
    assert!(!read_only.delete_selected());
    assert!(read_only.pending_intents().is_empty());
}

#[test]
fn palette_filters_builtin_and_injected_plugin_entries() {
    let mut registry = builtin();
    let descriptor =
        plugin_descriptor("acme.http", "HTTP 请求", "调用外部接口", serde_json::json!({ "type": "object" }));
    registry.register(descriptor).unwrap();

    let all = palette_entries(&registry, "");
    assert_eq!(all.len(), 7);
    assert_eq!(all[0].category, NodeCategory::Agent);
    assert!(all.iter().any(|entry| entry.type_id.as_str() == "acme.http"));
    let http_entries = palette_entries(&registry, "HTTP");
    let by_id: Vec<&str> = http_entries.iter().map(|e| e.type_id.as_str()).collect();
    assert_eq!(by_id, vec!["acme.http"]);
    assert_eq!(palette_entries(&registry, "外部接口").len(), 1);
    assert_eq!(palette_entries(&registry, "ACME").len(), 1);
    assert!(palette_entries(&registry, "代理").iter().any(|e| e.type_id.as_str() == "agent"));
    assert!(palette_entries(&registry, "不存在的类型").is_empty());
    assert_eq!(palette_entries(&registry, "   ").len(), all.len());

    let (mut state, _host) = state_with_registry(doc(Vec::new(), Vec::new()), registry.clone());
    assert!(state.palette_state().is_none());
    assert!(!state.create_node_from_palette(&NodeTypeId::from("acme.http")));
    assert!(state.open_palette(Point::new(120.0, 80.0), Point::new(125.0, 85.0)));
    state.set_palette_query("http");
    assert_eq!(state.palette_query(), "http");
    assert_eq!(state.palette_entries().len(), 1);
    assert_eq!(state.palette_entries()[0].type_id, NodeTypeId::from("acme.http"));
    assert_eq!(
        state.palette_state().map(|(world, screen, query)| (*world, *screen, query.to_string())),
        Some((Point::new(120.0, 80.0), Point::new(125.0, 85.0), "http".to_string()))
    );
    assert!(state.create_node_from_palette(&NodeTypeId::from("acme.http")));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::CreateNode {
            type_id: NodeTypeId::from("acme.http"),
            position: Point::new(120.0, 80.0),
            conversation_id: None,
        }]
    );
    assert!(state.palette_state().is_none());
    state.drain_intents();
    assert!(!state.create_node_from_palette(&NodeTypeId::from("acme.http")));
    assert!(state.open_palette(Point::new(10.0, 20.0), Point::new(10.0, 20.0)));
    assert!(!state.create_node_from_palette(&NodeTypeId::from("missing")));
    assert!(state.palette_state().is_some());
    state.close_palette();
    assert!(state.palette_state().is_none());

    state.apply_editable(false);
    assert!(!state.open_palette(Point::default(), Point::default()));
    assert!(!state.create_node_from_palette(&NodeTypeId::from("acme.http")));
}

#[test]
fn node_drag_updates_scene_preserves_override_and_emits_move() {
    let a = relay("a", "甲", 100.0, 100.0);
    let b = relay("b", "乙", 500.0, 100.0);
    let edge = FlowEdge::new("e0", PortRef::new("a", "output"), PortRef::new("b", "input"));
    let document = doc(vec![a.clone(), b.clone()], vec![edge]);
    let (mut state, host) = state_with_registry(document.clone(), builtin());
    assert_eq!(state.scene_stats(), (2, 1));
    let a_id = NodeId::from("a");

    // Pointer inside node a at world (110,110): offset (10,10).
    assert!(state.begin_node_drag(&a_id, Point::new(110.0, 110.0)));
    assert!(state.move_drag(Point::new(180.0, 170.0)));
    let expected_position = Point::new(170.0, 160.0);
    assert_eq!(
        state.node_drag_position().map(|(id, pos)| (id.clone(), pos)),
        Some((a_id.clone(), expected_position))
    );
    let moved_node = relay("a", "甲", expected_position.x, expected_position.y);
    let moved_port = geometry_for_node(&moved_node, state.registry()).output("output").unwrap().center;
    let moved_target = state.world_to_local(moved_port);
    assert_eq!(state.hit_test(moved_target), HitTarget::Port(PortRef::new("a", "output")));

    // Host pushes an unchanged document while the drag is in flight: the live override stays.
    state.apply_document(document.clone());
    assert_eq!(
        state.node_drag_position().map(|(id, pos)| (id.clone(), pos)),
        Some((a_id.clone(), expected_position))
    );
    assert_eq!(state.hit_test(moved_target), HitTarget::Port(PortRef::new("a", "output")));
    assert_eq!(state.scene_stats(), (2, 1));

    let intent = state.finish_drag();
    assert_eq!(intent, Some(WorkflowIntent::MoveNode { node_id: a_id.clone(), position: expected_position }));
    assert!(state.node_drag_position().is_none());
    assert_eq!(
        state.drain_intents(),
        vec![WorkflowIntent::MoveNode { node_id: a_id.clone(), position: expected_position }]
    );
    assert_eq!(host.snapshot().len(), 1);
    // Host applies the move: hit testing follows the new position.
    let mut next = state.document().clone();
    next.nodes[0].position = expected_position;
    state.apply_document(next);
    assert_eq!(state.hit_test(moved_target), HitTarget::Port(PortRef::new("a", "output")));

    // A click without movement emits nothing.
    let (mut click_state, _) = state_with_registry(document.clone(), builtin());
    assert!(click_state.begin_node_drag(&a_id, Point::new(110.0, 110.0)));
    assert_eq!(click_state.finish_drag(), None);
    assert!(click_state.pending_intents().is_empty());

    // Cancel restores the scene cache from the owned document and emits nothing.
    let (mut cancel_state, _) = state_with_registry(document.clone(), builtin());
    assert!(cancel_state.begin_node_drag(&a_id, Point::new(110.0, 110.0)));
    assert!(cancel_state.move_drag(Point::new(180.0, 170.0)));
    assert_eq!(cancel_state.hit_test(moved_target), HitTarget::Port(PortRef::new("a", "output")));
    cancel_state.cancel_drag();
    assert!(cancel_state.node_drag_position().is_none());
    assert!(cancel_state.pending_intents().is_empty());
    assert_eq!(cancel_state.hit_test(moved_target), HitTarget::Empty);

    // Read-only rejects drags and clears any in-flight drag.
    let (mut read_only, _) = state_with_registry(document, builtin());
    assert!(read_only.begin_node_drag(&a_id, Point::new(110.0, 110.0)));
    read_only.apply_editable(false);
    assert!(read_only.node_drag_position().is_none());
    assert!(!read_only.begin_node_drag(&a_id, Point::new(110.0, 110.0)));
    assert!(!read_only.begin_node_drag(&NodeId::from("missing"), Point::default()));
    assert!(!read_only.begin_link_drag(PortRef::new("a", "output"), Point::default()));
}

#[test]
fn view_pointer_down_move_up_threshold_blocks_click_and_jitter_move_intents() {
    let a = relay("a", "甲", 100.0, 100.0);
    let b = relay("b", "乙", 500.0, 100.0);
    let edge = FlowEdge::new("e0", PortRef::new("a", "output"), PortRef::new("b", "input"));
    let document = doc(vec![a.clone(), b.clone()], vec![edge]);
    let a_id = NodeId::from("a");
    let press_world = Point::new(130.0, 130.0);
    // WorkflowMapView::on_mouse_down/on_mouse_move/on_mouse_up call these exact methods.
    let (mut state, _host) = state_with_registry(document.clone(), builtin());
    let down_local = state.world_to_local(press_world);

    // Plain click: down selects, up reports the same pointer and never emits MoveNode.
    assert_eq!(state.pointer_down_primary(down_local, 1), PrimaryPress::Handled);
    assert!(state.node_drag_position().is_some());
    assert!(move_intent_count(&state) == 0);
    assert_eq!(state.pointer_up(down_local), None);
    assert!(move_intent_count(&state) == 0);
    assert!(state.node_drag_position().is_none());
    assert!(matches!(state.pending_intents(), [WorkflowIntent::Select { .. }]));

    // Sub-threshold pointer jitter (< 3 screen px) stays a click, even with a move event.
    state.drain_intents();
    assert_eq!(state.pointer_down_primary(down_local, 1), PrimaryPress::Handled);
    let jitter_local = Point::new(down_local.x + 2.9, down_local.y);
    assert!(!state.pointer_move(jitter_local));
    assert_eq!(state.pointer_up(jitter_local), None);
    assert!(move_intent_count(&state) == 0);
    assert!(state.node_drag_position().is_none());
    assert!(matches!(state.pending_intents(), [WorkflowIntent::Select { .. }]));

    // Crossing the 3 px threshold starts the drag and emits exactly one MoveNode on release.
    state.drain_intents();
    assert_eq!(state.pointer_down_primary(down_local, 1), PrimaryPress::Handled);
    let drag_local = Point::new(down_local.x + 4.0, down_local.y);
    assert!(state.pointer_move(drag_local));
    assert_eq!(
        state.node_drag_position().map(|(id, position)| (id.clone(), position)),
        Some((a_id.clone(), Point::new(104.0, 100.0)))
    );
    assert_eq!(
        state.pointer_up(drag_local),
        Some(WorkflowIntent::MoveNode { node_id: a_id.clone(), position: Point::new(104.0, 100.0) })
    );
    assert!(move_intent_count(&state) == 1);
    assert_eq!(state.pointer_up(drag_local), None);
    assert!(move_intent_count(&state) == 1);
    assert!(matches!(
        state.pending_intents(),
        [WorkflowIntent::Select { .. }, WorkflowIntent::MoveNode { .. }]
    ));

    // The threshold is in screen pixels: at zoom 2 a 2 px move is below 3 px, a 4 px move is not.
    let (mut zoomed, _host) = state_with_registry(document, builtin());
    assert!(zoomed.zoom_at_local(Point::new(0.0, 0.0), 2.0));
    let zoom_down = zoomed.world_to_local(press_world);
    assert_eq!(zoomed.pointer_down_primary(zoom_down, 1), PrimaryPress::Handled);
    let zoom_jitter = Point::new(zoom_down.x + 2.0, zoom_down.y);
    assert!(!zoomed.pointer_move(zoom_jitter));
    assert_eq!(zoomed.pointer_up(zoom_jitter), None);
    assert!(move_intent_count(&zoomed) == 0);
    zoomed.drain_intents();
    assert_eq!(zoomed.pointer_down_primary(zoom_down, 1), PrimaryPress::Handled);
    let zoom_drag = Point::new(zoom_down.x + 4.0, zoom_down.y);
    assert!(zoomed.pointer_move(zoom_drag));
    assert_eq!(
        zoomed.pointer_up(zoom_drag),
        Some(WorkflowIntent::MoveNode { node_id: a_id, position: Point::new(102.0, 100.0) })
    );
    assert!(move_intent_count(&zoomed) == 1);
    assert_eq!(zoomed.scene_stats(), (2, 1));

    // Crossing the threshold and returning to the initial position emits no net MoveNode.
    let (mut returned, _host) = state_with_registry(zoomed.document().clone(), builtin());
    let back_id = NodeId::from("a");
    let back_down = returned.world_to_local(press_world);
    assert_eq!(returned.pointer_down_primary(back_down, 1), PrimaryPress::Handled);
    let back_drag = Point::new(back_down.x + 4.0, back_down.y);
    assert!(returned.pointer_move(back_drag));
    assert!(returned.pointer_move(back_down));
    assert_eq!(
        returned.node_drag_position().map(|(id, position)| (id.clone(), position)),
        Some((back_id, Point::new(100.0, 100.0)))
    );
    assert_eq!(returned.pointer_up(back_down), None);
    assert!(move_intent_count(&returned) == 0);
    assert!(matches!(returned.pending_intents(), [WorkflowIntent::Select { .. }]));
}

#[test]
fn link_drag_validates_and_emits_only_valid_connections() {
    let loader = n("l", "资料", NodeKind::loader(LoaderConfig::prompt("ctx")), 0.0, 0.0);
    let r1 = relay("r1", "中转一", 0.0, 200.0);
    let r2 = relay("r2", "中转二", 360.0, 200.0);
    let agent_node = agent("a", "代理", "c1", 360.0, 0.0);
    let document = doc(vec![loader.clone(), r1.clone(), r2.clone(), agent_node.clone()], Vec::new());
    let (mut state, _host) = state_with_registry(document.clone(), builtin());
    let registry = builtin();
    let agent_input = geometry_for_node(&agent_node, &registry).input("input").unwrap().center;
    let agent_context = geometry_for_node(&agent_node, &registry).input("context").unwrap().center;
    let from = PortRef::new("r1", "output");
    let to = PortRef::new("a", "input");

    assert_eq!(state.connection_check(&from, &to), ConnectionCheck::Valid);
    assert_eq!(state.connect(&from, &to), ConnectionCheck::Valid);
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::ConnectEdge { from: from.clone(), to: to.clone() }]
    );
    state.drain_intents();
    assert_eq!(state.connection_check(&PortRef::new("r1", "input"), &to), ConnectionCheck::MissingSourcePort);
    assert_eq!(
        state.connection_check(&from, &PortRef::new("a", "missing")),
        ConnectionCheck::MissingTargetPort
    );
    assert_eq!(
        state.connection_check(&PortRef::new("l", "context"), &to),
        ConnectionCheck::Incompatible { from: PortDataType::Context, to: PortDataType::Flow }
    );
    assert_eq!(
        state.connection_check(&from, &PortRef::new("a", "context")),
        ConnectionCheck::ContextRequiresLoader
    );

    assert!(!state.begin_link_drag(PortRef::new("r1", "input"), Point::default()));
    assert!(state.begin_link_drag(from.clone(), Point::new(0.0, 0.0)));
    state.drain_intents();
    let before_drop = state.pending_intents().len();
    assert!(state.move_drag(agent_input));
    assert_eq!(state.finish_drag(), Some(WorkflowIntent::ConnectEdge { from: from.clone(), to: to.clone() }));
    assert!(
        state.pending_intents().last()
            == Some(&WorkflowIntent::ConnectEdge { from: from.clone(), to: to.clone() })
    );
    assert_eq!(state.pending_intents().len(), before_drop + 1);
    state.drain_intents();

    // Invalid targets never emit: incompatible data type.
    assert!(state.begin_link_drag(PortRef::new("l", "context"), Point::default()));
    assert!(state.move_drag(agent_input));
    assert_eq!(state.finish_drag(), None);
    assert!(state.pending_intents().is_empty());
    // Context input only accepts a Loader.
    assert!(state.begin_link_drag(from.clone(), Point::default()));
    assert!(state.move_drag(agent_context));
    assert_eq!(state.finish_drag(), None);
    assert!(state.pending_intents().is_empty());
    // Dropping in empty space emits nothing.
    assert!(state.begin_link_drag(from.clone(), Point::default()));
    assert!(state.move_drag(Point::new(5000.0, 5000.0)));
    assert_eq!(state.finish_drag(), None);
    assert!(state.pending_intents().is_empty());

    // Existing identical edge is rejected as DuplicateEdge, both via check and drag.
    let mut duplicated = document.clone();
    duplicated.edges.push(FlowEdge::new("e0", from.clone(), to.clone()));
    let (mut dup_state, _) = state_with_registry(duplicated, builtin());
    assert_eq!(dup_state.connection_check(&from, &to), ConnectionCheck::DuplicateEdge);
    assert!(dup_state.begin_link_drag(from.clone(), Point::default()));
    assert!(dup_state.move_drag(agent_input));
    assert_eq!(dup_state.finish_drag(), None);
    assert!(dup_state.pending_intents().is_empty());

    // Unique input port blocks a second edge from another relay.
    let mut registry = builtin();
    let mut unique =
        plugin_descriptor("acme.unique", "唯一输入", "", serde_json::json!({ "type": "object" }));
    unique.inputs = vec![PortDescriptor::unique("only", PortDataType::Flow)];
    registry.register(unique).unwrap();
    let plugin = n("u", "插件", NodeKind::plugin("acme.unique", serde_json::json!({})), 720.0, 0.0);
    let mut unique_doc = doc(vec![r1.clone(), r2, plugin], Vec::new());
    unique_doc.edges.push(FlowEdge::new("e0", PortRef::new("r1", "output"), PortRef::new("u", "only")));
    let (mut unique_state, _) = state_with_registry(unique_doc, registry);
    let second = PortRef::new("r2", "output");
    let only = PortRef::new("u", "only");
    assert!(
        matches!(unique_state.connection_check(&second, &only), ConnectionCheck::UniquePortOccupied(port) if port == only)
    );
    assert!(unique_state.begin_link_drag(second.clone(), Point::default()));
    let only_world =
        geometry_for_node(unique_state.document().node(&NodeId::from("u")).unwrap(), unique_state.registry())
            .input("only")
            .unwrap()
            .center;
    assert!(unique_state.move_drag(only_world));
    assert_eq!(unique_state.finish_drag(), None);
    assert!(unique_state.pending_intents().is_empty());

    // Read-only rejects both check and begin.
    state.apply_editable(false);
    assert_eq!(state.connection_check(&from, &to), ConnectionCheck::ReadOnly);
    assert!(!state.begin_link_drag(from, Point::default()));
}

#[test]
fn context_actions_cover_agent_leader_and_bypass_labels() {
    let a1 = agent("a1", "主代理", "c1", 0.0, 0.0);
    let a2 = agent("a2", "助手", "c2", 0.0, 150.0);
    let a3 = agent("a3", "停用代理", "c3", 0.0, 300.0).with_enabled(false);
    let r = relay("r", "中转", 0.0, 450.0);
    let mut document = doc(vec![a1.clone(), a2.clone(), a3.clone(), r.clone()], Vec::new());
    document.leader_node_id = Some(NodeId::from("a1"));
    let (mut state, host) = state_with_registry(document.clone(), builtin());

    let leader_actions = context_actions_for(&document, &a1);
    let set_leader = action_item(&leader_actions, ContextAction::SetLeader).expect("leader action");
    assert!(!set_leader.enabled);
    assert_eq!(set_leader.label, "已是首领");
    assert_eq!(action_item(&leader_actions, ContextAction::ToggleBypass).unwrap().label, "首领不可屏蔽");
    assert!(!action_item(&leader_actions, ContextAction::ToggleBypass).unwrap().enabled);
    assert!(!action_item(&leader_actions, ContextAction::Delete).unwrap().enabled);
    assert!(action_item(&leader_actions, ContextAction::Rename).unwrap().enabled);
    assert!(action_item(&leader_actions, ContextAction::OpenInspector).unwrap().enabled);
    assert_eq!(leader_actions.len(), 5);

    let agent_actions = context_actions_for(&document, &a2);
    let set_leader = action_item(&agent_actions, ContextAction::SetLeader).expect("agent action");
    assert!(set_leader.enabled);
    assert_eq!(set_leader.label, "设为首领");
    assert!(action_item(&agent_actions, ContextAction::Delete).unwrap().enabled);

    let disabled_actions = context_actions_for(&document, &a3);
    assert!(!action_item(&disabled_actions, ContextAction::SetLeader).unwrap().enabled);
    assert_eq!(action_item(&disabled_actions, ContextAction::ToggleBypass).unwrap().label, "恢复");
    assert!(action_item(&disabled_actions, ContextAction::Delete).unwrap().enabled);

    let relay_actions = context_actions_for(&document, &r);
    assert!(action_item(&relay_actions, ContextAction::SetLeader).is_none());
    assert_eq!(action_item(&relay_actions, ContextAction::ToggleBypass).unwrap().label, "屏蔽");
    assert_eq!(relay_actions.len(), 4);

    assert!(!state.open_context_menu(NodeId::from("missing"), Point::default()));
    assert!(state.open_context_menu(NodeId::from("a2"), Point::new(40.0, 50.0)));
    assert_eq!(
        state.context_menu_state().map(|(id, pos)| (id.clone(), *pos)),
        Some((NodeId::from("a2"), Point::new(40.0, 50.0)))
    );
    assert_eq!(state.context_actions().len(), 5);
    assert!(state.invoke_context_action(ContextAction::ToggleBypass));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::SetNodeEnabled { node_id: NodeId::from("a2"), enabled: false }]
    );
    assert!(state.context_menu_state().is_none());
    assert_eq!(host.snapshot().len(), 1);
    assert!(!state.invoke_context_action(ContextAction::ToggleBypass));
    state.drain_intents();

    // Leader cannot be deleted; delete is locally disabled even when invoked directly.
    assert!(state.open_context_menu(NodeId::from("a1"), Point::default()));
    assert!(!state.invoke_context_action(ContextAction::Delete));
    assert!(state.pending_intents().is_empty());
    assert!(state.open_context_menu(NodeId::from("a1"), Point::default()));
    assert!(!state.invoke_context_action(ContextAction::ToggleBypass));
    assert!(state.pending_intents().is_empty());
    assert!(!state.toggle_bypass(&NodeId::from("a1")));
    assert!(state.pending_intents().is_empty());

    // Rename opens the inspector, starts editing the name, and applies trimmed text.
    assert!(state.open_context_menu(NodeId::from("a2"), Point::default()));
    assert!(state.invoke_context_action(ContextAction::Rename));
    assert!(state.inspector_open());
    assert_eq!(state.editing_key(), Some(&InspectorFieldKey::Name));
    assert_eq!(state.editing_value(), Some("助手"));
    assert!(
        matches!(state.pending_intents().last(), Some(WorkflowIntent::OpenInspector { node_id }) if node_id == &NodeId::from("a2"))
    );
    assert!(state.apply_edit_field("  新助手  "));
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::RenameNode { node_id: NodeId::from("a2"), name: "新助手".to_string() })
    );
    assert!(state.editing_key().is_none());
    assert!(state.open_context_menu(NodeId::from("a2"), Point::default()));
    assert!(state.invoke_context_action(ContextAction::OpenInspector));
    assert!(state.inspector_open());
    state.drain_intents();

    assert!(!state.rename_node(&NodeId::from("a2"), "   "));
    assert_eq!(state.inspector_errors()[0].path, "$.name");
    assert!(state.inspector_errors()[0].message.contains("不能为空"));
    assert!(!state.rename_node(&NodeId::from("a2"), "主代理"));
    assert!(state.inspector_errors()[0].message.contains("已存在"));
    assert!(state.pending_intents().is_empty());
    assert!(state.rename_node(&NodeId::from("a2"), "  助手二号  "));
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::RenameNode { node_id: NodeId::from("a2"), name: "助手二号".to_string() })
    );
    state.drain_intents();

    assert!(!state.set_leader(&NodeId::from("a1")));
    assert!(!state.set_leader(&NodeId::from("a3")));
    assert!(!state.set_leader(&NodeId::from("r")));
    assert!(state.set_leader(&NodeId::from("a2")));
    assert_eq!(state.pending_intents(), &[WorkflowIntent::SetLeader { node_id: NodeId::from("a2") }]);
    state.drain_intents();
    // Shared graph contract: the current leader cannot be disabled or bypassed, from any path.
    assert!(!state.toggle_bypass(&NodeId::from("a1")));
    assert!(state.pending_intents().is_empty());
    assert!(state.open_context_menu(NodeId::from("a1"), Point::default()));
    assert!(!state.invoke_context_action(ContextAction::ToggleBypass));
    assert!(state.pending_intents().is_empty());
    // Non-leader nodes still toggle, including restoring a disabled non-leader node.
    assert!(state.toggle_bypass(&NodeId::from("a2")));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::SetNodeEnabled { node_id: NodeId::from("a2"), enabled: false }]
    );
    state.drain_intents();
    let mut disabled_doc = state.document().clone();
    disabled_doc.nodes[1].enabled = false;
    state.apply_document(disabled_doc);
    assert_eq!(state.node_status(&NodeId::from("a2")), NodeRunStatus::Bypassed);
    assert!(state.toggle_bypass(&NodeId::from("a2")));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::SetNodeEnabled { node_id: NodeId::from("a2"), enabled: true }]
    );
    state.drain_intents();

    assert!(!state.delete_node(&NodeId::from("a1")));
    assert!(state.pending_intents().is_empty());
    state.select(FlowSelection::Node(NodeId::from("a2")));
    state.drain_intents();
    assert!(state.delete_node(&NodeId::from("a2")));
    assert_eq!(state.selection(), &FlowSelection::None);
    assert_eq!(state.pending_intents(), &[WorkflowIntent::DeleteNode { node_id: NodeId::from("a2") }]);
    state.drain_intents();

    assert!(state.open_conversation(&NodeId::from("a1")));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::OpenConversation {
            node_id: NodeId::from("a1"),
            conversation_id: ConversationId::from("c1"),
        }]
    );
    assert!(!state.open_conversation(&NodeId::from("r")));
    state.drain_intents();

    let (mut read_only, read_only_host) = state_with_registry(document, builtin());
    read_only.apply_editable(false);
    assert!(!read_only.set_leader(&NodeId::from("a2")));
    assert!(!read_only.toggle_bypass(&NodeId::from("a1")));
    assert!(!read_only.rename_node(&NodeId::from("a2"), "新名字"));
    assert!(!read_only.delete_node(&NodeId::from("a2")));
    assert!(!read_only.begin_node_drag(&NodeId::from("a2"), Point::default()));
    assert!(read_only.open_context_menu(NodeId::from("a2"), Point::default()));
    assert!(!read_only.invoke_context_action(ContextAction::ToggleBypass));
    assert!(read_only.pending_intents().is_empty());
    assert!(read_only_host.snapshot().is_empty());
}

#[test]
fn inspector_loader_models_switching_and_read_only_mode() {
    let cases = [
        ("lp", "提示", LoaderConfig::prompt("提示词"), "prompt", "提示词文本", "提示词"),
        ("lf", "文件", LoaderConfig::file("/tmp/doc.md"), "file", "文件路径", "/tmp/doc.md"),
        ("ls", "技能", LoaderConfig::skill("skill-1"), "skill", "Skill ID", "skill-1"),
        ("lm", "MCP", LoaderConfig::mcp("mcp-1"), "mcp", "MCP ID", "mcp-1"),
    ];
    let nodes: Vec<FlowNode> = cases
        .iter()
        .enumerate()
        .map(|(index, (id, name, config, ..))| {
            n(id, name, NodeKind::loader(config.clone()), 0.0, index as f32 * 120.0)
        })
        .collect();
    let document = doc(nodes, Vec::new());
    let registry = builtin();
    for (id, name, _config, slug, label, value) in &cases {
        let model = just_flow_ui::inspector_model(&document, &NodeId::from(*id), &registry, &[], true)
            .expect("loader model");
        assert!(model.errors.is_empty());
        assert_eq!(text_value(&model, &InspectorFieldKey::Name), Some(name.to_string()));
        assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!(slug)));
        assert_eq!(
            choice_labels(&model, &InspectorFieldKey::LoaderType),
            vec!["提示词", "文件", "技能", "MCP"]
        );
        let (actual_label, actual_value, kind, required) =
            text_meta(&model, &InspectorFieldKey::LoaderValue).expect("loader value field");
        assert_eq!(actual_label, *label);
        assert_eq!(actual_value, *value);
        assert_eq!(kind, TextValueKind::Text);
        assert!(required);
    }

    let (mut state, host) = state_with_registry(document, registry);
    let lp = NodeId::from("lp");
    assert!(state.inspector_model().is_none());
    assert!(state.open_inspector_for(&lp));
    assert_eq!(state.pending_intents(), &[WorkflowIntent::OpenInspector { node_id: lp.clone() }]);
    state.drain_intents();
    let model = state.inspector_model().expect("open inspector model");
    assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some("提示词".to_string()));
    assert!(!state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("pdf")));
    assert_eq!(state.inspector_errors()[0].path, "$.loader_type");
    assert!(state.pending_intents().is_empty());

    let mut expected_update_count = 0usize;
    // Four real switch paths: prompt -> file -> skill -> mcp -> prompt.
    for (slug, label, value, expected_type) in [
        ("file", "文件路径", "docs/a.md", LoaderType::File),
        ("skill", "Skill ID", "skill-2", LoaderType::Skill),
        ("mcp", "MCP ID", "mcp-2", LoaderType::Mcp),
        ("prompt", "提示词文本", "最终提示词", LoaderType::Prompt),
    ] {
        let before_type = match &state.document().node(&lp).unwrap().kind {
            NodeKind::Loader { config } => config.loader_type(),
            _ => panic!("expected loader node"),
        };
        assert_ne!(expected_type, before_type);
        // Choosing a type only previews the new form; it must not emit an empty config.
        assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!(slug)));
        assert!(state.pending_intents().is_empty(), "type switch {slug} must not emit");
        assert_eq!(host.snapshot().len(), 1 + expected_update_count);
        let model = state.inspector_model().expect("preview model");
        assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!(slug)));
        let (actual_label, preview_value, _, required) =
            text_meta(&model, &InspectorFieldKey::LoaderValue).expect("preview loader value");
        assert_eq!(actual_label, label);
        assert_eq!(preview_value, "");
        assert!(required);
        assert!(matches!(
            find_field(&model, &InspectorFieldKey::LoaderValue),
            Some(InspectorField::Text { hint, .. }) if hint.contains("待保存")
        ));
        let NodeKind::Loader { config } = &state.document().node(&lp).unwrap().kind else {
            panic!("expected loader node");
        };
        assert_eq!(config.loader_type(), before_type, "preview must not mutate the document");
        // A blank value is rejected locally, keeps the preview pending, and emits nothing.
        assert!(state.begin_edit_field(InspectorFieldKey::LoaderValue, "", TextValueKind::Text));
        assert!(!state.apply_edit_field("   "));
        assert!(state.inspector_errors()[0].message.contains("加载配置不能为空"));
        assert_eq!(state.editing_key(), Some(&InspectorFieldKey::LoaderValue));
        assert!(state.pending_intents().is_empty());
        assert_eq!(
            choice_value(&state.inspector_model().expect("pending model"), &InspectorFieldKey::LoaderType),
            Some(serde_json::json!(slug))
        );
        // A non-empty value emits exactly one UpdateNodeConfig carrying the new type and value.
        assert!(state.apply_edit_field(value));
        assert!(state.editing_key().is_none());
        assert_eq!(state.pending_intents().len(), 1);
        let NodeKind::Loader { config: emitted_config } =
            pending_update_kind(&state).expect("one loader update")
        else {
            panic!("expected loader update");
        };
        assert_eq!(emitted_config.loader_type(), expected_type);
        assert_eq!(loader_config_value(&emitted_config), value);
        apply_last_update(&mut state);
        expected_update_count += 1;
        assert_eq!(host.snapshot().len(), 1 + expected_update_count);
        let model = state.inspector_model().expect("saved model");
        assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!(slug)));
        assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some(value.to_string()));
        assert!(matches!(
            find_field(&model, &InspectorFieldKey::LoaderValue),
            Some(InspectorField::Text { hint, .. }) if hint.starts_with("当前类型")
        ));
        let NodeKind::Loader { config } = &state.document().node(&lp).unwrap().kind else {
            panic!("expected loader node");
        };
        assert_eq!(config.loader_type(), expected_type);
        assert_eq!(loader_config_value(config), value);
    }
    assert_eq!(host.snapshot().len(), 5); // OpenInspector + one update per loader type
    assert!(state.drain_intents().is_empty());

    // Switching away and back to the current type cancels the preview without emitting.
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("file")));
    assert!(state.pending_intents().is_empty());
    let preview = state.inspector_model().expect("file preview");
    assert_eq!(text_value(&preview, &InspectorFieldKey::LoaderValue), Some(String::new()));
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("prompt")));
    assert!(state.pending_intents().is_empty());
    let model = state.inspector_model().expect("reverted preview");
    assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!("prompt")));
    assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some("最终提示词".to_string()));
    assert!(matches!(
        find_field(&model, &InspectorFieldKey::LoaderValue),
        Some(InspectorField::Text { hint, .. }) if hint.starts_with("当前类型")
    ));
    assert_eq!(host.snapshot().len(), 5);

    // An unrelated host revision keeps the pending preview; the pending type arriving in a
    // document clears it and reveals the persisted value.
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("file")));
    let mut revision = state.document().clone();
    revision.revision += 1;
    state.apply_document(revision);
    let model = state.inspector_model().expect("pending after doc update");
    assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!("file")));
    assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some(String::new()));
    assert!(state.pending_intents().is_empty());
    let mut applied = state.document().clone();
    applied.revision += 1;
    if let Some(node) = applied.nodes.iter_mut().find(|node| node.id == lp) {
        node.kind = NodeKind::Loader { config: LoaderConfig::file("host/file.md") };
    }
    state.apply_document(applied);
    let model = state.inspector_model().expect("host saved pending type");
    assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!("file")));
    assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some("host/file.md".to_string()));

    // Clearing selection resets inspector state and its pending preview.
    state.select(FlowSelection::None);
    assert!(!state.inspector_open());
    assert!(state.inspector_model().is_none());
    assert!(state.open_inspector_for(&lp));
    state.drain_intents();
    state.apply_editable(false);
    let model = state.inspector_model().expect("read only model");
    assert!(!model.can_edit);
    assert!(model.read_only_reason.is_some());
    assert!(!state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("file")));
    assert!(!state.begin_edit_field(InspectorFieldKey::LoaderValue, "x", TextValueKind::Text));
    assert!(!state.rename_node(&lp, "新名称"));
    assert!(!state.bind_conversation(&lp, "c"));
}

#[test]
fn selection_changes_reset_inspector_editing_and_pending_loader_type() {
    let lp = n("lp", "资料", NodeKind::loader(LoaderConfig::prompt("原始提示")), 0.0, 0.0);
    let r = relay("r", "中转", 300.0, 0.0);
    let document = doc(vec![lp, r], Vec::new());
    let (mut state, _host) = state_with_registry(document, builtin());
    let lp_id = NodeId::from("lp");
    let r_id = NodeId::from("r");

    assert!(state.open_inspector_for(&lp_id));
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("file")));
    assert!(state.begin_edit_field(InspectorFieldKey::LoaderValue, "", TextValueKind::Text));
    assert!(state.inspector_open());
    assert_eq!(state.editing_key(), Some(&InspectorFieldKey::LoaderValue));
    // Selecting a different node clears inspector_open, editing and the pending loader preview.
    state.select(FlowSelection::Node(r_id.clone()));
    assert!(!state.inspector_open());
    assert!(state.editing_key().is_none());
    assert!(state.inspector_model().is_none());
    assert!(state.inspector_errors().is_empty());
    // Reopening shows the unchanged persisted config, not the abandoned preview.
    assert!(state.open_inspector_for(&lp_id));
    let model = state.inspector_model().expect("reopened loader inspector");
    assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!("prompt")));
    assert_eq!(text_value(&model, &InspectorFieldKey::LoaderValue), Some("原始提示".to_string()));

    // Host-side selection updates follow the same reset rule.
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("skill")));
    assert!(state.begin_edit_field(InspectorFieldKey::LoaderValue, "", TextValueKind::Text));
    state.apply_selection(FlowSelection::None);
    assert!(!state.inspector_open());
    assert!(state.editing_key().is_none());
    assert!(state.inspector_model().is_none());

    // Clearing via the view-like select path also closes the inspector.
    assert!(state.open_inspector_for(&lp_id));
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("mcp")));
    assert!(state.begin_edit_field(InspectorFieldKey::LoaderValue, "", TextValueKind::Text));
    state.select(FlowSelection::None);
    assert!(!state.inspector_open());
    assert!(state.editing_key().is_none());
    assert!(state.inspector_model().is_none());

    // Re-selecting the same node keeps the inspector open (editing still ends) and keeps a pending preview.
    assert!(state.open_inspector_for(&lp_id));
    assert!(state.apply_inspector_choice(&InspectorFieldKey::LoaderType, serde_json::json!("mcp")));
    assert!(state.begin_edit_field(InspectorFieldKey::LoaderValue, "", TextValueKind::Text));
    state.select(FlowSelection::Node(lp_id.clone()));
    assert!(state.inspector_open());
    assert!(state.editing_key().is_none());
    let model = state.inspector_model().expect("same-node inspector stays open");
    assert_eq!(choice_value(&model, &InspectorFieldKey::LoaderType), Some(serde_json::json!("mcp")));
    state.select(FlowSelection::None);
    assert!(!state.inspector_open());
    assert!(state.inspector_model().is_none());
}

#[test]
fn inspector_agent_binding_conversation_options_and_open_events() {
    let document =
        doc(vec![agent("a", "主代理", "c1", 0.0, 0.0), relay("r", "中转", 300.0, 0.0)], Vec::new());
    let options = vec![
        ConversationOption::new("c1", "当前对话"),
        ConversationOption::new("c2", "产品讨论"),
        ConversationOption::new("c3", "发布检查"),
    ];
    let host = Arc::new(RecordingHost::default());
    let host_handle: Arc<dyn WorkflowMapHost> = host.clone();
    let props = WorkflowMapProps::new(document, builtin()).with_available_conversations(options);
    let mut state = WorkflowMapState::new(props).with_host(host_handle);
    let a = NodeId::from("a");
    assert!(state.open_inspector_for(&a));
    let model = state.inspector_model().expect("agent inspector");
    assert_eq!(model.bound_conversation, Some(ConversationId::from("c1")));
    let offered: Vec<&ConversationId> = model.conversations.iter().map(|option| &option.id).collect();
    assert_eq!(offered, vec![&ConversationId::from("c2"), &ConversationId::from("c3")]);
    assert!(model.info.iter().any(|info| info.label == "绑定对话" && info.value == "c1"));
    state.drain_intents();
    assert!(state.bind_conversation(&a, "c2"));
    assert_eq!(
        state.pending_intents().last(),
        Some(&WorkflowIntent::BindConversation {
            node_id: a.clone(),
            conversation_id: ConversationId::from("c2"),
        })
    );
    state.drain_intents();
    assert!(!state.bind_conversation(&a, "   "));
    assert!(state.inspector_errors().iter().any(|error| error.message.contains("对话 ID 不能为空")));
    assert!(!state.bind_conversation(&NodeId::from("r"), "c2"));
    assert!(state.pending_intents().is_empty());
    assert!(state.open_conversation(&a));
    assert_eq!(
        state.pending_intents(),
        &[WorkflowIntent::OpenConversation { node_id: a, conversation_id: ConversationId::from("c1") }]
    );
    assert!(!state.open_conversation(&NodeId::from("r")));
    state.drain_intents();
    assert_eq!(host.snapshot().len(), 3); // OpenInspector + BindConversation + OpenConversation
}

#[test]
fn inspector_dispatch_targets_add_remove_reorder_and_validate_agents() {
    let document = doc(
        vec![
            agent("a1", "主代理", "c1", 0.0, 0.0),
            agent("a2", "助手", "c2", 300.0, 0.0),
            relay("r", "中转", 600.0, 0.0),
            n("d", "分发", NodeKind::dispatch(["主代理"]), 0.0, 200.0),
        ],
        Vec::new(),
    );
    let (mut state, _host) = state_with_registry(document, builtin());
    let d = NodeId::from("d");
    assert!(state.open_inspector_for(&d));
    let model = state.inspector_model().expect("dispatch model");
    assert_eq!(model.dispatch_targets, vec!["主代理"]);
    assert_eq!(model.dispatch_target_choices, vec!["助手"]);
    state.drain_intents();

    assert!(state.add_dispatch_target(&d, "助手"));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Dispatch { targets: vec!["主代理".to_string(), "助手".to_string()] })
    );
    apply_last_update(&mut state);
    let model = state.inspector_model().expect("dispatch model after add");
    assert_eq!(model.dispatch_targets, vec!["主代理", "助手"]);
    assert!(model.dispatch_target_choices.is_empty());

    assert!(!state.add_dispatch_target(&d, "助手"));
    assert!(state.inspector_errors()[0].message.contains("已存在"));
    assert!(!state.add_dispatch_target(&d, "中转"));
    assert!(state.inspector_errors()[0].message.contains("不存在"));
    assert!(!state.add_dispatch_target(&d, "   "));
    assert!(!state.add_dispatch_target(&d, "不存在代理"));
    assert!(state.pending_intents().is_empty());

    assert!(state.move_dispatch_target(&d, 1, -1));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Dispatch { targets: vec!["助手".to_string(), "主代理".to_string()] })
    );
    apply_last_update(&mut state);
    assert_eq!(state.inspector_model().unwrap().dispatch_targets, vec!["助手", "主代理"]);
    assert!(!state.move_dispatch_target(&d, 0, -1));
    assert!(state.inspector_errors()[0].message.contains("边界"));
    assert!(!state.move_dispatch_target(&d, 9, 1));
    assert!(state.inspector_errors()[0].message.contains("边界"));
    assert!(!state.remove_dispatch_target(&d, 9));
    assert!(state.inspector_errors()[0].message.contains("不存在"));
    assert!(state.pending_intents().is_empty());
    assert!(state.remove_dispatch_target(&d, 0));
    assert_eq!(pending_update_kind(&state), Some(NodeKind::Dispatch { targets: vec!["主代理".to_string()] }));
    apply_last_update(&mut state);
    let model = state.inspector_model().expect("dispatch model after remove");
    assert_eq!(model.dispatch_targets, vec!["主代理"]);
    assert_eq!(model.dispatch_target_choices, vec!["助手"]);

    state.apply_editable(false);
    assert!(!state.add_dispatch_target(&d, "助手"));
    assert!(!state.add_dispatch_target(&d, "不存在的代理"));
    assert!(state.inspector_errors().is_empty());
    assert!(!state.remove_dispatch_target(&d, 0));
    assert!(!state.move_dispatch_target(&d, 0, 1));
    assert!(state.pending_intents().is_empty());
}

#[test]
fn inspector_judge_condition_and_model_ref_validation() {
    let document = doc(vec![n("j", "判断", NodeKind::judge("输出可交付?"), 0.0, 0.0)], Vec::new());
    let (mut state, host) = state_with_registry(document, builtin());
    let j = NodeId::from("j");
    assert!(state.open_inspector_for(&j));
    let model = state.inspector_model().expect("judge model");
    assert_eq!(text_value(&model, &InspectorFieldKey::JudgeCondition), Some("输出可交付?".to_string()));
    assert_eq!(text_value(&model, &InspectorFieldKey::JudgeModelRef), Some("跟随全局默认".to_string()));
    let (_, _, _, required) = text_meta(&model, &InspectorFieldKey::JudgeCondition).unwrap();
    assert!(required);
    let (_, _, _, required) = text_meta(&model, &InspectorFieldKey::JudgeModelRef).unwrap();
    assert!(!required);
    state.drain_intents();

    assert!(!state.apply_field_text(InspectorFieldKey::JudgeCondition, TextValueKind::Text, "   "));
    assert_eq!(state.inspector_errors()[0].path, "$.condition");
    assert!(state.inspector_errors()[0].message.contains("不能为空"));
    assert!(state.pending_intents().is_empty());
    assert!(state.begin_edit_field(InspectorFieldKey::JudgeCondition, "输出可交付?", TextValueKind::Text));
    assert!(state.apply_edit_field("  新条件  "));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Judge { condition: "新条件".to_string(), model_ref: None })
    );
    assert!(state.editing_key().is_none());
    apply_last_update(&mut state);
    assert!(state.begin_edit_field(InspectorFieldKey::JudgeModelRef, "", TextValueKind::Text));
    assert!(state.apply_edit_field("gpt-5"));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Judge { condition: "新条件".to_string(), model_ref: Some("gpt-5".to_string()) })
    );
    apply_last_update(&mut state);
    assert!(state.apply_field_text(InspectorFieldKey::JudgeModelRef, TextValueKind::Text, "   "));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Judge { condition: "新条件".to_string(), model_ref: None })
    );
    apply_last_update(&mut state);
    assert_eq!(state.pending_intents().len(), 0);
    assert_eq!(host.snapshot().len(), 4); // OpenInspector + three config updates

    let mut broken = state.document().clone();
    broken.nodes[0].kind = NodeKind::judge("");
    state.apply_document(broken);
    assert!(!state.apply_field_text(InspectorFieldKey::JudgeModelRef, TextValueKind::Text, "gpt-5"));
    assert!(state.inspector_errors()[0].message.contains("先填写判断条件"));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_field_text(InspectorFieldKey::JudgeCondition, TextValueKind::Text, "有效条件"));
    assert_eq!(
        pending_update_kind(&state),
        Some(NodeKind::Judge { condition: "有效条件".to_string(), model_ref: None })
    );
}

fn plugin_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "required": ["url", "timeout", "retries", "enabled", "mode", "nested"],
        "additionalProperties": false,
        "properties": {
            "url": { "type": "string", "title": "地址", "minLength": 1 },
            "timeout": { "type": "number", "minimum": 0.1 },
            "retries": { "type": "integer", "minimum": 0 },
            "enabled": { "type": "boolean" },
            "mode": { "type": "string", "title": "模式", "enum": ["fast", "safe"] },
            "nested": {
                "type": "object",
                "required": ["token"],
                "properties": {
                    "token": { "type": "string", "title": "令牌" },
                    "tags": { "type": "string", "title": "标签" }
                }
            },
            "extra": { "description": "额外参数" }
        }
    })
}

fn valid_plugin_params() -> serde_json::Value {
    serde_json::json!({
        "url": "https://a.example",
        "timeout": 1.5,
        "retries": 2,
        "enabled": true,
        "mode": "fast",
        "nested": { "token": "t0", "tags": "x" },
        "extra": { "k": 1 }
    })
}

#[test]
fn inspector_plugin_schema_fields_updates_and_validation_errors() {
    let mut registry = builtin();
    registry.register(plugin_descriptor("acme.http", "HTTP 请求", "调用外部接口", plugin_schema())).unwrap();
    registry
        .register(plugin_descriptor("acme.free", "自由参数", "", serde_json::json!({ "type": "object" })))
        .unwrap();
    let p = n("p", "插件", NodeKind::plugin("acme.http", valid_plugin_params()), 0.0, 0.0);
    let free = n("f", "自由插件", NodeKind::plugin("acme.free", serde_json::json!({ "a": 1 })), 300.0, 0.0);
    let document = doc(vec![p, free], Vec::new());
    let (mut state, host) = state_with_registry(document, registry);
    let p_id = NodeId::from("p");
    assert!(state.open_inspector_for(&p_id));
    let model = state.inspector_model().expect("plugin inspector");
    assert!(model.errors.is_empty());
    assert_eq!(text_value(&model, &InspectorFieldKey::Name), Some("插件".to_string()));
    let url_key = param_key(&["url"]);
    let timeout_key = param_key(&["timeout"]);
    let retries_key = param_key(&["retries"]);
    let enabled_key = param_key(&["enabled"]);
    let mode_key = param_key(&["mode"]);
    let token_key = param_key(&["nested", "token"]);
    let tags_key = param_key(&["nested", "tags"]);
    let extra_key = param_key(&["extra"]);
    let (url_label, url_value, url_kind, url_required) = text_meta(&model, &url_key).expect("url field");
    assert_eq!(url_label, "地址");
    assert_eq!(url_value, "https://a.example");
    assert_eq!(url_kind, TextValueKind::Text);
    assert!(url_required);
    assert_eq!(text_meta(&model, &timeout_key).unwrap().2, TextValueKind::Number);
    assert_eq!(text_value(&model, &timeout_key), Some("1.5".to_string()));
    assert_eq!(text_meta(&model, &retries_key).unwrap().2, TextValueKind::Integer);
    assert_eq!(bool_value(&model, &enabled_key), Some(true));
    assert_eq!(choice_value(&model, &mode_key), Some(serde_json::json!("fast")));
    assert_eq!(choice_labels(&model, &mode_key), vec!["fast", "safe"]);
    assert_eq!(text_value(&model, &token_key), Some("t0".to_string()));
    assert_eq!(text_meta(&model, &token_key).unwrap().0, "令牌");
    assert_eq!(text_value(&model, &tags_key), Some("x".to_string()));
    let (extra_label, extra_value, extra_kind, _) = text_meta(&model, &extra_key).expect("extra field");
    assert_eq!(extra_label, "extra");
    assert!(
        matches!(find_field(&model, &extra_key), Some(InspectorField::Text { hint, .. }) if hint == "额外参数")
    );
    assert_eq!(extra_value, "{\"k\":1}");
    assert_eq!(extra_kind, TextValueKind::Json);
    state.drain_intents();

    // URL: empty fails required minLength, validation errors are Chinese and no intent is emitted.
    assert!(state.begin_edit_field(url_key.clone(), "https://a.example", TextValueKind::Text));
    assert!(!state.apply_edit_field(""));
    assert!(state.inspector_errors().iter().any(|error| error.path.contains("url")
        && error.message.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))));
    assert_eq!(state.editing_key(), Some(&url_key));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_edit_field("https://b.example"));
    assert!(matches!(
        pending_update_kind(&state),
        Some(NodeKind::Plugin { params, .. }) if params["url"] == serde_json::json!("https://b.example") && params["nested"]["token"] == serde_json::json!("t0")
    ));
    assert!(state.editing_key().is_none());
    apply_last_update(&mut state);
    assert_eq!(
        text_value(&state.inspector_model().unwrap(), &url_key),
        Some("https://b.example".to_string())
    );

    // Number / integer parsing failures.
    assert!(!state.apply_field_text(timeout_key.clone(), TextValueKind::Number, "abc"));
    assert!(state.inspector_errors()[0].message.contains("有效数字"));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_field_text(timeout_key.clone(), TextValueKind::Number, "2.5"));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { params, .. }) if params["timeout"] == serde_json::json!(2.5))
    );
    apply_last_update(&mut state);
    assert!(!state.apply_field_text(retries_key.clone(), TextValueKind::Integer, "1.5"));
    assert!(state.inspector_errors()[0].message.contains("有效整数"));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_field_text(retries_key.clone(), TextValueKind::Integer, "4"));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { params, .. }) if params["retries"] == serde_json::json!(4))
    );
    apply_last_update(&mut state);

    // Boolean toggle + enum choice validation.
    assert!(state.apply_inspector_bool(&["enabled".to_string()], false));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { params, .. }) if params["enabled"] == serde_json::json!(false))
    );
    apply_last_update(&mut state);
    assert_eq!(bool_value(&state.inspector_model().unwrap(), &enabled_key), Some(false));
    assert!(!state.apply_inspector_choice(&mode_key, serde_json::json!("bad")));
    assert!(
        state.inspector_errors().iter().any(|error| error.path.contains("mode") && !error.message.is_empty())
    );
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_inspector_choice(&mode_key, serde_json::json!("safe")));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { params, .. }) if params["mode"] == serde_json::json!("safe"))
    );
    apply_last_update(&mut state);
    assert_eq!(choice_value(&state.inspector_model().unwrap(), &mode_key), Some(serde_json::json!("safe")));

    // Nested object fields preserve sibling values.
    assert!(state.apply_field_text(token_key.clone(), TextValueKind::Text, "t1"));
    assert!(matches!(
        pending_update_kind(&state),
        Some(NodeKind::Plugin { params, .. }) if params["nested"]["token"] == serde_json::json!("t1") && params["nested"]["tags"] == serde_json::json!("x")
    ));
    apply_last_update(&mut state);

    // Nested JSON field: parse error then valid object.
    assert!(!state.apply_field_text(extra_key.clone(), TextValueKind::Json, "{bad"));
    assert!(state.inspector_errors()[0].message.contains("JSON 无效"));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_field_text(extra_key.clone(), TextValueKind::Json, "{\"k\":2}"));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { params, .. }) if params["extra"] == serde_json::json!({"k": 2}))
    );
    apply_last_update(&mut state);
    assert_eq!(text_value(&state.inspector_model().unwrap(), &extra_key), Some("{\"k\":2}".to_string()));

    // Root raw-JSON fallback for a schema without authored fields.
    let f_id = NodeId::from("f");
    assert!(state.open_inspector_for(&f_id));
    let free_model = state.inspector_model().expect("free plugin model");
    assert!(free_model.errors.is_empty());
    assert_eq!(text_value(&free_model, &InspectorFieldKey::PluginRawJson), Some("{\"a\":1}".to_string()));
    assert_eq!(text_meta(&free_model, &InspectorFieldKey::PluginRawJson).unwrap().2, TextValueKind::Json);
    state.drain_intents();
    assert!(!state.apply_field_text(InspectorFieldKey::PluginRawJson, TextValueKind::Json, "not json"));
    assert!(state.inspector_errors()[0].message.contains("JSON 无效"));
    assert!(state.pending_intents().is_empty());
    assert!(state.apply_field_text(InspectorFieldKey::PluginRawJson, TextValueKind::Json, "{\"b\":2}"));
    assert!(
        matches!(pending_update_kind(&state), Some(NodeKind::Plugin { type_id, params }) if type_id.as_str() == "acme.free" && params == serde_json::json!({"b": 2}))
    );
    apply_last_update(&mut state);
    assert_eq!(
        text_value(&state.inspector_model().unwrap(), &InspectorFieldKey::PluginRawJson),
        Some("{\"b\":2}".to_string())
    );
    assert!(host.snapshot().len() >= 9);

    // Required-field violations found by validate_params are shown in the model.
    let mut invalid_params = valid_plugin_params();
    invalid_params.as_object_mut().unwrap().remove("url");
    let invalid_doc =
        doc(vec![n("bad", "缺字段", NodeKind::plugin("acme.http", invalid_params), 0.0, 0.0)], Vec::new());
    let reg_for_bad = {
        let mut registry = builtin();
        registry
            .register(plugin_descriptor("acme.http", "HTTP 请求", "调用外部接口", plugin_schema()))
            .unwrap();
        registry
    };
    let (mut bad_state, bad_host) = state_with_registry(invalid_doc, reg_for_bad);
    let bad_id = NodeId::from("bad");
    assert!(bad_state.open_inspector_for(&bad_id));
    let bad_model = bad_state.inspector_model().expect("invalid plugin model");
    assert!(bad_model.errors.iter().any(|error| error.path.contains("url") && !error.message.is_empty()));
    bad_state.drain_intents();
    assert!(!bad_state.apply_inspector_bool(&["enabled".to_string()], false));
    assert!(bad_state.inspector_errors().iter().any(|error| error.path.contains("url")));
    assert!(bad_state.pending_intents().is_empty());
    assert_eq!(bad_host.snapshot().len(), 1); // only OpenInspector

    // Unregistered plugin type is reported and cannot be saved.
    let unknown_doc = doc(
        vec![n("u", "未知插件", NodeKind::plugin("missing.type", serde_json::json!({})), 0.0, 0.0)],
        Vec::new(),
    );
    let (mut unknown_state, unknown_host) = state_with_registry(unknown_doc, builtin());
    let u_id = NodeId::from("u");
    assert!(unknown_state.open_inspector_for(&u_id));
    let unknown_model = unknown_state.inspector_model().expect("unknown plugin model");
    assert!(unknown_model.errors.iter().any(|error| error.message.contains("未注册的节点类型")));
    assert!(matches!(
        find_field(&unknown_model, &InspectorFieldKey::PluginRawJson),
        Some(InspectorField::Text { .. })
    ));
    unknown_state.drain_intents();
    assert!(!unknown_state.apply_field_text(InspectorFieldKey::PluginRawJson, TextValueKind::Json, "{}"));
    assert!(unknown_state.inspector_errors()[0].message.contains("未注册的节点类型"));
    assert!(unknown_state.pending_intents().is_empty());
    assert_eq!(unknown_host.snapshot().len(), 1);
}

#[test]
fn run_overlay_projects_node_edge_port_and_run_status_without_scene_loss() {
    let loader = n("l", "资料", NodeKind::loader(LoaderConfig::prompt("ctx")), 0.0, 0.0);
    let agent_node = agent("a", "代理", "c1", 360.0, 0.0);
    let relay_node = relay("r", "中转", 720.0, 0.0);
    let edges = vec![
        FlowEdge::new("e_ctx", PortRef::new("l", "context"), PortRef::new("a", "context")),
        FlowEdge::new("e_out", PortRef::new("a", "output"), PortRef::new("r", "input")),
    ];
    let document = doc(vec![loader, agent_node, relay_node], edges);
    let (mut state, _host) = state_with_registry(document.clone(), builtin());
    assert_eq!(state.node_status(&NodeId::from("l")), NodeRunStatus::Idle);
    assert_eq!(state.edge_status(&EdgeId::from("e_ctx")), EdgeRunStatus::Idle);
    assert_eq!(state.edge_status(&EdgeId::from("e_out")), EdgeRunStatus::Idle);
    assert_eq!(state.scene_stats(), (3, 2));

    let overlay = RunOverlay::new()
        .with_run_status(RunStatus::WaitingForUser)
        .with_node("l", NodeRunStatus::Running)
        .with_node("a", NodeRunStatus::WaitingForUser)
        .with_node("r", NodeRunStatus::Completed)
        .with_edge("e_ctx", EdgeRunStatus::Failed)
        .with_port(PortRef::new("l", "context"), NodeRunStatus::Interrupted);
    state.apply_overlay(overlay.clone());
    assert_eq!(state.overlay().run_status, Some(RunStatus::WaitingForUser));
    assert_eq!(state.scene_stats(), (3, 2));
    assert_eq!(state.node_status(&NodeId::from("l")), NodeRunStatus::Running);
    assert_eq!(state.node_status(&NodeId::from("a")), NodeRunStatus::WaitingForUser);
    assert_eq!(state.node_status(&NodeId::from("r")), NodeRunStatus::Completed);
    assert_eq!(state.node_status(&NodeId::from("missing")), NodeRunStatus::Idle);
    assert_eq!(state.edge_status(&EdgeId::from("e_ctx")), EdgeRunStatus::Failed);
    assert_eq!(state.edge_status(&EdgeId::from("e_out")), EdgeRunStatus::Completed);
    assert_eq!(state.edge_status(&EdgeId::from("missing")), EdgeRunStatus::Idle);
    assert_eq!(state.port_status(&PortRef::new("l", "context")), NodeRunStatus::Interrupted);
    assert_eq!(state.port_status(&PortRef::new("a", "input")), NodeRunStatus::WaitingForUser);
    assert_eq!(state.port_status(&PortRef::new("r", "input")), NodeRunStatus::Completed);

    // Derived edge status: target precedence, otherwise source; explicit edge wins.
    let derived =
        RunOverlay::new().with_node("a", NodeRunStatus::Running).with_node("r", NodeRunStatus::Idle);
    state.apply_overlay(derived);
    assert_eq!(state.edge_status(&EdgeId::from("e_out")), EdgeRunStatus::Active);
    let target_completed =
        RunOverlay::new().with_node("a", NodeRunStatus::Failed).with_node("r", NodeRunStatus::Completed);
    state.apply_overlay(target_completed);
    assert_eq!(state.edge_status(&EdgeId::from("e_out")), EdgeRunStatus::Completed);
    let explicit =
        RunOverlay::new().with_node("r", NodeRunStatus::Completed).with_edge("e_out", EdgeRunStatus::Skipped);
    state.apply_overlay(explicit);
    assert_eq!(state.edge_status(&EdgeId::from("e_out")), EdgeRunStatus::Skipped);

    // Disabled node projects as Bypassed regardless of overlay state.
    let mut disabled = document.clone();
    disabled.nodes[1].enabled = false;
    state.apply_document(disabled);
    assert_eq!(state.node_status(&NodeId::from("a")), NodeRunStatus::Bypassed);
    assert_eq!(state.port_status(&PortRef::new("a", "input")), NodeRunStatus::Bypassed);

    // Applying an overlay never rebuilds or loses the in-flight scene override.
    let (mut dragging, _) = state_with_registry(document, builtin());
    let a_id = NodeId::from("a");
    assert!(dragging.begin_node_drag(&a_id, Point::new(370.0, 20.0)));
    assert!(dragging.move_drag(Point::new(470.0, 60.0)));
    let expected = Point::new(460.0, 40.0);
    dragging.apply_overlay(overlay);
    assert_eq!(dragging.node_drag_position().map(|(_, pos)| pos), Some(expected));
    let moved = relay("a", "代理", expected.x, expected.y);
    let moved_port = geometry_for_node(&moved, dragging.registry()).output("output").unwrap().center;
    assert_eq!(
        dragging.hit_test(dragging.world_to_local(moved_port)),
        HitTarget::Port(PortRef::new("a", "output"))
    );
    assert_eq!(dragging.scene_stats(), (3, 2));
}

#[test]
fn ghost_markers_are_capped_filtered_and_never_enter_document_or_hit_test() {
    let a1 = agent("a1", "甲代理", "c1", 0.0, 0.0);
    let a2 = agent("a2", "乙代理", "c2", 300.0, 0.0);
    let r = relay("r", "中转", 600.0, 0.0);
    let document = doc(vec![a1, a2, r], Vec::new());
    let activities = vec![
        SubagentActivity::new("a1", ["子1", "子2", "子3", "子4"]),
        SubagentActivity::new("a1", ["子5"]),
        SubagentActivity::new("a2", ["乙子"]),
        SubagentActivity::new("r", ["不该出现"]),
        SubagentActivity::new("missing", ["幽灵"]),
        SubagentActivity::new("a2", Vec::<&str>::new()),
    ];
    let props = WorkflowMapProps::new(document.clone(), builtin())
        .with_subagent_activities(activities)
        .with_ghost_limit(2);
    let mut state = WorkflowMapState::new(props);
    assert_eq!(state.ghost_markers().len(), 2);
    let first = &state.ghost_markers()[0];
    assert_eq!(first.agent_node_id, NodeId::from("a1"));
    assert_eq!(first.names, vec!["子1", "子2"]);
    assert_eq!(first.overflow, 3);
    let second = &state.ghost_markers()[1];
    assert_eq!(second.agent_node_id, NodeId::from("a2"));
    assert_eq!(second.names, vec!["乙子"]);
    assert_eq!(second.overflow, 0);

    state.apply_ghost_limit(0);
    let capped = state.ghost_markers();
    assert_eq!(capped.len(), 2);
    assert!(capped[0].names.is_empty());
    assert_eq!(capped[0].overflow, 5);
    assert!(capped[1].names.is_empty());
    assert_eq!(capped[1].overflow, 1);
    state.apply_ghost_limit(10);
    assert_eq!(state.ghost_markers()[0].names.len(), 5);
    assert_eq!(state.ghost_markers()[0].overflow, 0);

    // Ghost data is projection-only: no document, port, or hit-test mutation.
    assert_eq!(state.document(), &document);
    assert_eq!(state.scene_stats(), (3, 0));
    let a1_node = state.document().node(&NodeId::from("a1")).unwrap();
    let output = geometry_for_node(a1_node, state.registry()).output("output").unwrap().center;
    assert_eq!(state.hit_test(state.world_to_local(output)), HitTarget::Port(PortRef::new("a1", "output")));
    state.apply_subagent_activities(Vec::new());
    assert!(state.ghost_markers().is_empty());
    assert_eq!(state.scene_stats(), (3, 0));
}

fn large_document() -> WorkflowDocument {
    let mut nodes = Vec::with_capacity(100);
    for i in 0..100 {
        nodes.push(
            FlowNode::new(format!("n{i}"), format!("节点{i:03}"), NodeKind::relay())
                .with_position(Point::new((i % 10) as f32 * 300.0, (i / 10) as f32 * 180.0)),
        );
    }
    let mut seen = HashSet::new();
    let mut edges = Vec::with_capacity(200);
    for k in 0..200 {
        let from = k % 100;
        let offset = if k < 100 { 17 + (k % 7) } else { 30 + (k % 7) };
        let to = (from + offset) % 100;
        assert!(seen.insert((from, to)), "benchmark edges must be unique");
        edges.push(FlowEdge::new(
            format!("e{k}"),
            PortRef::new(format!("n{from}"), "output"),
            PortRef::new(format!("n{to}"), "input"),
        ));
    }
    doc(nodes, edges)
}

#[test]
fn benchmark_100_nodes_200_edges_layout_and_cached_interactions() {
    let document = large_document();
    let registry = builtin();
    let benchmark = measure_layout(&document, &registry, 20);
    assert_eq!(benchmark.nodes, 100);
    assert_eq!(benchmark.edges, 200);
    assert_eq!(benchmark.iterations, 20);
    assert!(benchmark.elapsed_micros > 0, "layout benchmark must record nonzero CPU time");
    assert!(benchmark.micros_per_iteration() > 0.0);
    assert!(
        benchmark.micros_per_iteration() < 100_000.0,
        "layout build should stay far below 100 ms per iteration; this is not a GPU frame-rate claim"
    );
    eprintln!(
        "measure_layout: 100 nodes / 200 edges, {} iters, {} us total, {:.1} us/iter",
        benchmark.iterations,
        benchmark.elapsed_micros,
        benchmark.micros_per_iteration()
    );

    let (mut state, _host) = state_with_registry(document.clone(), registry.clone());
    assert_eq!(state.scene_stats(), (100, 200));
    let n0 = NodeId::from("n0");
    let port_world = geometry_for_node(&document.nodes[0], &registry).output("output").unwrap().center;
    let start = Instant::now();
    for step in 0..40 {
        let overlay = RunOverlay::new()
            .with_run_status(RunStatus::Running)
            .with_node("n0", NodeRunStatus::Running)
            .with_node("n99", NodeRunStatus::Completed);
        state.apply_overlay(overlay);
        state.apply_selection(if step % 2 == 0 {
            FlowSelection::Node(n0.clone())
        } else {
            FlowSelection::Edge(EdgeId::from("e0"))
        });
        assert_eq!(
            state.hit_test(state.world_to_local(port_world)),
            HitTarget::Port(PortRef::new("n0", "output"))
        );
        assert_eq!(state.edge_status(&EdgeId::from("e0")), EdgeRunStatus::Active);
        state.apply_overlay(RunOverlay::new());
    }
    let overlay_cycle_us = start.elapsed().as_micros();
    eprintln!("40 overlay/selection/hit cycles on cached 100/200 scene: {overlay_cycle_us} us");
    assert_eq!(state.scene_stats(), (100, 200));

    let (mut dragging, _host) = state_with_registry(document, registry);
    assert!(dragging.begin_node_drag(&n0, Point::new(110.0, 70.0)));
    let start = Instant::now();
    for step in 1..=20 {
        assert!(dragging.move_drag(Point::new(110.0 + step as f32 * 3.0, 70.0 + step as f32 * 2.0)));
    }
    let move_us = start.elapsed().as_micros();
    let moved = dragging.node_drag_position().map(|(id, pos)| (id.clone(), pos)).expect("drag position");
    assert_ne!(moved.1, Point::new(0.0, 0.0));
    let intent = dragging.finish_drag().expect("move intent");
    assert!(matches!(intent, WorkflowIntent::MoveNode { node_id, .. } if node_id == n0));
    eprintln!("20 move_drag updates on high-degree n0: {move_us} us");
    assert_eq!(dragging.scene_stats(), (100, 200));
}

#[test]
fn ctrl_right_drag_cut_removes_every_crossed_edge() {
    let a = relay("a", "甲", 0.0, 0.0);
    let b = relay("b", "乙", 500.0, 0.0);
    let c = relay("c", "丙", 0.0, 240.0);
    let d = relay("d", "丁", 500.0, 240.0);
    let edges = vec![
        FlowEdge::new("e0", PortRef::new("a", "output"), PortRef::new("b", "input")),
        FlowEdge::new("e1", PortRef::new("c", "output"), PortRef::new("d", "input")),
    ];
    let document = doc(vec![a, b, c, d], edges);
    let (mut state, host) = state_with_registry(document, builtin());
    let start = state.world_to_local(Point::new(250.0, -80.0));
    let end = state.world_to_local(Point::new(250.0, 380.0));
    state.begin_cut_drag(start);
    assert!(state.pointer_move(end));
    assert_eq!(state.cut_drag_line(), Some((start, end)));
    state.drain_intents();
    assert!(state.pointer_up(end).is_some());
    let deleted: Vec<String> = state
        .pending_intents()
        .iter()
        .filter_map(|intent| match intent {
            WorkflowIntent::DeleteEdge { edge_id } => Some(edge_id.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(deleted, vec!["e0".to_string(), "e1".to_string()]);
    assert_eq!(
        host.snapshot().iter().filter(|intent| matches!(intent, WorkflowIntent::DeleteEdge { .. })).count(),
        2
    );

    // A line that does not cross any curve removes nothing.
    let (mut untouched, _) = state_with_registry_from_test_doc();
    let start = untouched.world_to_local(Point::new(-80.0, -80.0));
    let end = untouched.world_to_local(Point::new(-40.0, -40.0));
    untouched.begin_cut_drag(start);
    untouched.pointer_up(end);
    assert!(untouched.pending_intents().is_empty());
}

fn state_with_registry_from_test_doc() -> (WorkflowMapState, Arc<RecordingHost>) {
    let a = relay("a", "甲", 0.0, 0.0);
    let b = relay("b", "乙", 500.0, 0.0);
    let edge = FlowEdge::new("e0", PortRef::new("a", "output"), PortRef::new("b", "input"));
    state_with_registry(doc(vec![a, b], vec![edge]), builtin())
}

#[test]
fn right_drag_pans_and_left_marquee_touch_selects_and_moves_group() {
    let a = relay("a", "甲", 0.0, 0.0);
    let b = relay("b", "乙", 300.0, 0.0);
    let c = relay("c", "丙", 0.0, 180.0);
    let mut state = state(doc(vec![a, b, c], vec![]));

    // 空白处右键拖动平移画布。
    let before = state.viewport();
    let start = Point::new(100.0, 300.0);
    assert!(state.pointer_down_secondary(start));
    assert!(state.is_panning());
    assert!(state.pointer_move(Point::new(160.0, 340.0)));
    let panned = state.viewport();
    assert!((panned.x - before.x - 60.0).abs() < 0.001);
    assert!((panned.y - before.y - 40.0).abs() < 0.001);
    assert_eq!(state.pointer_up(Point::new(160.0, 340.0)), None);
    assert!(!state.is_panning());

    // 左键从空白处框选：仅触碰 b 的左上角也会选中，不覆盖下方的 c。
    state.apply_viewport(Viewport { x: 0.0, y: 0.0, zoom: 1.0 });
    state.select(FlowSelection::None);
    state.drain_intents();
    assert_eq!(state.pointer_down_primary(Point::new(-20.0, -20.0), 1), PrimaryPress::Handled);
    assert!(state.marquee_screen_rect().is_some());
    assert!(state.pointer_move(Point::new(305.0, 20.0)));
    assert!(state.node_in_marquee(&NodeId::from("a")));
    assert!(state.node_in_marquee(&NodeId::from("b")));
    assert!(!state.node_in_marquee(&NodeId::from("c")));
    let intent = state.pointer_up(Point::new(305.0, 20.0)).expect("marquee emits selection");
    let FlowSelection::Nodes(ids) = state.selection() else {
        panic!("expected multi-node selection, got {:?}", state.selection());
    };
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&NodeId::from("a")));
    assert!(ids.contains(&NodeId::from("b")));
    assert!(matches!(intent, WorkflowIntent::Select { selection: FlowSelection::Nodes(_) }));

    // 拖动已选中的任一组节点，整组一起移动并只发一次 MoveNodes。
    state.drain_intents();
    let press = state.world_to_local(Point::new(50.0, 40.0));
    assert_eq!(state.pointer_down_primary(press, 1), PrimaryPress::Handled);
    assert!(state.pointer_move(Point::new(press.x + 30.0, press.y + 20.0)));
    let intent = state.pointer_up(Point::new(press.x + 30.0, press.y + 20.0)).expect("group move");
    let WorkflowIntent::MoveNodes { moves } = intent else {
        panic!("expected MoveNodes, got {:?}", intent);
    };
    assert_eq!(moves.len(), 2);
    assert!(moves.iter().any(|(id, position)| {
        id == &NodeId::from("b") && (position.x - 330.0).abs() < 0.001 && (position.y - 20.0).abs() < 0.001
    }));
}
