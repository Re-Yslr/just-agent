//! Embeddable native GPUI workflow-map canvas for Just Agent (JA-14).
//!
//! `WorkflowMapView` receives a `WorkflowDocument`, `NodeTypeRegistry`, selection, run overlay,
//! transient subagent activity, and an editability flag. It renders and handles mouse/keyboard
//! interaction, emits [`WorkflowIntent`] values through [`WorkflowMapHost`]/`drain_intents()`,
//! and never reads storage, calls pi, runs the engine, or touches the network.

#![forbid(unsafe_code)]

pub mod controller;
pub mod geometry;
pub mod inspector;
pub mod model;
pub mod palette;
pub mod scene;
mod text_input;
pub mod view;

pub use controller::{NODE_DRAG_THRESHOLD_PX, PrimaryPress, WorkflowMapState};
pub use geometry::*;
pub use inspector::*;
pub use just_contracts::{ModelSpec, ThinkingLevel};
pub use model::*;
pub use palette::palette_entries;
pub use scene::{LayoutBenchmark, measure_layout};
pub use view::WorkflowMapView;
