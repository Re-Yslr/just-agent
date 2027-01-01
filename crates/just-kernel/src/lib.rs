//! # just-kernel
//!
//! Just Agent 的原生 Rust 执行内核：进程内完成 Provider 流式调用、代理 Loop、
//! 原生工具执行、上下文管理与压缩，不启动 Node/pi 子进程。

pub mod error;
pub mod event;
pub mod flow;
pub mod interaction;
pub mod mcp;
pub mod protocol;
pub mod provider;
pub mod session;
pub mod tools;

pub use error::KernelError;
pub use event::{
    AutoRetryEvent, CompactionEvent, ErrorEvent, KernelEvent, KernelEventKind, MessageDelta, ProcessExit,
    QueueUpdate, RunState,
};
pub use interaction::{InteractionKind, InteractionRequest, InteractionResponse};
pub use protocol::{KernelResponse, StreamingBehavior};
pub use session::{KernelConfig, KernelSession, KernelToolBackend, RequestHandle};
pub use tools::{ToolMode, ToolOutput, ToolSpec};
