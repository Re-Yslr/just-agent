//! Embeddable GPUI view + mouse/keyboard interaction for the workflow map.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point as GpuiPoint, Rgba,
    ScrollDelta, ScrollEvent, Task, Window, actions, canvas, div, point, prelude::*, px,
};
use just_flow_core::{
    EdgeId, FlowNode, NodeCategory, NodeId, NodeKind, NodeRunStatus, NodeTypeId, NodeTypeRegistry, Point,
    RunStatus, WorkflowDocument,
};
use just_ui::components::{self, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed};
use just_ui::theme::{Theme, ThemeColors, ThemeMode};

use crate::controller::{PrimaryPress, WorkflowMapState};
use crate::geometry::{
    NODE_BODY_PADDING, NODE_HEADER_HEIGHT, NODE_WIDTH, NodeGeometry, PORT_ROW_HEIGHT, world_to_screen,
};
use crate::inspector::{InspectorField, InspectorFieldKey, InspectorModel, TextValueKind};
use crate::model::{
    AgentSettingsSection, ContextAction, ConversationSettingsOption, EdgeRunStatus, FlowSelection,
    RunOverlay, SubagentActivity, WorkflowIntent, WorkflowMapHost, WorkflowMapProps,
};
use crate::scene::DerivedScene;
use crate::text_input::FlowTextInput;

actions!(just_flow_ui, [MapDeleteSelection, MapCancelInteraction]);

const MAP_CONTEXT: &str = "JustFlowMap";
const GHOST_TICK_MS: u64 = 80;

type FlowTextCallback = Box<dyn Fn(&str, &mut Window, &mut Context<FlowTextInput>) + 'static>;

fn bind_map_keys(cx: &mut App) {
    let context = Some(MAP_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("delete", MapDeleteSelection, context),
        KeyBinding::new("escape", MapCancelInteraction, context),
    ]);
}

fn field_key_slug(key: &InspectorFieldKey) -> String {
    match key {
        InspectorFieldKey::Name => "name".to_string(),
        InspectorFieldKey::LoaderType => "loader-type".to_string(),
        InspectorFieldKey::LoaderValue => "loader-value".to_string(),
        InspectorFieldKey::JudgeCondition => "judge-condition".to_string(),
        InspectorFieldKey::JudgeModelRef => "judge-model-ref".to_string(),
        InspectorFieldKey::PluginParam(path) => format!("plugin-{}", path.join(".")),
        InspectorFieldKey::PluginRawJson => "plugin-raw-json".to_string(),
    }
}

fn field_key(field: &InspectorField) -> &InspectorFieldKey {
    match field {
        InspectorField::Text { key, .. }
        | InspectorField::Bool { key, .. }
        | InspectorField::Choice { key, .. } => key,
    }
}

/// The embeddable workflow map view. Pure state lives in [`WorkflowMapState`], exposed via Deref.
pub struct WorkflowMapView {
    state: WorkflowMapState,
    focus_handle: FocusHandle,
    canvas_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    field_input: Option<Entity<FlowTextInput>>,
    field_input_target: Option<(NodeId, InspectorFieldKey)>,
    palette_input: Option<Entity<FlowTextInput>>,
    ghost_task: Option<Task<()>>,
}

impl WorkflowMapView {
    pub fn new(props: WorkflowMapProps, cx: &mut Context<Self>) -> Self {
        bind_map_keys(cx);
        Self {
            state: WorkflowMapState::new(props),
            focus_handle: cx.focus_handle(),
            canvas_bounds: Rc::new(Cell::new(None)),
            field_input: None,
            field_input_target: None,
            palette_input: None,
            ghost_task: None,
        }
    }

    pub fn from_document(
        document: WorkflowDocument,
        registry: NodeTypeRegistry,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(WorkflowMapProps::new(document, registry), cx)
    }

    pub fn state(&self) -> &WorkflowMapState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut WorkflowMapState {
        &mut self.state
    }

    pub fn with_host(mut self, host: Arc<dyn WorkflowMapHost>) -> Self {
        self.state.set_host(host);
        self
    }

    pub fn set_host(&mut self, host: Arc<dyn WorkflowMapHost>, cx: &mut Context<Self>) {
        self.state.set_host(host);
        cx.notify();
    }

    pub fn set_document(&mut self, document: WorkflowDocument, cx: &mut Context<Self>) {
        if self.state.document() == &document {
            return;
        }
        self.state.apply_document(document);
        self.sync_input_lifecycle(cx);
        cx.notify();
    }

    pub fn set_registry(&mut self, registry: NodeTypeRegistry, cx: &mut Context<Self>) {
        if self.state.registry() == &registry {
            return;
        }
        self.state.apply_registry(registry);
        cx.notify();
    }

    pub fn set_selection(&mut self, selection: FlowSelection, cx: &mut Context<Self>) {
        self.state.apply_selection(selection);
        self.field_input = None;
        self.field_input_target = None;
        cx.notify();
    }

    pub fn set_overlay(&mut self, overlay: RunOverlay, cx: &mut Context<Self>) {
        if self.state.overlay() == &overlay {
            return;
        }
        self.state.apply_overlay(overlay);
        cx.notify();
    }

    pub fn set_subagent_activities(&mut self, activities: Vec<SubagentActivity>, cx: &mut Context<Self>) {
        if self.state.props().subagent_activities == activities {
            return;
        }
        self.state.apply_subagent_activities(activities);
        self.sync_ghost_ticker(cx);
        cx.notify();
    }

    pub fn set_available_conversations(
        &mut self,
        conversations: Vec<crate::model::ConversationOption>,
        cx: &mut Context<Self>,
    ) {
        if self.state.props().available_conversations == conversations {
            return;
        }
        self.state.apply_available_conversations(conversations);
        cx.notify();
    }

    /// Replace the in-memory session model/thinking projection for bound conversations.
    /// This never edits the workflow document; host failures simply leave the previous view.
    pub fn set_conversation_settings(
        &mut self,
        settings: Vec<ConversationSettingsOption>,
        cx: &mut Context<Self>,
    ) {
        if self.state.props().conversation_settings == settings {
            return;
        }
        self.state.apply_conversation_settings(settings);
        cx.notify();
    }

