//! Derived, cached world-space scene used by rendering, hit testing, and benchmarks.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use just_flow_core::{
    NodeId, NodeTypeRegistry, Point, PortRef, WorkflowDocument, effective_graph_with_types,
};

use crate::geometry::{
    EdgeCurve, NODE_BODY_PADDING, NODE_HEADER_HEIGHT, NodeGeometry, PORT_ROW_HEIGHT, WorldRect,
    layout_document,
};

/// Cached render scene: nodes + port centres + edge curves + bypass flags.
#[derive(Debug, Clone, Default)]
pub(crate) struct DerivedScene {
    pub nodes: Vec<NodeGeometry>,
    pub node_index: BTreeMap<NodeId, usize>,
    pub edges: Vec<EdgeCurve>,
    pub bypassed: BTreeSet<NodeId>,
    pub blocked: BTreeSet<NodeId>,
}

impl DerivedScene {
    pub fn build(document: &WorkflowDocument, registry: &NodeTypeRegistry) -> Self {
        let nodes = layout_document(document, registry);
        let mut node_index = BTreeMap::new();
        for (index, node) in nodes.iter().enumerate() {
            node_index.insert(node.node_id.clone(), index);
        }
        let mut edges = Vec::with_capacity(document.edges.len());
        for edge in &document.edges {
            let from = node_index.get(&edge.from.node_id).and_then(|index| nodes[*index].port(&edge.from));
            let to = node_index.get(&edge.to.node_id).and_then(|index| nodes[*index].port(&edge.to));
            if let (Some(from), Some(to)) = (from, to) {
                edges.push(EdgeCurve::new(edge, from.center, to.center));
            }
        }
        let effective = effective_graph_with_types(document, registry);
        let bypassed = effective.bypassed_nodes.iter().map(|node| node.node_id.clone()).collect();
        let blocked = effective.blocked_nodes.iter().map(|node| node.node_id.clone()).collect();
        Self { nodes, node_index, edges, bypassed, blocked }
    }

    pub fn node(&self, node_id: &NodeId) -> Option<&NodeGeometry> {
        self.node_index.get(node_id).and_then(|index| self.nodes.get(*index))
    }

    pub fn port_center(&self, port: &PortRef) -> Option<Point> {
        self.node(&port.node_id).and_then(|node| node.port(port).map(|port| port.center))
    }

    /// Move one node and update only the edge curves incident to it. O(degree).
    pub fn move_node(&mut self, node_id: &NodeId, position: Point) {
        let Some(index) = self.node_index.get(node_id).copied() else {
            return;
        };
        let Some(node) = self.nodes.get_mut(index) else {
            return;
        };
        let width = node.rect.width;
        node.rect.x = position.x;
        node.rect.y = position.y;
        let rows_top = node.rect.y + NODE_HEADER_HEIGHT + NODE_BODY_PADDING;
        for (row, port) in node.inputs.iter_mut().enumerate() {
            port.center = Point::new(node.rect.x, rows_top + (row as f32 + 0.5) * PORT_ROW_HEIGHT);
        }
        for (row, port) in node.outputs.iter_mut().enumerate() {
            port.center = Point::new(node.rect.x + width, rows_top + (row as f32 + 0.5) * PORT_ROW_HEIGHT);
        }
        let Some(node) = self.nodes.get(index) else {
            return;
        };
        let mut updates: Vec<(usize, Option<Point>, Option<Point>)> = Vec::new();
        for (edge_index, curve) in self.edges.iter().enumerate() {
            let from_center = if curve.from.node_id == *node_id {
                node.port(&curve.from).map(|port| port.center)
            } else {
                None
            };
            let to_center = if curve.to.node_id == *node_id {
                node.port(&curve.to).map(|port| port.center)
            } else {
                None
            };
            if from_center.is_some() || to_center.is_some() {
                updates.push((edge_index, from_center, to_center));
            }
        }
        for (edge_index, from_center, to_center) in updates {
            if let Some(curve) = self.edges.get_mut(edge_index) {
                let start = from_center.unwrap_or(curve.start);
                let end = to_center.unwrap_or(curve.end);
                curve.with_points(start, end);
            }
        }
    }

    /// World bounds of all nodes, useful for tests and host-side fit-to-view.
    pub fn world_bounds(&self) -> Option<WorldRect> {
        self.nodes.iter().map(|node| node.rect).reduce(|a, b| a.union(&b))
    }
}

/// Pure CPU measurement entry for layout/edge-cache work. This is not a GPU frame-rate claim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutBenchmark {
    pub nodes: usize,
    pub edges: usize,
    pub iterations: u32,
    pub elapsed_micros: u64,
}

impl LayoutBenchmark {
    pub fn micros_per_iteration(&self) -> f64 {
        if self.iterations == 0 { 0.0 } else { self.elapsed_micros as f64 / self.iterations as f64 }
    }
}

/// Repeatedly build the derived scene for a document and measure pure CPU time.
pub fn measure_layout(
    document: &WorkflowDocument,
    registry: &NodeTypeRegistry,
    iterations: u32,
) -> LayoutBenchmark {
    let iterations = iterations.max(1);
    let started = Instant::now();
    let mut last_nodes = 0;
    let mut last_edges = 0;
    for _ in 0..iterations {
        let scene = DerivedScene::build(document, registry);
        last_nodes = scene.nodes.len();
        last_edges = scene.edges.len();
        std::hint::black_box(last_nodes + last_edges);
    }
    LayoutBenchmark {
        nodes: last_nodes,
        edges: last_edges,
        iterations,
        elapsed_micros: started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
    }
}
