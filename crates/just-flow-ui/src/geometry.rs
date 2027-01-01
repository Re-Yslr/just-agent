//! Pure viewport, node/port layout, hit-test, and edge curve math. No GPUI types here.

use just_flow_core::{
    FlowEdge, FlowNode, NODE_TYPE_AGENT, NodeId, NodePorts, NodeTypeRegistry, PORT_CONTEXT, Point,
    PortDataType, PortDescriptor, PortRef, Viewport, WorkflowDocument,
};

/// Smallest allowed canvas zoom.
pub const MIN_ZOOM: f32 = 0.25;
/// Largest allowed canvas zoom.
pub const MAX_ZOOM: f32 = 2.5;
/// Fixed node card width in world coordinates (height is derived from port count).
pub const NODE_WIDTH: f32 = 224.0;
/// Header height inside a node card.
pub const NODE_HEADER_HEIGHT: f32 = 36.0;
/// Height of one input/output port row.
pub const PORT_ROW_HEIGHT: f32 = 20.0;
/// Top/bottom padding around the port rows.
pub const NODE_BODY_PADDING: f32 = 8.0;
/// Port hit radius in screen pixels (converted to world units using zoom).
pub const PORT_HIT_RADIUS_PX: f32 = 10.0;
/// Edge hit tolerance in screen pixels.
pub const EDGE_HIT_DISTANCE_PX: f32 = 6.0;

/// Clamp zoom to the supported range; NaN falls back to 1.0.
pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() { zoom.clamp(MIN_ZOOM, MAX_ZOOM) } else { 1.0 }
}

/// World -> local canvas screen coordinates: `screen = world * zoom + (viewport.x, viewport.y)`.
pub fn world_to_screen(viewport: &Viewport, world: Point) -> Point {
    Point::new(world.x * viewport.zoom + viewport.x, world.y * viewport.zoom + viewport.y)
}

/// Local canvas screen -> world coordinates.
pub fn screen_to_world(viewport: &Viewport, screen: Point) -> Point {
    let zoom = if viewport.zoom.abs() < f32::EPSILON { 1.0 } else { viewport.zoom };
    Point::new((screen.x - viewport.x) / zoom, (screen.y - viewport.y) / zoom)
}

/// Zoom around a fixed screen-space anchor: the world point under the pointer stays put.
pub fn zoom_at(viewport: &Viewport, anchor_screen: Point, new_zoom: f32) -> Viewport {
    let zoom = clamp_zoom(new_zoom);
    let world = screen_to_world(viewport, anchor_screen);
    Viewport { x: anchor_screen.x - world.x * zoom, y: anchor_screen.y - world.y * zoom, zoom }
}

/// Convert a wheel delta (in pixels, positive = scroll down) into a multiplicative zoom factor.
pub fn zoom_factor_from_scroll(delta_y_px: f32) -> f32 {
    (-delta_y_px * 0.0018).clamp(-0.4, 0.4).exp()
}

/// A viewport that centres `world_center` in a canvas of the given size, keeping zoom.
pub fn reveal_viewport(
    viewport: &Viewport,
    world_center: Point,
    canvas_width: f32,
    canvas_height: f32,
) -> Viewport {
    let zoom = clamp_zoom(viewport.zoom);
    Viewport {
        x: canvas_width * 0.5 - world_center.x * zoom,
        y: canvas_height * 0.5 - world_center.y * zoom,
        zoom,
    }
}

