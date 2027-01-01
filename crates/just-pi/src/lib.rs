//! # just-pi
//!
//! Just Agent 的 pi RPC 桥（纯库，被 JA-10 调用）：把一个会话的
//! pi --mode rpc 子进程封装成可测、不会卡住 UI 的 Rust 接口。
//!
//! ## 快速开始
//!
//! ```no_run
//! use std::time::Duration;
//! use just_pi::{PiConfig, PiSession};
//!
//! let config = PiConfig::from_runtime_root(".runtime/pi")
//!     .with_cwd(".")
//!     .with_session_file("sessions/demo.jsonl");
//! let session = PiSession::new(config); // lazy：不 spawn
//! let handle = session.prompt("你好").unwrap(); // 自动 ensure_started
//! let state = session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap();
//! println!("{:?}", state.data_or_null());
//! let _ = handle;
//! let _ = session.shutdown(Duration::from_secs(3));
//! ```
//!
//! 详细说明见 crate README。公共 API 的契约也写在各类型的 rustdoc 上。
//!
//! ## 模块
//!
//! - [jsonl]：严格 LF-only JSONL 分帧（U+2028/U+2029 不切）。
//! - [event]：PiEvent 归一（message delta / tool / run state / 错误 / 重试 / 压缩 / 队列 / Interaction）。
//! - [interaction]：extension_ui_request 的待回答 InteractionRequest。
//! - [protocol]：PiResponse 与 StreamingBehavior。
//! - [session]：PiSession：lazy spawn、id 关联、有界队列、shutdown、Job Object。
//! - [stderr]：有界 stderr 环形诊断。
//! - [policy]：热进程策略（默认最多 2 个热进程 + 空闲挂起；纯可调用 API）。
//!
//! 本 crate 永远不把 stdout 写入日志；stdout 只用于 JSONL 解析。

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod error;
pub mod event;
pub mod interaction;
pub mod jsonl;
pub mod policy;
pub mod protocol;
pub mod session;
pub mod stderr;

mod job_object;

pub use error::PiError;
pub use event::{
    AutoRetryEvent, CompactionEvent, ErrorEvent, MessageDelta, PiEvent, PiEventKind, ProcessExit,
    QueueUpdate, RunState,
};
pub use interaction::{InteractionKind, InteractionRequest, InteractionResponse};
pub use jsonl::{DecodedLine, JsonlDecoder, LineTooLong};
pub use policy::{HotProcessPolicy, DEFAULT_IDLE_TIMEOUT, DEFAULT_MAX_HOT};
pub use protocol::{PiResponse, StreamingBehavior};
pub use session::{
    PiConfig, PiSession, RequestHandle, SessionState, ShutdownReport, DEFAULT_COMMAND_QUEUE_CAPACITY,
    DEFAULT_EVENT_CAPACITY, DEFAULT_MAX_LINE_BYTES, DEFAULT_SHUTDOWN_TIMEOUT, DEFAULT_STDERR_RING_BYTES,
};
pub use stderr::StderrSnapshot;
