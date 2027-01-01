//! # just-flow-core
//!
//! Just Agent 工作流地图的共享纯领域模型、校验与端口 trait（JA-13）。
//!
//! - 不依赖 IO、数据库、GPUI、网络、子进程；运行期只依赖 serde / serde_json。
//! - `value`：FlowValue / FlowBatch / EdgeEnvelope / FlowSignal。
//! - `graph`：WorkflowDocument / FlowNode / NodeKind / LoaderConfig / FlowEdge。
//! - `port_desc`：内置与插件节点共用的端口描述协议与 NodeTypeRegistry。
//! - `schema`：参数 JSON Schema 子集校验（带字段路径的中文诊断）。
//! - `validate`：validate_graph / validate_graph_with_types。
//! - `effective`：按 enabled 求执行图（旁路重连/屏蔽移除）。
//! - `dispatch` / `merge` / `judge`：轮次纯辅助。
//! - `run`：Run / 节点运行状态 / 轮次 / 检查点类型。
//! - `ports`：FlowRepository / AgentRuntime / JudgeRuntime / PluginRuntime。
//!
//! 详细接线指引见 crate README。

#![forbid(unsafe_code)]

pub mod dispatch;
pub mod effective;
pub mod graph;
pub mod ids;
pub mod judge;
pub mod merge;
pub mod port_desc;
pub mod ports;
pub mod run;
pub mod schema;
pub mod validate;
pub mod value;

pub use dispatch::*;
pub use effective::*;
pub use graph::*;
pub use ids::*;
pub use judge::*;
pub use just_contracts::ServiceError;
pub use merge::*;
pub use port_desc::*;
pub use ports::*;
pub use run::*;
pub use schema::*;
pub use validate::*;
pub use value::*;