/// Axis-aligned world rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WorldRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl WorldRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x && point.x <= self.right() && point.y >= self.y && point.y <= self.bottom()
    }

    pub fn union(&self, other: &Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, right - x, bottom - y)
    }

    pub fn expand(&self, margin: f32) -> Self {
        Self::new(self.x - margin, self.y - margin, self.width + margin * 2.0, self.height + margin * 2.0)
    }

    pub fn translated(&self, by: Point) -> Self {
        Self::new(self.x + by.x, self.y + by.y, self.width, self.height)
    }

    /// Does this world rectangle intersect the screen-space canvas rectangle?
    pub fn intersects_canvas(&self, viewport: &Viewport, canvas_width: f32, canvas_height: f32) -> bool {
        let top_left = world_to_screen(viewport, Point::new(self.x, self.y));
        let bottom_right = world_to_screen(viewport, Point::new(self.right(), self.bottom()));
        bottom_right.x >= 0.0
            && bottom_right.y >= 0.0
            && top_left.x <= canvas_width
            && top_left.y <= canvas_height
    }
}

/// One port with its descriptor and computed world centre.
#[derive(Debug, Clone, PartialEq)]
pub struct PortGeometry {
    pub port: PortRef,
    pub descriptor: PortDescriptor,
    pub center: Point,
}

/// Computed node card rectangle and port centres in world coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeGeometry {
    pub node_id: NodeId,
    pub rect: WorldRect,
    pub inputs: Vec<PortGeometry>,
    pub outputs: Vec<PortGeometry>,
}

impl NodeGeometry {
    pub fn port(&self, port: &PortRef) -> Option<&PortGeometry> {
        self.inputs.iter().chain(self.outputs.iter()).find(|candidate| candidate.port == *port)
    }

    pub fn input(&self, name: &str) -> Option<&PortGeometry> {
        self.inputs.iter().find(|candidate| candidate.port.port == name)
    }

    pub fn output(&self, name: &str) -> Option<&PortGeometry> {
        self.outputs.iter().find(|candidate| candidate.port.port == name)
    }
}

/// Size of a node card from its declared ports. Dispatch dynamic outputs automatically grow it.
pub fn node_size(ports: &NodePorts) -> (f32, f32) {
    let rows = ports.inputs.len().max(ports.outputs.len()).max(1) as f32;
    let height = NODE_HEADER_HEIGHT + NODE_BODY_PADDING * 2.0 + rows * PORT_ROW_HEIGHT;
    (NODE_WIDTH, height)
}

/// Lay out a node card and its ports in world coordinates.
pub fn layout_node(node: &FlowNode, ports: &NodePorts) -> NodeGeometry {
    let (width, height) = node_size(ports);
    let rect = WorldRect::new(node.position.x, node.position.y, width, height);
    let rows_top = rect.y + NODE_HEADER_HEIGHT + NODE_BODY_PADDING;
    let row_center = |index: usize| rows_top + (index as f32 + 0.5) * PORT_ROW_HEIGHT;
    let inputs = ports
        .inputs
        .iter()
        .enumerate()
        .map(|(index, descriptor)| PortGeometry {
            port: PortRef::new(node.id.clone(), descriptor.name.clone()),
            descriptor: descriptor.clone(),
            center: Point::new(rect.x, row_center(index)),
        })
        .collect();
    let outputs = ports
        .outputs
        .iter()
        .enumerate()
        .map(|(index, descriptor)| PortGeometry {
            port: PortRef::new(node.id.clone(), descriptor.name.clone()),
            descriptor: descriptor.clone(),
            center: Point::new(rect.right(), row_center(index)),
        })
        .collect();
    NodeGeometry { node_id: node.id.clone(), rect, inputs, outputs }
}

/// Resolve a node into its layout. Unknown plugin types produce a port-less card.
pub fn geometry_for_node(node: &FlowNode, registry: &NodeTypeRegistry) -> NodeGeometry {
    let ports = registry.ports_for_node(node).unwrap_or_default();
    layout_node(node, &ports)
}

/// Resolve all node layouts for a document. Unknown plugin types are kept as port-less cards.
pub fn layout_document(document: &WorkflowDocument, registry: &NodeTypeRegistry) -> Vec<NodeGeometry> {
    document.nodes.iter().map(|node| geometry_for_node(node, registry)).collect()
}