    /// Replace the host-enabled models offered to judge nodes.
    pub fn set_judge_models(&mut self, models: Vec<just_contracts::ModelSpec>, cx: &mut Context<Self>) {
        if self.state.props().judge_models == models {
            return;
        }
        self.state.apply_judge_models(models);
        cx.notify();
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.state.editable() == editable {
            return;
        }
        self.state.apply_editable(editable);
        self.sync_input_lifecycle(cx);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        if self.state.props().theme == theme {
            return;
        }
        self.state.apply_theme(theme);
        if let Some(input) = self.field_input.clone() {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        if let Some(input) = self.palette_input.clone() {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    pub fn set_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        if self.state.props().reduce_motion == reduce_motion {
            return;
        }
        self.state.apply_reduce_motion(reduce_motion);
        self.sync_ghost_ticker(cx);
        cx.notify();
    }

    pub fn set_ghost_limit(&mut self, limit: usize, cx: &mut Context<Self>) {
        self.state.apply_ghost_limit(limit);
        cx.notify();
    }

    pub fn set_viewport(&mut self, viewport: just_flow_core::Viewport, cx: &mut Context<Self>) {
        self.state.apply_viewport(viewport);
        cx.notify();
    }

    /// Locate and highlight a node from the host.
    pub fn focus_node(&mut self, node_id: impl Into<NodeId>, cx: &mut Context<Self>) -> bool {
        let found = self.state.reveal_node(&node_id.into());
        if found {
            cx.notify();
        }
        found
    }

    pub fn drain_intents(&mut self) -> Vec<WorkflowIntent> {
        self.state.drain_intents()
    }

    pub fn stats_for_test(&self) -> (usize, usize) {
        self.state.scene_stats()
    }

    fn local_pointer(&self, window_position: GpuiPoint<Pixels>) -> Point {
        let origin =
            self.canvas_bounds.get().map(|bounds| bounds.origin).unwrap_or_else(|| point(px(0.0), px(0.0)));
        Point::new((window_position.x - origin.x).as_f32(), (window_position.y - origin.y).as_f32())
    }

    fn sync_canvas_size(&mut self) {
        if let Some(bounds) = self.canvas_bounds.get() {
            self.state.set_canvas_size(bounds.size.width.as_f32(), bounds.size.height.as_f32());
        }
    }

    fn sync_input_lifecycle(&mut self, cx: &mut Context<Self>) {
        if self.state.editing.is_none() {
            self.field_input = None;
            self.field_input_target = None;
        } else {
            self.ensure_field_input(cx);
        }
        if self.state.palette.is_none() {
            self.palette_input = None;
        } else if self.palette_input.is_none() {
            self.ensure_palette_input(cx);
        }
    }

    fn ensure_field_input(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.state.editing.clone() else {
            self.field_input = None;
            self.field_input_target = None;
            return;
        };
        let target = (edit.node_id.clone(), edit.key.clone());
        if self.field_input_target.as_ref() == Some(&target) && self.field_input.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        let on_change_weak = weak.clone();
        let on_change: FlowTextCallback = Box::new(move |value, _window, cx| {
            let _ = on_change_weak.update(cx, |view, _cx| {
                view.state.update_edit_draft(value);
            });
        });
        let on_submit: FlowTextCallback = Box::new(move |value, window, cx| {
            let _ = weak.update(cx, |view, cx| {
                view.commit_field_edit(value, window, cx);
            });
        });
        let placeholder = match &edit.key {
            InspectorFieldKey::Name => "节点名称",
            InspectorFieldKey::LoaderValue => "输入加载配置",
            InspectorFieldKey::JudgeCondition => "输入判断条件",
            InspectorFieldKey::JudgeModelRef => "留空则继承全局默认模型",
            InspectorFieldKey::PluginParam(_) => "输入参数值",
            InspectorFieldKey::PluginRawJson => "输入 JSON",
            InspectorFieldKey::LoaderType => "加载类型",
        };
        let theme = self.state.props.theme;
        let input = cx.new(|cx| {
            FlowTextInput::new(
                "flow-field-input",
                edit.draft.clone(),
                placeholder,
                theme,
                Some(on_change),
                Some(on_submit),
                cx,
            )
        });
        self.field_input = Some(input);
        self.field_input_target = Some(target);
    }

    fn ensure_palette_input(&mut self, cx: &mut Context<Self>) {
        if self.state.palette.is_none() {
            self.palette_input = None;
            return;
        }
        if self.palette_input.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        let on_change_weak = weak.clone();
        let on_change: FlowTextCallback = Box::new(move |value, _window, cx| {
            let _ = on_change_weak.update(cx, |view, cx| {
                view.state.set_palette_query(value);
                cx.notify();
            });
        });
        let on_submit: FlowTextCallback = Box::new(move |_value, window, cx| {
            let _ = weak.update(cx, |view, cx| {
                let first = view.state.palette_entries().into_iter().next();
                if let Some(descriptor) = first {
                    view.create_palette_node(&descriptor.type_id, window, cx);
                }
            });
        });
        let theme = self.state.props.theme;
        let input = cx.new(|cx| {
            FlowTextInput::new(
                "flow-palette-input",
                "",
                "搜索节点类型…",
                theme,
                Some(on_change),
                Some(on_submit),
                cx,
            )
        });
        self.palette_input = Some(input);
    }

    fn focus_field_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.field_input {
            let handle = input.read(cx).focus_handle_clone();
            window.focus(&handle, cx);
        }
    }

    fn focus_palette_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.palette_input {
            let handle = input.read(cx).focus_handle_clone();
            window.focus(&handle, cx);
        }
    }

    fn start_edit_field(
        &mut self,
        key: InspectorFieldKey,
        value: String,
        kind: TextValueKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.begin_edit_field(key, value, kind) {
            self.ensure_field_input(cx);
            self.focus_field_input(window, cx);
            cx.notify();
        }
    }

