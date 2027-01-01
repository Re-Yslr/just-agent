//! # just-flow-engine
//!
//! 会话式多代理工作流的确定性执行引擎（JA-15）。
//!
//! 引擎是纯 Rust 状态机：只依赖 `just-flow-core` 的共享领域类型与端口，以及
//! `just-contracts` 的 `ServiceError` / `Clock`。它不访问 pi、不启动子进程、
//! 不读写数据库，也不依赖 GPUI。外部世界通过以下边界接入：
//!
//! - [`FlowRepository`]：持久化地图、Run 与检查点；
//! - [`EngineAction`]：引擎产出的待执行工作（代理回合 / 判定 / 插件调用）；
//! - [`AgentRuntime`]、[`JudgeRuntime`]、[`PluginRuntime`]：由调用方执行动作，
//!   再把结果交回 [`Engine::deliver_agent_outcome`] 等方法；
//! - [`FlowDriver`]：同步测试与简单嵌入用的便捷驱动器，把动作交给三个 runtime。
//!
//! 完整状态机、检查点协议与接入顺序见 crate README。

#![forbid(unsafe_code)]

pub mod driver;
mod engine;
mod loader;
mod model;
mod scheduling;

pub use driver::FlowDriver;
pub use engine::Engine;
pub use loader::{LoaderFileReader, StdLoaderFileReader, SystemClock};
pub use model::{
    ActionStatus, DispatchCall, DispatchCallAck, EngineAction, EngineError, RunLogEntry, RunProjection,
    StartRequest, WaitingInteraction,
};