/// Screen-space distance from a point to a port centre, measured in world units.
pub fn port_hit(geometry: &NodeGeometry, point_world: Point, zoom: f32) -> Option<&PortGeometry> {
    let radius = PORT_HIT_RADIUS_PX / zoom.max(0.01);
    geometry
        .inputs
        .iter()
        .chain(geometry.outputs.iter())
        .filter(|port| {
            let dx = port.center.x - point_world.x;
            let dy = port.center.y - point_world.y;
            dx * dx + dy * dy <= radius * radius
        })
        .min_by(|a, b| {
            let da = (a.center.x - point_world.x).powi(2) + (a.center.y - point_world.y).powi(2);
            let db = (b.center.x - point_world.x).powi(2) + (b.center.y - point_world.y).powi(2);
            da.total_cmp(&db)
        })
}

/// Cubic Bezier control points from an output to an input, with horizontal handles.
pub fn edge_controls(from: Point, to: Point) -> (Point, Point) {
    let handle = ((to.x - from.x).abs() * 0.5).clamp(36.0, 160.0);
    (Point::new(from.x + handle, from.y), Point::new(to.x - handle, to.y))
}

/// Evaluate a cubic Bezier at `t` in [0, 1].
pub fn cubic_point(p0: Point, c1: Point, c2: Point, p3: Point, t: f32) -> Point {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    let x = u * u * u * p0.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * p3.x;
    let y = u * u * u * p0.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * p3.y;
    Point::new(x, y)
}

/// Distance from a point to a line segment.
pub fn distance_to_segment(point: Point, a: Point, b: Point) -> f32 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= f32::EPSILON {
        return ((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt();
    }
    let t = (((point.x - a.x) * vx + (point.y - a.y) * vy) / len_sq).clamp(0.0, 1.0);
    let proj = Point::new(a.x + t * vx, a.y + t * vy);
    ((point.x - proj.x).powi(2) + (point.y - proj.y).powi(2)).sqrt()
}

/// Cached world-space geometry of one edge. Screen-space paths are built only for visible edges.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeCurve {
    pub edge_id: just_flow_core::EdgeId,
    pub from: PortRef,
    pub to: PortRef,
    pub start: Point,
    pub end: Point,
    pub control1: Point,
    pub control2: Point,
    pub arrow: [Point; 3],
}

impl EdgeCurve {
    pub fn new(edge: &FlowEdge, start: Point, end: Point) -> Self {
        let (control1, control2) = edge_controls(start, end);
        let arrow = arrow_head(control2, end);
        Self {
            edge_id: edge.id.clone(),
            from: edge.from.clone(),
            to: edge.to.clone(),
            start,
            end,
            control1,
            control2,
            arrow,
        }
    }

    pub fn with_points(&mut self, start: Point, end: Point) {
        self.start = start;
        self.end = end;
        let (control1, control2) = edge_controls(start, end);
        self.control1 = control1;
        self.control2 = control2;
        self.arrow = arrow_head(control2, end);
    }

    pub fn point_at(&self, t: f32) -> Point {
        cubic_point(self.start, self.control1, self.control2, self.end, t)
    }

    pub fn bounds(&self) -> WorldRect {
        let mut bounds = WorldRect::new(self.start.x, self.start.y, 0.0, 0.0)
            .union(&WorldRect::new(self.end.x, self.end.y, 0.0, 0.0));
        for step in 1..12 {
            let p = self.point_at(step as f32 / 12.0);
            bounds = bounds.union(&WorldRect::new(p.x, p.y, 0.0, 0.0));
        }
        bounds.expand(8.0)
    }

    /// Distance from a world point to the curve (12-segment approximation).
    pub fn distance_to(&self, point: Point) -> f32 {
        let mut previous = self.start;
        let mut best = f32::INFINITY;
        for step in 1..=12 {
            let current = self.point_at(step as f32 / 12.0);
            best = best.min(distance_to_segment(point, previous, current));
            previous = current;
        }
        best
    }