    fn commit_field_edit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.apply_edit_field(text) {
            self.field_input = None;
            self.field_input_target = None;
            window.focus(&self.focus_handle, cx);
        } else {
            self.focus_field_input(window, cx);
        }
        cx.notify();
    }

    fn cancel_field_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.cancel_edit_field();
        self.field_input = None;
        self.field_input_target = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn close_field_if_missing(&mut self) {
        if self.state.editing.is_none() {
            self.field_input = None;
            self.field_input_target = None;
        }
    }

    fn open_palette_at(&mut self, world: Point, screen: Point, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.open_palette(world, screen) {
            self.palette_input = None;
            self.ensure_palette_input(cx);
            self.focus_palette_input(window, cx);
            self.field_input = None;
            self.field_input_target = None;
            cx.notify();
        }
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.close_palette();
        self.palette_input = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn create_palette_node(&mut self, type_id: &NodeTypeId, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.create_node_from_palette(type_id) {
            self.palette_input = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn invoke_context_action(&mut self, action: ContextAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.invoke_context_action(action) {
            self.ensure_field_input(cx);
            self.focus_field_input(window, cx);
            cx.notify();
        }
    }

    fn sync_ghost_ticker(&mut self, cx: &mut Context<Self>) {
        let active = !self.state.props.reduce_motion && !self.state.ghost_markers().is_empty();
        if !active {
            self.ghost_task = None;
            return;
        }
        if self.ghost_task.is_some() {
            return;
        }
        self.ghost_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(GHOST_TICK_MS)).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let active =
                            !view.state.props.reduce_motion && !view.state.ghost_markers().is_empty();
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn ghost_opacity(&self) -> f32 {
        if self.state.props.reduce_motion {
            return 0.8;
        }
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        let elapsed = EPOCH.get_or_init(Instant::now).elapsed().as_secs_f32();
        let phase = (elapsed / 4.0).fract() * std::f32::consts::TAU;
        0.2 + 0.7 * (0.5 - 0.5 * phase.cos())
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_canvas_size();
        window.focus(&self.focus_handle, cx);
        let local = self.local_pointer(event.position);
        match event.button {
            MouseButton::Middle => {
                self.state.close_context_menu();
                self.state.close_palette();
                self.palette_input = None;
                self.state.begin_pan(local);
                cx.notify();
            }
            MouseButton::Right => {
                if event.modifiers.control && self.state.props.editable {
                    self.state.close_context_menu();
                    self.state.close_palette();
                    self.palette_input = None;
                    self.state.begin_cut_drag(local);
                    cx.notify();
                    return;
                }
                // 右键空白拖动平移画布；右键节点/端口仍打开上下文菜单。
                if self.state.pointer_down_secondary(local) {
                    self.palette_input = None;
                    cx.notify();
                    return;
                }
                let hit = self.state.hit_test(local);
                match hit {
                    crate::geometry::HitTarget::Node(node_id) => {
                        self.state.open_context_menu(node_id, local);
                        self.state.close_palette();
                        self.palette_input = None;
                    }
                    crate::geometry::HitTarget::Port(port) => {
                        self.state.open_context_menu(port.node_id, local);
                        self.state.close_palette();
                        self.palette_input = None;
                    }
                    _ => {
                        self.state.close_context_menu();
                        self.state.close_palette();
                        self.palette_input = None;
                    }
                }
                cx.notify();
            }
            MouseButton::Left => {
                self.palette_input = None;
                self.field_input = None;
                self.field_input_target = None;
                match self.state.pointer_down_primary(local, event.click_count) {
                    PrimaryPress::OpenPalette { world, screen } => {
                        self.open_palette_at(world, screen, window, cx);
                    }
                    PrimaryPress::Handled => cx.notify(),
                }
            }
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let local = self.local_pointer(event.position);
        if self.state.pointer_move(local) {
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.drag.is_none() {
            return;
        }
        let local = self.local_pointer(event.position);
        self.state.pointer_up(local);
        cx.notify();
    }

    fn on_mouse_up_out(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.drag.is_some() {
            self.state.finish_drag();
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let local = self.local_pointer(event.position);
        let delta_y = match event.delta {
            ScrollDelta::Pixels(delta) => delta.y.as_f32(),
            ScrollDelta::Lines(delta) => delta.y * 32.0,
        };
        if self.state.scroll_zoom(local, delta_y) {
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn delete_selected_action(
        &mut self,
        _: &MapDeleteSelection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.delete_selected() {
            cx.notify();
        }
    }

    fn cancel_action(&mut self, _: &MapCancelInteraction, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.drag.is_some() {
            self.state.cancel_drag();
        } else if self.state.palette.is_some() {
            self.close_palette(window, cx);
        } else if self.state.agent_settings_section().is_some() {
            self.state.close_agent_settings_menu();
        } else if self.state.context_menu.is_some() {
            self.state.close_context_menu();
        } else if self.state.editing.is_some() {
            self.cancel_field_edit(window, cx);
            return;
        } else if self.state.inspector_open {
            self.state.close_inspector();
            self.field_input = None;
            self.field_input_target = None;
        } else {
            self.state.apply_selection(FlowSelection::None);
            self.state.clear_focus();
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn render_node(
        &self,
        node: &FlowNode,
        geometry: &NodeGeometry,
        scene: &DerivedScene,
        theme: &Theme,
    ) -> Div {
        let c = theme.colors;
        let zoom = self.state.viewport().zoom;
        let viewport = self.state.viewport();
        let screen = world_to_screen(&viewport, Point::new(geometry.rect.x, geometry.rect.y));
        let width_px = geometry.rect.width * zoom;
        let height_px = geometry.rect.height * zoom;
        let node_id = &geometry.node_id;
        let status = self.state.node_status(node_id);
        let bypassed = !node.enabled || scene.bypassed.contains(node_id);
        let blocked = scene.blocked.contains(node_id);
        let selected = self.state.selection().contains_node(node_id) || self.state.node_in_marquee(node_id);
        let focused = self.state.focused_node.as_ref() == Some(node_id);
        let is_leader = self.state.document().leader_node_id.as_ref() == Some(node_id);
        let (category_icon, accent, _soft) = category_style(theme, node.kind.category());
        let text_color = if bypassed || blocked { c.text_muted } else { c.text_primary };
        let node_status_color = status_color(theme, status);
        let border_color = if selected {
            c.accent
        } else if focused {
            c.focus_ring
        } else if bypassed || blocked {
            c.border
        } else {
            c.border_strong
        };
        let settings_label = if selected {
            node.conversation_id().and_then(|conversation_id| {
                self.state.conversation_settings(conversation_id).map(|settings| {
                    format!("{} · {}", settings.selected_model_label(), settings.selected_thinking_label())
                })
            })
        } else {
            None
        };
        let label_height = 24.0;
        let mut wrapper = div()
            .absolute()
            .left(px(screen.x))
            .top(px(if settings_label.is_some() { screen.y - label_height } else { screen.y }))
            .w(px(width_px))
            .flex()
            .flex_col()
            .gap(px(4.0));
        if let Some(label) = settings_label {
            wrapper = wrapper.child(
                div()
                    .h(px(20.0))
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.elevated)
                    .text_size(theme.typography.micro)
                    .text_color(c.text_primary)
                    .overflow_hidden()
                    .child(icons::icon(Icon::Cpu).size(px(11.0)).text_color(c.accent))
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        let mut card = div()
            .relative()
            .w(px(width_px))
            .h(px(height_px))
            .rounded(theme.radii.md * zoom)
            .when(selected || focused, |this| this.border_2())
            .when(!(selected || focused), |this| this.border_1())
            .border_color(border_color)
            .bg(if bypassed || blocked { c.surface_muted } else { c.surface })
            .opacity(if bypassed || blocked { 0.62 } else { 1.0 });
        let show_text = zoom >= 0.5;
        if show_text {
            let header_height = NODE_HEADER_HEIGHT * zoom;
            let badge_scale = zoom.min(1.0);
            let mut header = div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(width_px))
                .h(px(header_height))
                .flex()
                .items_center()
                .gap(px(6.0 * zoom))
                .px(px(8.0 * zoom))
                .border_b_1()
                .border_color(c.border)
                .child(icons::icon(category_icon).size(px(16.0 * zoom)).text_color(if bypassed {
                    c.text_muted
                } else {
                    accent
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(theme.typography.sm * zoom)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_color)
                        .child(node.name.clone()),
                );
            if is_leader {
                header = header.child(
                    div()
                        .flex_none()
                        .px(px(4.0 * badge_scale))
                        .rounded(theme.radii.xs * badge_scale)
                        .bg(c.accent_soft)
                        .text_color(c.accent)
                        .text_size(theme.typography.micro * zoom)
                        .child("首领"),
                );
            }
            let status_label = if blocked {
                "已屏蔽"
            } else if bypassed {
                "已旁路"
            } else {
                status.label_zh()
            };
            header = header.child(
                div()
                    .flex_none()
                    .text_size(theme.typography.micro * zoom)
                    .text_color(node_status_color)
                    .child(status_label),
            );
            card = card.child(header);
            let label_width = (NODE_WIDTH - 28.0) * 0.5 * zoom;
            for (row, port) in geometry.inputs.iter().enumerate() {
                let y = (NODE_HEADER_HEIGHT + NODE_BODY_PADDING + row as f32 * PORT_ROW_HEIGHT) * zoom;
                card = card.child(
                    div()
                        .absolute()
                        .left(px(10.0 * zoom))
                        .top(px(y))
                        .w(px(label_width))
                        .h(px(PORT_ROW_HEIGHT * zoom))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .text_size(theme.typography.micro * zoom)
                        .text_color(c.text_secondary)
                        .child(port_label(&port.port.port)),
                );
            }
            for (row, port) in geometry.outputs.iter().enumerate() {
                let y = (NODE_HEADER_HEIGHT + NODE_BODY_PADDING + row as f32 * PORT_ROW_HEIGHT) * zoom;
                card = card.child(
                    div()
                        .absolute()
                        .right(px(10.0 * zoom))
                        .top(px(y))
                        .w(px(label_width))
                        .h(px(PORT_ROW_HEIGHT * zoom))
                        .flex()
                        .items_center()
                        .justify_end()
                        .overflow_hidden()
                        .text_size(theme.typography.micro * zoom)
                        .text_color(c.text_secondary)
                        .child(port_label(&port.port.port)),
                );
            }
        }
        let dot_size = (10.0 * zoom).max(5.0);
        let link_hover = self.state.link_hover.as_ref();
        let link_from = self.state.link_draft().map(|(from, _)| from.clone());
        for port in geometry.inputs.iter().chain(geometry.outputs.iter()) {
            let row_center = port.center.y - geometry.rect.y;
            let rel_y = row_center * zoom - dot_size * 0.5;
            let rel_x = if geometry.inputs.iter().any(|input| input.port == port.port) {
                -dot_size * 0.5
            } else {
                width_px - dot_size * 0.5
            };
            let mut color = status_color(theme, self.state.port_status(&port.port));
            let mut filled = false;
            if let Some(from) = &link_from {
                if *from == port.port {
                    color = accent;
                    filled = true;
                }
            }
            if let Some((target, check)) = link_hover {
                if *target == port.port {
                    color = if check.is_valid() { c.accent } else { c.danger };
                    filled = true;
                }
            }
            card = card.child(
                div()
                    .absolute()
                    .left(px(rel_x))
                    .top(px(rel_y))
                    .w(px(dot_size))
                    .h(px(dot_size))
                    .rounded_full()
                    .border_1()
                    .border_color(color)
                    .bg(if filled { color } else { c.surface }),
            );
        }
        wrapper.child(card)
    }

    fn render_ghosts(&self, theme: &Theme) -> Option<Div> {
        let markers = self.state.ghost_markers();
        if markers.is_empty() {
            return None;
        }
        let scene = self.state.scene.borrow();
        let viewport = self.state.viewport();
        let zoom = viewport.zoom;
        let c = theme.colors;
        let mut layer = div().absolute().size_full();
        let mut any = false;
        for marker in markers {
            let Some(node) = scene.node(&marker.agent_node_id) else {
                continue;
            };
            let screen = world_to_screen(&viewport, Point::new(node.rect.x, node.rect.y));
            let x = (screen.x + 10.0 * zoom).min((self.state.canvas_size().0 - 20.0).max(0.0));
            let y = (screen.y - 22.0 * zoom).max(4.0);
            let mut chips = div().flex().items_center().gap(theme.spacing.xs);
            if zoom >= 0.45 {
                for name in &marker.names {
                    chips = chips.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(theme.spacing.xs)
                            .rounded(theme.radii.pill)
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface)
                            .text_size(theme.typography.micro)
                            .text_color(c.text_secondary)
                            .child(div().size(px(5.0)).rounded_full().bg(c.accent))
                            .child(truncate_label(name, 12)),
                    );
                }
                if marker.overflow > 0 {
                    chips = chips.child(
                        div()
                            .px(theme.spacing.xs)
                            .rounded(theme.radii.pill)
                            .bg(c.surface_muted)
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(format!("+{}", marker.overflow)),
                    );
                }
            }
            if marker.names.is_empty() && marker.overflow == 0 {
                continue;
            }
            any = true;
            layer = layer
                .child(div().absolute().left(px(x)).top(px(y)).opacity(self.ghost_opacity()).child(chips));
        }
        if any { Some(layer) } else { None }
    }

    fn render_inspector(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.state.inspector_model()?;
        let c = theme.colors;
        let editable = model.can_edit;
        let mut panel = div()
            .id("flow-inspector")
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(336.0))
            .occlude()
            .flex()
            .flex_col()
            .bg(c.surface)
            .border_l_1()
            .border_color(c.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Middle, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()));
        let mut header = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.lg)
            .h(theme.metrics.top_bar)
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child(format!("{} · {}", model.title, model.kind_label)),
            );
        if !editable {
            header =
                header.child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("只读"));
        }
        header = header.child(components::icon_button(theme, "flow-inspector-close", Icon::X).on_click(
            cx.listener(|this, _, window, cx| {
                this.state.close_inspector();
                this.field_input = None;
                this.field_input_target = None;
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }),
        ));
        panel = panel.child(header);
        let mut body = div()
            .id("flow-inspector-body")
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .flex_1()
            .overflow_y_scroll();
        if !editable {
            body = body.child(
                div()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child("当前运行快照或只读策略下不能修改节点参数。"),
            );
        }
        for field in &model.fields {
            body = body.child(self.render_inspector_field(&model, field, theme, cx));
        }
        for info in &model.info {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(info.label.clone()),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(info.value.clone()),
                    ),
            );
        }
        if let Some(node) = self.state.document().node(&model.node_id) {
            if matches!(node.kind, NodeKind::Dispatch { .. }) {
                body = body.child(self.render_dispatch_editor(&model, theme, cx));
            }
        }
        if model.bound_conversation.is_some() {
            body = body.child(self.render_conversation_binder(&model, theme, cx));
        }
        let mut errors: Vec<(String, String)> = Vec::new();
        for error in model.errors.iter().chain(self.state.inspector_errors.iter()) {
            let key = (error.path.clone(), error.message.clone());
            if !errors.contains(&key) {
                errors.push(key);
            }
        }
        if !errors.is_empty() {
            let mut error_box = div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xxs)
                .p(theme.spacing.sm)
                .rounded(theme.radii.sm)
                .bg(c.danger_soft);
            for (path, message) in errors {
                error_box = error_box.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.danger)
                        .child(format!("{path}  {message}")),
                );
            }
            body = body.child(error_box);
        }
        Some(motion::reveal(
            ("flow-inspector-panel", self.state.transition_epoch()),
            panel.child(body),
            self.state.reveal_spec(MotionSpeed::Normal, 0.0),
        ))
    }

    fn render_inspector_field(
        &self,
        model: &InspectorModel,
        field: &InspectorField,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let editable = model.can_edit;
        let editing = self.state.editing.as_ref().filter(|edit| edit.node_id == model.node_id);
        let key_slug = field_key_slug(field_key(field));
        match field {
            InspectorField::Text { key: InspectorFieldKey::JudgeModelRef, label, value, hint, .. } => {
                let node_id = model.node_id.clone();
                let mut row = div().flex().flex_col().gap(theme.spacing.xs).child(
                    div().text_size(theme.typography.xs).text_color(c.text_secondary).child(label.clone()),
                );
                if !hint.is_empty() {
                    row = row.child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(hint.clone()),
                    );
                }
                let mut value_row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .bg(c.surface_muted)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_primary)
                            .child(value.clone()),
                    );
                if editable {
                    value_row = value_row.child(
                        components::button(
                            theme,
                            format!("flow-field-choose-{key_slug}"),
                            "选择",
                            ButtonVariant::Ghost,
                        )
                        .h(theme.metrics.icon_button)
                        .px(theme.spacing.md)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let (canvas_width, _) = this.state.canvas_size();
                            let anchor = Point::new((canvas_width - 392.0).max(8.0), 72.0);
                            if this.state.open_model_picker_for_node(&node_id, anchor) {
                                cx.notify();
                            }
                        })),
                    );
                }
                row.child(value_row)
            }
            InspectorField::Text { key, label, value, placeholder, kind, required, hint } => {
                let is_editing = editing.is_some_and(|edit| &edit.key == key);
                let mut row = div().flex().flex_col().gap(theme.spacing.xs).child(
                    div().flex().items_center().justify_between().gap(theme.spacing.sm).child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(if *required { format!("{label} *") } else { label.clone() }),
                    ),
                );
                if !hint.is_empty() {
                    row = row.child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(hint.clone()),
                    );
                }
                if is_editing {
                    let input = self.field_input.clone();
                    let mut edit_row = div().flex().items_center().gap(theme.spacing.xs);
                    if let Some(input) = input {
                        edit_row = edit_row.child(div().flex_1().min_w_0().child(input));
                    } else {
                        edit_row = edit_row.child(
                            div().flex_1().text_size(theme.typography.xs).text_color(c.text_muted).child("…"),
                        );
                    }
                    let _ = placeholder;
                    edit_row = edit_row
                        .child(
                            components::button(
                                theme,
                                format!("flow-field-apply-{key_slug}"),
                                "应用",
                                ButtonVariant::Primary,
                            )
                            .h(theme.metrics.icon_button)
                            .px(theme.spacing.md)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let draft = this.state.editing_value().unwrap_or("").to_string();
                                this.commit_field_edit(&draft, window, cx);
                            })),
                        )
                        .child(
                            components::button(
                                theme,
                                format!("flow-field-cancel-{key_slug}"),
                                "取消",
                                ButtonVariant::Ghost,
                            )
                            .h(theme.metrics.icon_button)
                            .px(theme.spacing.md)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_field_edit(window, cx);
                            })),
                        );
                    row = row.child(edit_row);
                } else {
                    let value_text =
                        if value.is_empty() { "（未填写）".to_string() } else { value.clone() };
                    let mut value_row = div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.spacing.sm)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.sm)
                        .bg(c.surface_muted)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(theme.typography.xs)
                                .text_color(if value.is_empty() { c.text_muted } else { c.text_primary })
                                .child(value_text),
                        );
                    if editable {
                        let key_for_click = key.clone();
                        let value_for_click = value.clone();
                        let kind_for_click = *kind;
                        value_row = value_row.child(
                            components::button(
                                theme,
                                format!("flow-field-edit-{key_slug}"),
                                "编辑",
                                ButtonVariant::Ghost,
                            )
                            .h(theme.metrics.icon_button)
                            .px(theme.spacing.md)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_edit_field(
                                    key_for_click.clone(),
                                    value_for_click.clone(),
                                    kind_for_click,
                                    window,
                                    cx,
                                );
                            })),
                        );
                    }
                    row = row.child(value_row);
                }
                row
            }
            InspectorField::Bool { key, label, value, hint } => {
                let InspectorFieldKey::PluginParam(path) = key else {
                    return div();
                };
                let path_for_click = path.clone();
                let next = !*value;
                let mut row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.spacing.xxs)
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_secondary)
                                    .child(label.clone()),
                            )
                            .when_some(
                                if hint.is_empty() { None } else { Some(hint.clone()) },
                                |this, hint| {
                                    this.child(
                                        div()
                                            .text_size(theme.typography.micro)
                                            .text_color(c.text_muted)
                                            .child(hint),
                                    )
                                },
                            ),
                    )
                    .child(
                        div()
                            .id(format!("flow-inspector-bool-{key_slug}-{}", path.join(".")))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state.apply_inspector_bool(&path_for_click, next);
                                cx.notify();
                            }))
                            .child(components::switch(theme, *value)),
                    );
                if !editable {
                    row = row.opacity(0.6);
                }
                row
            }
            InspectorField::Choice { key, label, value, options, hint } => {
                let mut row = div().flex().flex_col().gap(theme.spacing.xs).child(
                    div().text_size(theme.typography.xs).text_color(c.text_secondary).child(label.clone()),
                );
                if !hint.is_empty() {
                    row = row.child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(hint.clone()),
                    );
                }
                let mut choices = div().flex().flex_wrap().items_center().gap(theme.spacing.xs);
                for option in options {
                    let selected = option.value == *value;
                    let variant = if selected { ButtonVariant::Primary } else { ButtonVariant::Secondary };
                    let key_for_click = key.clone();
                    let value_for_click = option.value.clone();
                    let mut button = components::button(
                        theme,
                        format!("flow-choice-{key_slug}-{}", option.label),
                        option.label.clone(),
                        variant,
                    )
                    .h(theme.metrics.icon_button)
                    .px(theme.spacing.md);
                    if editable {
                        button = button.on_click(cx.listener(move |this, _, _, cx| {
                            let _ =
                                this.state.apply_inspector_choice(&key_for_click, value_for_click.clone());
                            cx.notify();
                        }));
                    }
                    choices = choices.child(button);
                }
                row.child(choices)
            }
        }
    }

    fn render_dispatch_editor(&self, model: &InspectorModel, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let editable = model.can_edit;
        let mut section =
            div().flex().flex_col().gap(theme.spacing.sm).child(
                div().text_size(theme.typography.xs).font_weight(FontWeight::SEMIBOLD).child("分发目标"),
            );
        if model.dispatch_targets.is_empty() {
            section = section.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("尚未选择分发目标；从下方现有 Agent 添加。"),
            );
        }
        for (index, target) in model.dispatch_targets.iter().enumerate() {
            let node_id = model.node_id.clone();
            let mut row = div()
                .flex()
                .items_center()
                .gap(theme.spacing.xs)
                .px(theme.spacing.sm)
                .py(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .bg(c.surface_muted)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(theme.typography.xs)
                        .child(target.clone()),
                );
            if editable {
                let node_up = node_id.clone();
                let node_down = node_id.clone();
                let node_remove = node_id.clone();
                row = row
                    .child(
                        components::button(
                            theme,
                            format!("flow-target-up-{index}"),
                            "上移",
                            ButtonVariant::Ghost,
                        )
                        .h(theme.metrics.icon_button)
                        .px(theme.spacing.xs)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.move_dispatch_target(&node_up, index, -1) {
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            format!("flow-target-down-{index}"),
                            "下移",
                            ButtonVariant::Ghost,
                        )
                        .h(theme.metrics.icon_button)
                        .px(theme.spacing.xs)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.move_dispatch_target(&node_down, index, 1) {
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            format!("flow-target-remove-{index}"),
                            "移除",
                            ButtonVariant::Ghost,
                        )
                        .h(theme.metrics.icon_button)
                        .px(theme.spacing.xs)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.remove_dispatch_target(&node_remove, index) {
                                cx.notify();
                            }
                        })),
                    );
            }
            section = section.child(row);
        }
        if editable && !model.dispatch_target_choices.is_empty() {
            let mut choices = div().flex().flex_wrap().gap(theme.spacing.xs);
            for choice in &model.dispatch_target_choices {
                let node_id = model.node_id.clone();
                let choice_for_click = choice.clone();
                choices = choices.child(
                    components::button(
                        theme,
                        format!("flow-target-add-{choice}"),
                        format!("＋ {choice}"),
                        ButtonVariant::Secondary,
                    )
                    .h(theme.metrics.icon_button)
                    .px(theme.spacing.md)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.state.add_dispatch_target(&node_id, &choice_for_click) {
                            cx.notify();
                        }
                    })),
                );
            }
            section = section.child(choices);
        }
        section
    }

    fn render_conversation_binder(
        &self,
        model: &InspectorModel,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let editable = model.can_edit;
        let mut section = div().flex().flex_col().gap(theme.spacing.sm).child(
            // The inspector already shows a "绑定对话" info row with the current id;
            // this section lists the alternatives, so name it for what it does.
            div().text_size(theme.typography.xs).font_weight(FontWeight::SEMIBOLD).child("更换绑定"),
        );
        if let Some(bound) = &model.bound_conversation {
            section = section.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .bg(c.accent_soft)
                    .text_size(theme.typography.xs)
                    .text_color(c.accent)
                    .child(format!("当前：{}", bound.as_str())),
            );
        }
        if editable {
            if model.conversations.is_empty() {
                section = section.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_muted)
                        .child("宿主未提供可绑定的已有对话"),
                );
            } else {
                let mut list = div().flex().flex_col().gap(theme.spacing.xs);
                for conversation in &model.conversations {
                    let node_id = model.node_id.clone();
                    let id = conversation.id.clone();
                    let label = if conversation.title.trim().is_empty() {
                        conversation.id.as_str().to_string()
                    } else {
                        conversation.title.clone()
                    };
                    let mut row = div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.spacing.sm)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.sm)
                        .border_1()
                        .border_color(c.border)
                        .child(
                            div().flex_1().min_w_0().truncate().text_size(theme.typography.xs).child(label),
                        );
                    let id_for_click = id.clone();
                    row = row.child(
                        components::button(
                            theme,
                            format!("flow-bind-conversation-{}", id.as_str()),
                            "绑定",
                            ButtonVariant::Secondary,
                        )
                        .h(theme.metrics.icon_button)
                        .px(theme.spacing.md)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.bind_conversation(&node_id, id_for_click.clone()) {
                                cx.notify();
                            }
                        })),
                    );
                    list = list.child(row);
                }
                section = section.child(list);
            }
        } else {
            section = section.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("只读模式下不能更换绑定对话"),
            );
        }
        section
    }

    fn render_palette(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, screen_position, _) = self.state.palette_state()?;
        let (canvas_w, canvas_h) = self.state.canvas_size();
        let left = screen_position.x.clamp(8.0, (canvas_w - 308.0).max(8.0));
        let top = screen_position.y.clamp(8.0, (canvas_h - 368.0).max(8.0));
        let c = theme.colors;
        let mut panel = div()
            .id("flow-palette")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(300.0))
            .max_h(px(360.0))
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Middle, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()));
        if let Some(input) = self.palette_input.clone() {
            panel = panel.child(div().flex().items_center().gap(theme.spacing.xs).child(input));
        } else {
            panel = panel
                .child(div().text_size(theme.typography.sm).text_color(c.text_muted).child("搜索节点类型…"));
        }
        let entries = self.state.palette_entries();
        let mut list = div()
            .id("flow-palette-list")
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .overflow_y_scroll()
            .flex_1();
        if entries.is_empty() {
            list = list.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.md)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("没有匹配的节点类型"),
            );
        } else {
            let mut current_category: Option<NodeCategory> = None;
            for descriptor in entries {
                if current_category != Some(descriptor.category) {
                    current_category = Some(descriptor.category);
                    list = list.child(
                        div()
                            .px(theme.spacing.sm)
                            .pt(theme.spacing.xs)
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(descriptor.category.label_zh()),
                    );
                }
                let (icon, accent, _soft) = category_style(theme, descriptor.category);
                let type_id = descriptor.type_id.clone();
                let row = div()
                    .id(format!("flow-palette-entry-{}", descriptor.type_id.as_str()))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .h(theme.metrics.row)
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.create_palette_node(&type_id, window, cx);
                    }))
                    .child(icons::icon(icon).text_color(accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(descriptor.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(descriptor.type_id.as_str().to_string()),
                    );
                list = list.child(row);
            }
        }
        panel = panel.child(list);
        panel = panel.child(
            div().flex().justify_end().pt(theme.spacing.xs).border_t_1().border_color(c.border).child(
                components::button(theme, "flow-palette-close", "关闭", ButtonVariant::Ghost)
                    .h(theme.metrics.icon_button)
                    .px(theme.spacing.md)
                    .on_click(cx.listener(|this, _, window, cx| this.close_palette(window, cx))),
            ),
        );
        Some(motion::reveal(
            ("flow-palette-panel", self.state.transition_epoch()),
            panel,
            self.state.reveal_spec(MotionSpeed::Normal, 0.0),
        ))
    }

    fn render_context_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (node_id, screen_position) = self.state.context_menu_state()?;
        let node_id = node_id.clone();
        let screen_position = *screen_position;
        if let Some(section) = self.state.agent_settings_section() {
            if let Some(submenu) = self.render_agent_settings_submenu(screen_position, section, theme, cx) {
                return Some(submenu);
            }
        }
        let actions = self.state.context_actions();
        if actions.is_empty() {
            return None;
        }
        let has_settings = self
            .state
            .document()
            .node(&node_id)
            .is_some_and(|node| node.kind.is_agent() || matches!(node.kind, NodeKind::Judge { .. }));
        let settings_entries = if has_settings { self.state.context_agent_settings() } else { Vec::new() };
        let menu_width = if settings_entries.is_empty() { 180.0 } else { 248.0 };
        let estimated_height = if settings_entries.is_empty() { 190.0 } else { 288.0 };
        let (canvas_w, canvas_h) = self.state.canvas_size();
        let left = screen_position.x.clamp(8.0, (canvas_w - menu_width - 8.0).max(8.0));
        let top = screen_position.y.clamp(8.0, (canvas_h - estimated_height).max(8.0));
        let c = theme.colors;
        let editable = self.state.editable();
        let mut panel = div()
            .id("flow-context-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(menu_width))
            .occlude()
            .flex()
            .flex_col()
            .p(theme.spacing.xs)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Middle, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()));
        for item in actions {
            let enabled = item.enabled && (editable || item.action == ContextAction::OpenInspector);
            let action = item.action;
            let item_id = format!("flow-context-action-{}", action_name(action));
            let mut row = div()
                .id(item_id)
                .flex()
                .items_center()
                .h(theme.metrics.row)
                .px(theme.spacing.sm)
                .rounded(theme.radii.sm)
                .text_size(theme.typography.sm)
                .text_color(if enabled { c.text_primary } else { c.text_muted })
                .when(enabled, |this| {
                    this.cursor_pointer().hover(move |style| style.bg(c.hover)).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.invoke_context_action(action, window, cx);
                        },
                    ))
                })
                .child(item.label);
            if !enabled {
                row = row.opacity(0.6);
            }
            panel = panel.child(row);
        }
        if !settings_entries.is_empty() {
            panel = panel.child(div().h(px(1.0)).my(px(4.0)).bg(c.border));
            for entry in settings_entries {
                let enabled = entry.enabled;
                let section = entry.section;
                let right_text = if enabled {
                    entry.current_label.clone()
                } else if !entry.hint.is_empty() {
                    entry.hint.clone()
                } else {
                    entry.current_label.clone()
                };
                let icon = if section == AgentSettingsSection::Model { Icon::Cpu } else { Icon::Sparkles };
                let mut row = div()
                    .id(format!("flow-context-settings-{}", agent_settings_section_key(section)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.sm)
                    .h(theme.metrics.row)
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .text_size(theme.typography.sm)
                    .text_color(if enabled { c.text_primary } else { c.text_muted })
                    .when(enabled, |this| {
                        this.cursor_pointer().hover(move |style| style.bg(c.hover)).on_click(cx.listener(
                            move |this, _, _, cx| {
                                if this.state.open_agent_settings_menu(section) {
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icons::icon(icon).size(px(14.0)).text_color(if enabled {
                                c.accent
                            } else {
                                c.text_muted
                            }))
                            .child(entry.label),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .min_w_0()
                            .text_size(theme.typography.micro)
                            .text_color(if enabled { c.text_secondary } else { c.text_muted })
                            .child(truncate_label(&right_text, 14))
                            .when(enabled, |this| this.child("›")),
                    );
                if !enabled {
                    row = row.opacity(0.6);
                }
                panel = panel.child(row);
            }
        }
        Some(motion::reveal(
            ("flow-context-menu", self.state.transition_epoch()),
            panel,
            self.state.reveal_spec(MotionSpeed::Fast, 0.0),
        ))
    }

    fn render_agent_settings_submenu(
        &self,
        screen_position: Point,
        section: AgentSettingsSection,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entries = self.state.context_agent_settings();
        let entry = entries.iter().find(|entry| entry.section == section)?;
        if !entry.enabled {
            return None;
        }
        let c = theme.colors;
        let panel_width = 320.0;
        let (canvas_w, canvas_h) = self.state.canvas_size();
        let left = screen_position.x.clamp(8.0, (canvas_w - panel_width - 8.0).max(8.0));
        let top = screen_position.y.clamp(8.0, (canvas_h - 390.0).max(8.0));
        let mut panel = div()
            .id("flow-agent-settings-panel")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(panel_width))
            .max_h(px(390.0))
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_mouse_down(MouseButton::Middle, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()));
        let header_icon = if section == AgentSettingsSection::Model { Icon::Cpu } else { Icon::Sparkles };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .id("flow-agent-settings-back")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .h(theme.metrics.row)
                    .px(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.close_agent_settings_menu();
                        cx.notify();
                    }))
                    .child(icons::icon(Icon::ArrowLeft).size(px(14.0)).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icons::icon(header_icon).size(px(14.0)).text_color(c.accent))
                            .child(
                                div()
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child(section.label_zh()),
                            ),
                    ),
            )
            .child(
                div().text_size(theme.typography.micro).text_color(c.text_muted).child("仅作用于当前节点"),
            );
        panel = panel.child(header);
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.sm)
                .px(theme.spacing.sm)
                .py(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .bg(c.surface_muted)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icons::icon(header_icon).size(px(13.0)).text_color(c.accent))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_secondary)
                                .child("当前选择"),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(theme.typography.xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child(truncate_label(&entry.current_label, 22)),
                ),
        );
        let mut list = div()
            .id("flow-agent-settings-options")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_y_scroll()
            .max_h(px(280.0));
        match section {
            AgentSettingsSection::Model => {
                let options = self.state.context_model_options();
                if options.len() == 1 {
                    list = list.child(agent_settings_note(theme, "宿主未提供已启用的模型"));
                }
                for option in options {
                    let enabled = option.enabled;
                    let selected = option.selected;
                    let choice = option.model_id.clone();
                    let row_id = match &option.model_id {
                        Some(id) => format!("flow-model-option-id-{id}"),
                        None => "flow-model-option-default".to_string(),
                    };
                    let mut row = div()
                        .id(row_id)
                        .flex()
                        .items_start()
                        .gap(theme.spacing.xs)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.sm)
                        .text_color(if enabled { c.text_primary } else { c.text_muted })
                        .when(enabled, |this| {
                            this.cursor_pointer().hover(move |style| style.bg(c.hover)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.state.choose_context_model(choice.clone());
                                    cx.notify();
                                },
                            ))
                        })
                        .child(agent_check_mark(theme, selected))
                        .child({
                            let mut body = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(agent_option_title(theme, &option.label, selected));
                            if let Some(upstream) = &option.upstream_id {
                                body = body.child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .child(format!("上游 ID · {}", truncate_label(upstream, 30))),
                                );
                            }
                            if !option.hint.is_empty() {
                                body = body.child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .child(option.hint.clone()),
                                );
                            }
                            body
                        });
                    if !enabled {
                        row = row.opacity(0.65);
                    }
                    list = list.child(row);
                }
            }
            AgentSettingsSection::Thinking => {
                for option in self.state.context_thinking_options() {
                    let enabled = option.enabled;
                    let selected = option.selected;
                    let level = option.level;
                    let row_id = match level {
                        Some(level) => format!("flow-thinking-option-{}", level.as_str()),
                        None => "flow-thinking-option-default".to_string(),
                    };
                    let mut row = div()
                        .id(row_id)
                        .flex()
                        .items_start()
                        .gap(theme.spacing.xs)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.sm)
                        .text_color(if enabled { c.text_primary } else { c.text_muted })
                        .when(enabled, |this| {
                            this.cursor_pointer().hover(move |style| style.bg(c.hover)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.state.choose_context_thinking(level);
                                    cx.notify();
                                },
                            ))
                        })
                        .child(agent_check_mark(theme, selected))
                        .child({
                            let mut body = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(agent_option_title(theme, &option.label, selected));
                            if !option.hint.is_empty() {
                                body = body.child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .child(option.hint.clone()),
                                );
                            }
                            body
                        });
                    if !enabled {
                        row = row.opacity(0.65);
                    }
                    list = list.child(row);
                }
            }
        }
        panel = panel.child(list);
        panel = panel.child(agent_settings_note(theme, "选择后由宿主保存模型设置；不会影响其他节点或对话。"));
        let section_slug = if section == AgentSettingsSection::Model { "model" } else { "thinking" };
        Some(motion::reveal(
            format!("flow-agent-settings-panel-{section_slug}-{}", self.state.transition_epoch()),
            panel,
            self.state.reveal_spec(MotionSpeed::Fast, 0.0),
        ))
    }

    fn render_link_feedback(&self, theme: &Theme) -> Option<Div> {
        let (_, check) = self.state.link_hover.as_ref()?;
        if check.is_valid() {
            return None;
        }
        let (_, pointer_world) = self.state.link_draft()?;
        let local = self.state.world_to_local(pointer_world);
        let (canvas_w, canvas_h) = self.state.canvas_size();
        let left = (local.x + 14.0).clamp(8.0, (canvas_w - 190.0).max(8.0));
        let top = (local.y + 14.0).clamp(8.0, (canvas_h - 36.0).max(8.0));
        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .px(theme.spacing.sm)
                .py(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .bg(theme.colors.danger_soft)
                .text_size(theme.typography.xs)
                .text_color(theme.colors.danger)
                .child(check.message_zh()),
        )
    }

    fn render_hud(&self, theme: &Theme) -> Div {
        let c = theme.colors;
        let chip = || {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .h(px(26.0))
                .px(px(10.0))
                .rounded(theme.radii.pill)
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .text_size(theme.typography.micro)
                .text_color(c.text_secondary)
        };
        let mut row =
            div().absolute().left(px(12.0)).top(px(12.0)).flex().items_center().gap(theme.spacing.xs);
        if let Some(status) = self.state.overlay().run_status {
            row = row.child(
                chip()
                    .child(div().size(px(6.0)).rounded_full().bg(run_status_color(theme, status)))
                    .child(status.label_zh()),
            );
        }
        if !self.state.editable() {
            row = row.child(chip().child("只读"));
        }
        row = row.child(chip().child(format!("{:.0}%", self.state.viewport().zoom * 100.0)));
        row
    }

    fn render_empty_hint(&self, theme: &Theme) -> Option<Div> {
        if !self.state.document().nodes.is_empty() {
            return None;
        }
        let c = theme.colors;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .px(theme.spacing.xl)
                        .py(theme.spacing.lg)
                        .rounded(theme.radii.lg)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.surface)
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .child("空白工作流地图"),
                        )
                        .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                            if self.state.editable() {
                                "双击空白添加节点 · 左键拖动空白框选（触碰即选中） · 右键拖动空白平移 · 拖动端口连线"
                            } else {
                                "当前为只读模式：右键拖动平移、左键拖动框选"
                            },
                        )),
                ),
        )
    }
}