    pub fn hit(&self, point: Point, zoom: f32) -> bool {
        self.distance_to(point) <= EDGE_HIT_DISTANCE_PX / zoom.max(0.01)
    }
}

/// Small filled arrow head at the target end of an edge.
pub fn arrow_head(control: Point, end: Point) -> [Point; 3] {
    let dx = end.x - control.x;
    let dy = end.y - control.y;
    let length = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = if length > f32::EPSILON { (dx / length, dy / length) } else { (-1.0, 0.0) };
    let size = 7.0;
    let half = 3.5;
    let base_x = end.x - ux * size;
    let base_y = end.y - uy * size;
    [
        end,
        Point::new(base_x - uy * half, base_y + ux * half),
        Point::new(base_x + uy * half, base_y - ux * half),
    ]
}

/// Result of validating a candidate connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionCheck {
    Valid,
    ReadOnly,
    MissingSourcePort,
    MissingTargetPort,
    Incompatible { from: PortDataType, to: PortDataType },
    ContextRequiresLoader,
    DuplicateEdge,
    UniquePortOccupied(PortRef),
}

impl ConnectionCheck {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }

    pub fn message_zh(&self) -> String {
        match self {
            Self::Valid => "可连接".to_string(),
            Self::ReadOnly => "当前为只读模式，不能连线".to_string(),
            Self::MissingSourcePort => "输出口不存在".to_string(),
            Self::MissingTargetPort => "输入口不存在".to_string(),
            Self::Incompatible { from, to } => {
                format!("类型不兼容：{} → {}", from.label_zh(), to.label_zh())
            }
            Self::ContextRequiresLoader => "上下文输入只接受加载节点".to_string(),
            Self::DuplicateEdge => "这两个端口之间已有连线".to_string(),
            Self::UniquePortOccupied(port) => format!("唯一端口 `{}` 已有连线", port.port),
        }
    }
}

/// Validate a candidate output -> input connection against the current document and descriptors.
pub fn connection_check(
    document: &WorkflowDocument,
    registry: &NodeTypeRegistry,
    from: &PortRef,
    to: &PortRef,
) -> ConnectionCheck {
    let Some(source_node) = document.node(&from.node_id) else {
        return ConnectionCheck::MissingSourcePort;
    };
    let Some(target_node) = document.node(&to.node_id) else {
        return ConnectionCheck::MissingTargetPort;
    };
    let Ok(source_ports) = registry.ports_for_node(source_node) else {
        return ConnectionCheck::MissingSourcePort;
    };
    let Ok(target_ports) = registry.ports_for_node(target_node) else {
        return ConnectionCheck::MissingTargetPort;
    };
    let Some(from_port) = source_ports.output(&from.port) else {
        return ConnectionCheck::MissingSourcePort;
    };
    let Some(to_port) = target_ports.input(&to.port) else {
        return ConnectionCheck::MissingTargetPort;
    };
    if to.port == PORT_CONTEXT
        && target_node.kind.type_id().as_str() == NODE_TYPE_AGENT
        && source_node.kind.type_id().as_str() != "loader"
    {
        return ConnectionCheck::ContextRequiresLoader;
    }
    if !from_port.data_type.is_compatible_with(to_port.data_type) {
        return ConnectionCheck::Incompatible { from: from_port.data_type, to: to_port.data_type };
    }
    if document.edges.iter().any(|edge| edge.from == *from && edge.to == *to) {
        return ConnectionCheck::DuplicateEdge;
    }
    if !from_port.multi && document.edges.iter().any(|edge| edge.from == *from) {
        return ConnectionCheck::UniquePortOccupied(from.clone());
    }
    if !to_port.multi && document.edges.iter().any(|edge| edge.to == *to) {
        return ConnectionCheck::UniquePortOccupied(to.clone());
    }
    ConnectionCheck::Valid
}

/// Result of a canvas hit test in screen-local coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    Empty,
    Node(NodeId),
    Port(PortRef),
    Edge(just_flow_core::EdgeId),
}

impl HitTarget {
    pub fn node_id(&self) -> Option<&NodeId> {
        match self {
            Self::Node(id) => Some(id),
            Self::Port(port) => Some(&port.node_id),
            _ => None,
        }
    }
}

/// Hit-test nodes, ports, then edges at a local screen point.
pub fn hit_test(
    viewport: &Viewport,
    local_point: Point,
    nodes: &[NodeGeometry],
    edges: &[EdgeCurve],
    zoom: f32,
) -> HitTarget {
    let world = screen_to_world(viewport, local_point);
    for node in nodes.iter().rev() {
        if let Some(port) = port_hit(node, world, zoom) {
            return HitTarget::Port(port.port.clone());
        }
    }
    for node in nodes.iter().rev() {
        if node.rect.contains(world) {
            return HitTarget::Node(node.node_id.clone());
        }
    }
    for edge in edges {
        if edge.bounds().contains(world) && edge.hit(world, zoom) {
            return HitTarget::Edge(edge.edge_id.clone());
        }
    }
    HitTarget::Empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_flow_core::{FlowEdge, FlowNode, LoaderConfig, NodeKind, WorkflowDocument};

    fn viewport() -> Viewport {
        Viewport { x: 40.0, y: -20.0, zoom: 1.5 }
    }

    #[test]
    fn world_and_screen_round_trip() {
        let vp = viewport();
        let world = Point::new(120.25, -45.5);
        let screen = world_to_screen(&vp, world);
        let back = screen_to_world(&vp, screen);
        assert!((back.x - world.x).abs() < 0.001);
        assert!((back.y - world.y).abs() < 0.001);
    }

    #[test]
    fn zoom_keeps_the_pointer_world_point_fixed() {
        let vp = viewport();
        let anchor = Point::new(260.0, 180.0);
        let before = screen_to_world(&vp, anchor);
        let zoomed = zoom_at(&vp, anchor, 2.4);
        let after = screen_to_world(&zoomed, anchor);
        assert!((after.x - before.x).abs() < 0.001);
        assert!((after.y - before.y).abs() < 0.001);
        assert_eq!(zoomed.zoom, 2.4);
        assert_eq!(zoom_at(&vp, anchor, 99.0).zoom, MAX_ZOOM);
        assert_eq!(zoom_at(&vp, anchor, 0.0001).zoom, MIN_ZOOM);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
    }

    #[test]
    fn scroll_zoom_factor_is_bounded_and_directional() {
        assert!(zoom_factor_from_scroll(-120.0) > 1.0);
        assert!(zoom_factor_from_scroll(120.0) < 1.0);
        assert!(zoom_factor_from_scroll(-100_000.0) <= 1.5);
        assert!(zoom_factor_from_scroll(100_000.0) >= 0.66);
    }

    #[test]
    fn reveal_centres_the_world_point() {
        let vp = reveal_viewport(&viewport(), Point::new(200.0, 100.0), 800.0, 600.0);
        let screen = world_to_screen(&vp, Point::new(200.0, 100.0));
        assert!((screen.x - 400.0).abs() < 0.001);
        assert!((screen.y - 300.0).abs() < 0.001);
    }

    #[test]
    fn node_layout_places_inputs_left_and_outputs_right() {
        let node = FlowNode::new("n", "代理", NodeKind::agent("c"));
        let registry = NodeTypeRegistry::builtin();
        let geometry = geometry_for_node(&node, &registry);
        assert_eq!(geometry.rect.width, NODE_WIDTH);
        assert_eq!(
            geometry.rect.height,
            NODE_HEADER_HEIGHT + NODE_BODY_PADDING * 2.0 + 2.0 * PORT_ROW_HEIGHT
        );
        let input = geometry.input("input").unwrap();
        let context = geometry.input("context").unwrap();
        let output = geometry.output("output").unwrap();
        assert_eq!(input.center.x, geometry.rect.x);
        assert_eq!(output.center.x, geometry.rect.right());
        assert!(input.center.y < context.center.y);
        assert!(geometry.rect.contains(input.center));
        assert!(geometry.rect.contains(output.center));
    }

    #[test]
    fn dispatch_geometry_uses_dynamic_outputs() {
        let node = FlowNode::new("d", "分发", NodeKind::dispatch(["甲", "乙", "丙"]));
        let registry = NodeTypeRegistry::builtin();
        let geometry = geometry_for_node(&node, &registry);
        assert_eq!(geometry.outputs.len(), 3);
        assert_eq!(geometry.outputs[0].port.port, "甲");
        assert_eq!(geometry.outputs[1].port.port, "乙");
        assert_eq!(geometry.outputs[2].port.port, "丙");
        let rows = 3.0;
        assert_eq!(
            geometry.rect.height,
            NODE_HEADER_HEIGHT + NODE_BODY_PADDING * 2.0 + rows * PORT_ROW_HEIGHT
        );
    }

    #[test]
    fn port_hit_uses_screen_radius() {
        let node = FlowNode::new("n", "中转", NodeKind::relay());
        let registry = NodeTypeRegistry::builtin();
        let geometry = geometry_for_node(&node, &registry);
        let output = geometry.output("output").unwrap();
        assert_eq!(
            port_hit(&geometry, output.center, 1.0).map(|p| p.port.clone()),
            Some(output.port.clone())
        );
        assert!(port_hit(&geometry, Point::new(output.center.x + 20.0, output.center.y), 1.0).is_none());
        // At higher zoom the same screen radius covers less world space.
        assert!(port_hit(&geometry, Point::new(output.center.x + 8.0, output.center.y), 2.0).is_none());
    }

    #[test]
    fn edge_curve_hit_and_arrow_direction() {
        let edge = FlowEdge::new("e", PortRef::new("a", "output"), PortRef::new("b", "input"));
        let curve = EdgeCurve::new(&edge, Point::new(0.0, 0.0), Point::new(200.0, 100.0));
        let start = curve.point_at(0.0);
        let end = curve.point_at(1.0);
        assert!((start.x).abs() < 0.01 && (start.y).abs() < 0.01);
        assert!((end.x - 200.0).abs() < 0.01 && (end.y - 100.0).abs() < 0.01);
        assert!(curve.hit(curve.point_at(0.5), 1.0));
        assert!(!curve.hit(Point::new(50.0, 500.0), 1.0));
        assert_eq!(curve.arrow[0], Point::new(200.0, 100.0));
        assert!(curve.arrow[0].x > curve.arrow[1].x);
    }

    #[test]
    fn connection_check_rejects_incompatible_context_and_unique_ports() {
        let registry = NodeTypeRegistry::builtin();
        let mut document = WorkflowDocument::new();
        document.nodes.push(FlowNode::new("loader", "资料", NodeKind::loader(LoaderConfig::prompt("x"))));
        document.nodes.push(FlowNode::new("agent", "代理", NodeKind::agent("c")));
        document.nodes.push(FlowNode::new("relay", "中转", NodeKind::relay()));
        let ok = connection_check(
            &document,
            &registry,
            &PortRef::new("relay", "output"),
            &PortRef::new("agent", "input"),
        );
        assert_eq!(ok, ConnectionCheck::Valid);
        let bad = connection_check(
            &document,
            &registry,
            &PortRef::new("loader", "context"),
            &PortRef::new("agent", "input"),
        );
        assert!(matches!(bad, ConnectionCheck::Incompatible { .. }));
        assert_eq!(
            connection_check(
                &document,
                &registry,
                &PortRef::new("relay", "output"),
                &PortRef::new("relay", "input"),
            ),
            ConnectionCheck::Valid
        );
        assert_eq!(
            connection_check(
                &document,
                &registry,
                &PortRef::new("relay", "input"),
                &PortRef::new("agent", "input"),
            ),
            ConnectionCheck::MissingSourcePort
        );
    }

    #[test]
    fn unique_port_descriptor_blocks_a_second_edge() {
        let mut registry = NodeTypeRegistry::builtin();
        use just_flow_core::{NodeCategory, NodeTypeDescriptor, NodeTypeId, PortDescriptor};
        let descriptor = NodeTypeDescriptor {
            type_id: NodeTypeId::from("test.unique"),
            name: "唯一测试".to_string(),
            description: String::new(),
            category: NodeCategory::Plugin,
            inputs: vec![PortDescriptor::unique("only", PortDataType::Flow)],
            outputs: vec![PortDescriptor::new("out", PortDataType::Flow)],
            params_schema: serde_json::json!({"type":"object"}),
            bypassable: false,
        };
        registry.register(descriptor).unwrap();
        let mut document = WorkflowDocument::new();
        document.nodes.push(FlowNode::new("a", "A", NodeKind::relay()));
        document.nodes.push(FlowNode::new("u", "U", NodeKind::plugin("test.unique", serde_json::json!({}))));
        let first =
            connection_check(&document, &registry, &PortRef::new("a", "output"), &PortRef::new("u", "only"));
        assert_eq!(first, ConnectionCheck::Valid);
        document.edges.push(FlowEdge::new("e1", PortRef::new("a", "output"), PortRef::new("u", "only")));
        let second =
            connection_check(&document, &registry, &PortRef::new("a", "output"), &PortRef::new("u", "only"));
        assert_eq!(second, ConnectionCheck::DuplicateEdge);
        document.nodes.push(FlowNode::new("b", "B", NodeKind::relay()));
        let occupied =
            connection_check(&document, &registry, &PortRef::new("b", "output"), &PortRef::new("u", "only"));
        assert!(matches!(occupied, ConnectionCheck::UniquePortOccupied(_)));
    }

    #[test]
    fn hit_test_prefers_port_then_node_then_edge() {
        let registry = NodeTypeRegistry::builtin();
        let mut document = WorkflowDocument::new();
        document.nodes.push(FlowNode::new("a", "A", NodeKind::relay()).with_position(Point::new(0.0, 0.0)));
        document.nodes.push(FlowNode::new("b", "B", NodeKind::relay()).with_position(Point::new(300.0, 0.0)));
        document.edges.push(FlowEdge::new("e", PortRef::new("a", "output"), PortRef::new("b", "input")));
        let nodes = layout_document(&document, &registry);
        let edge = EdgeCurve::new(
            &document.edges[0],
            nodes[0].output("output").unwrap().center,
            nodes[1].input("input").unwrap().center,
        );
        let edges = vec![edge];
        let vp = Viewport::default();
        let port = &nodes[0].output("output").unwrap().port;
        let screen_port = world_to_screen(&vp, nodes[0].output("output").unwrap().center);
        assert_eq!(hit_test(&vp, screen_port, &nodes, &edges, 1.0), HitTarget::Port(port.clone()));
        let node_point = world_to_screen(&vp, Point::new(30.0, 60.0));
        assert_eq!(hit_test(&vp, node_point, &nodes, &edges, 1.0), HitTarget::Node(NodeId::from("a")));
        let mid = world_to_screen(&vp, edges[0].point_at(0.5));
        assert_eq!(
            hit_test(&vp, mid, &nodes, &edges, 1.0),
            HitTarget::Edge(just_flow_core::EdgeId::from("e"))
        );
        assert_eq!(hit_test(&vp, Point::new(1000.0, 1000.0), &nodes, &edges, 1.0), HitTarget::Empty);
    }
}