impl Deref for WorkflowMapView {
    type Target = WorkflowMapState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for WorkflowMapView {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl Focusable for WorkflowMapView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkflowMapView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_canvas_size();
        self.close_field_if_missing();
        self.sync_ghost_ticker(cx);
        let theme = Theme::for_mode(self.state.props.theme);
        let c = theme.colors;
        let viewport = self.state.viewport();
        let (canvas_w, canvas_h) = self.state.canvas_size();
        let has_bounds = self.canvas_bounds.get().is_some();
        let selected_edge = self.state.selection().as_edge().cloned();
        let edge_statuses: Vec<EdgeRunStatus> = {
            let scene = self.state.scene.borrow();
            scene.edges.iter().map(|edge| self.state.edge_status(&edge.edge_id)).collect()
        };
        let scene_for_paint = self.state.scene.clone();
        let bounds_sink = self.canvas_bounds.clone();
        let draft_paint = self.state.link_draft().and_then(|(from, pointer)| {
            let scene = self.state.scene.borrow();
            let start = scene.port_center(from)?;
            let (end, valid) = if let Some((target, check)) = &self.state.link_hover {
                (scene.port_center(target).unwrap_or(pointer), check.is_valid())
            } else {
                (pointer, false)
            };
            Some(DraftLinkPaint { start, end, valid })
        });
        let cut_paint = self.state.cut_drag_line();
        let canvas_element = canvas(
            move |bounds, _window, _cx| {
                bounds_sink.set(Some(bounds));
                bounds
            },
            move |bounds, _prepaint_bounds, window, _cx| {
                let input = EdgePaintInput {
                    scene: &scene_for_paint,
                    viewport: &viewport,
                    statuses: &edge_statuses,
                    selected_edge: selected_edge.as_ref(),
                    draft: draft_paint,
                    cut: cut_paint,
                    colors: c,
                };
                paint_edges(input, bounds, window);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        // A barely-there world-space dot grid gives the canvas depth without colour or
        // noise. Dots pan and zoom with the map and are capped per frame; nothing animates
        // when the view is idle.
        let grid_viewport = viewport;
        let grid_canvas = canvas(
            |bounds, _window, _cx| bounds,
            move |bounds, _prepaint_bounds, window, _cx| {
                paint_dot_grid(grid_viewport, bounds, window, c);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let mut root = div()
            .id("flow-map-root")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .key_context(MAP_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::delete_selected_action))
            .on_action(cx.listener(Self::cancel_action))
            .child(grid_canvas)
            .child(canvas_element);
        let mut visible_nodes: Vec<Div> = Vec::new();
        {
            let scene = self.state.scene.borrow();
            for geometry in &scene.nodes {
                if has_bounds && !geometry.rect.intersects_canvas(&viewport, canvas_w, canvas_h) {
                    continue;
                }
                let Some(node) = self.state.document().node(&geometry.node_id) else {
                    continue;
                };
                visible_nodes.push(self.render_node(node, geometry, &scene, &theme));
            }
        }
        for node in visible_nodes {
            root = root.child(node);
        }
        if let Some((start, end)) = self.state.marquee_screen_rect() {
            let left = start.x.min(end.x);
            let top = start.y.min(end.y);
            root = root.child(
                div()
                    .id("flow-marquee-selection")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px((start.x - end.x).abs().max(1.0)))
                    .h(px((start.y - end.y).abs().max(1.0)))
                    .rounded(theme.radii.xs)
                    .border_1()
                    .border_color(c.accent)
                    .bg(c.accent_soft),
            );
        }
        if let Some(ghosts) = self.render_ghosts(&theme) {
            root = root.child(ghosts);
        }
        if let Some(feedback) = self.render_link_feedback(&theme) {
            root = root.child(motion::reveal(
                ("flow-link-feedback", 0u64),
                feedback,
                self.state.reveal_spec(MotionSpeed::Fast, 0.0),
            ));
        }
        if let Some(empty) = self.render_empty_hint(&theme) {
            root = root.child(motion::reveal(
                ("flow-empty-hint", 0u64),
                empty,
                self.state.reveal_spec(MotionSpeed::Normal, 0.0),
            ));
        }
        root = root.child(self.render_hud(&theme));
        if let Some(inspector) = self.render_inspector(&theme, cx) {
            root = root.child(inspector);
        }
        if let Some(palette) = self.render_palette(&theme, cx) {
            root = root.child(palette);
        }
        if let Some(menu) = self.render_context_menu(&theme, cx) {
            root = root.child(menu);
        }
        root.on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
            .on_scroll(cx.listener(Self::on_scroll))
    }
}

#[derive(Debug, Clone, Copy)]
struct DraftLinkPaint {
    start: Point,
    end: Point,
    valid: bool,
}

struct EdgePaintInput<'a> {
    scene: &'a Rc<RefCell<DerivedScene>>,
    viewport: &'a just_flow_core::Viewport,
    statuses: &'a [EdgeRunStatus],
    selected_edge: Option<&'a EdgeId>,
    draft: Option<DraftLinkPaint>,
    cut: Option<(Point, Point)>,
    colors: ThemeColors,
}

fn paint_edges(input: EdgePaintInput<'_>, bounds: Bounds<Pixels>, window: &mut Window) {
    let EdgePaintInput { scene, viewport, statuses, selected_edge, draft, cut, colors } = input;
    let scene = scene.borrow();
    let transform = |world: Point| -> GpuiPoint<Pixels> {
        let screen = world_to_screen(viewport, world);
        point(bounds.origin.x + px(screen.x), bounds.origin.y + px(screen.y))
    };
    for (curve, status) in scene.edges.iter().zip(statuses.iter().copied()) {
        let world_bounds = curve.bounds();
        if !world_bounds.intersects_canvas(viewport, bounds.size.width.as_f32(), bounds.size.height.as_f32())
        {
            continue;
        }
        let selected = selected_edge.is_some_and(|id| id == &curve.edge_id);
        let (color, width, dashed) = edge_style(colors, status, selected);
        let mut builder = PathBuilder::stroke(px(width));
        if dashed {
            builder = builder.dash_array(&[px(6.0), px(4.0)]);
        }
        builder.move_to(transform(curve.start));
        builder.cubic_bezier_to(transform(curve.end), transform(curve.control1), transform(curve.control2));
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
        paint_arrow(
            transform(curve.arrow[0]),
            transform(curve.arrow[1]),
            transform(curve.arrow[2]),
            color,
            window,
        );
    }
    if let Some(draft) = draft {
        let (control1, control2) = crate::geometry::edge_controls(draft.start, draft.end);
        let mut builder = PathBuilder::stroke(px(2.0));
        builder = builder.dash_array(&[px(5.0), px(3.0)]);
        builder.move_to(transform(draft.start));
        builder.cubic_bezier_to(transform(draft.end), transform(control1), transform(control2));
        if let Ok(path) = builder.build() {
            window.paint_path(path, if draft.valid { colors.accent } else { colors.danger });
        }
    }
    if let Some((start, end)) = cut {
        let to_pixels = |local: Point| point(bounds.origin.x + px(local.x), bounds.origin.y + px(local.y));
        let mut builder = PathBuilder::stroke(px(2.0));
        builder = builder.dash_array(&[px(7.0), px(4.0)]);
        builder.move_to(to_pixels(start));
        builder.line_to(to_pixels(end));
        if let Ok(path) = builder.build() {
            window.paint_path(path, colors.danger);
        }
    }
}

/// Paint a subtle dot grid in world space (spacing 32 world units, doubling while zoomed
/// out so the on-screen density stays readable). At most 120 × 120 dots per frame.
fn paint_dot_grid(
    viewport: just_flow_core::Viewport,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    colors: ThemeColors,
) {
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let zoom = if viewport.zoom.abs() < f32::EPSILON { 1.0 } else { viewport.zoom };
    let mut spacing = 32.0_f32;
    while spacing * zoom < 20.0 {
        spacing *= 2.0;
    }
    // World coordinates at the four local canvas edges (local 0..width / 0..height).
    let world_left = (0.0 - viewport.x) / zoom;
    let world_top = (0.0 - viewport.y) / zoom;
    let world_right = (width - viewport.x) / zoom;
    let world_bottom = (height - viewport.y) / zoom;
    let start_x = (world_left / spacing).floor() as i64;
    let start_y = (world_top / spacing).floor() as i64;
    let count_x = (((world_right / spacing).ceil() as i64) - start_x + 1).clamp(0, 120);
    let count_y = (((world_bottom / spacing).ceil() as i64) - start_y + 1).clamp(0, 120);
    let dot = 2.0_f32;
    // 所有网格点合并进一个填充路径，只提交一次绘制。旧实现每点创建一个 Path 并调用
    // paint_path，一帧可产生上千次绘制调用，平移/缩放时 GPU 提交开销明显。
    let mut builder = PathBuilder::fill();
    let mut any = false;
    for gy in 0..count_y {
        for gx in 0..count_x {
            any = true;
            let world_x = (start_x + gx) as f32 * spacing;
            let world_y = (start_y + gy) as f32 * spacing;
            let screen_x = bounds.origin.x.as_f32() + viewport.x + world_x * zoom;
            let screen_y = bounds.origin.y.as_f32() + viewport.y + world_y * zoom;
            builder.move_to(point(px(screen_x), px(screen_y)));
            builder.line_to(point(px(screen_x + dot), px(screen_y)));
            builder.line_to(point(px(screen_x + dot), px(screen_y + dot)));
            builder.line_to(point(px(screen_x), px(screen_y + dot)));
            builder.close();
        }
    }
    if any {
        if let Ok(path) = builder.build() {
            window.paint_path(path, colors.border);
        }
    }
}

fn paint_arrow(
    tip: GpuiPoint<Pixels>,
    left: GpuiPoint<Pixels>,
    right: GpuiPoint<Pixels>,
    color: Rgba,
    window: &mut Window,
) {
    let mut builder = PathBuilder::fill();
    builder.move_to(tip);
    builder.line_to(left);
    builder.line_to(right);
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn edge_style(colors: ThemeColors, status: EdgeRunStatus, selected: bool) -> (Rgba, f32, bool) {
    if selected {
        return (colors.accent, 2.5, false);
    }
    match status {
        EdgeRunStatus::Idle => (colors.border_strong, 1.4, false),
        EdgeRunStatus::Active => (colors.accent, 2.2, false),
        EdgeRunStatus::Completed => (colors.text_secondary, 1.6, false),
        EdgeRunStatus::Skipped => (colors.text_muted, 1.2, true),
        EdgeRunStatus::Failed | EdgeRunStatus::Interrupted => (colors.danger, 1.8, false),
    }
}

fn category_style(theme: &Theme, category: NodeCategory) -> (Icon, Rgba, Rgba) {
    let c = theme.colors;
    match category {
        NodeCategory::Agent => (Icon::Sparkles, c.accent, c.accent_soft),
        NodeCategory::Loader => (Icon::FileText, c.text_secondary, c.surface_muted),
        NodeCategory::Relay => (Icon::Workflow, c.text_secondary, c.surface_muted),
        NodeCategory::Dispatch => (Icon::Blocks, c.accent, c.accent_soft),
        NodeCategory::Merge => (Icon::SlidersHorizontal, c.text_secondary, c.selected),
        NodeCategory::Judge => (Icon::Shield, c.text_primary, c.selected),
        NodeCategory::Plugin => (Icon::Plug, c.accent, c.surface_muted),
    }
}

fn status_color(theme: &Theme, status: NodeRunStatus) -> Rgba {
    let c = theme.colors;
    match status {
        NodeRunStatus::Running | NodeRunStatus::WaitingForUser => c.accent,
        NodeRunStatus::Completed => c.accent,
        NodeRunStatus::Failed | NodeRunStatus::Interrupted => c.danger,
        NodeRunStatus::WaitingInput => c.text_secondary,
        NodeRunStatus::Idle | NodeRunStatus::Skipped | NodeRunStatus::Bypassed => c.text_muted,
    }
}

fn run_status_color(theme: &Theme, status: RunStatus) -> Rgba {
    let c = theme.colors;
    match status {
        RunStatus::Running => c.accent,
        RunStatus::WaitingForUser | RunStatus::Paused => c.text_secondary,
        RunStatus::Interrupted => c.danger,
        RunStatus::Completed => c.accent,
        RunStatus::Stopped => c.text_muted,
    }
}

fn port_label(name: &str) -> String {
    match name {
        "input" => "输入".to_string(),
        "context" => "上下文".to_string(),
        "output" => "输出".to_string(),
        "yes" => "是".to_string(),
        "no" => "否".to_string(),
        other => truncate_label(other, 12),
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let mut result: String = text.chars().take(max_chars).collect();
        result.push('…');
        result
    }
}

fn action_name(action: ContextAction) -> &'static str {
    match action {
        ContextAction::SetLeader => "leader",
        ContextAction::ToggleBypass => "bypass",
        ContextAction::Rename => "rename",
        ContextAction::Delete => "delete",
        ContextAction::OpenInspector => "inspector",
    }
}

fn agent_settings_section_key(section: AgentSettingsSection) -> &'static str {
    match section {
        AgentSettingsSection::Model => "model",
        AgentSettingsSection::Thinking => "thinking",
    }
}

fn agent_check_mark(theme: &Theme, selected: bool) -> Div {
    div()
        .w(px(14.0))
        .flex_none()
        .flex()
        .justify_center()
        .text_size(theme.typography.xs)
        .text_color(if selected { theme.colors.accent } else { theme.colors.text_muted })
        .child(if selected { "✓" } else { " " })
}

fn agent_option_title(theme: &Theme, label: &str, selected: bool) -> Div {
    let c = theme.colors;
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .when(selected, |this| this.font_weight(FontWeight::MEDIUM))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_size(theme.typography.xs)
                .text_color(c.text_primary)
                .child(truncate_label(label, 26)),
        )
        .when(selected, |this| {
            this.child(
                div()
                    .flex_none()
                    .px(px(4.0))
                    .rounded(theme.radii.xs)
                    .bg(c.accent_soft)
                    .text_color(c.accent)
                    .text_size(theme.typography.micro)
                    .child("当前"),
            )
        })
}

fn agent_settings_note(theme: &Theme, text: &str) -> Div {
    div()
        .px(theme.spacing.xs)
        .text_size(theme.typography.micro)
        .text_color(theme.colors.text_muted)
        .child(text.to_string())
}
