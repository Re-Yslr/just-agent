//! # just-session
//!
//! JA-10 会话纵切：用 `SessionOrchestrator` 把 `SqliteStore`、`SettingsService`、`PiSupervisor` 和
//! pi RPC 会话组合成真实可运行的对话服务。
//!
//! - 每个主对话拥有独立的 pi 子进程与独立会话文件（`<data_dir>/sessions/session-<hex>.jsonl`）。
//! - pi 事件被投影为可序列化的 `TranscriptEntry`（用户/助手/思考/工具卡/通知）与 `TurnReport`；
//!   只有 `agent_settled { aborted: false }` 才是成功终态。
//! - 快照 + 进程内多订阅广播 + `events_since` 重放 + SQLite `app_settings` 持久化，让 UI 与
//!   JA-18 工作流网关都能稳定读取会话状态；不暴露 SQL。
//! - 权限由内嵌 pi 扩展 `just-permission-gate.js` 询问宿主，策略与审批状态机复用 `just-settings`。
//!
//! 公开 API、状态机与 JA-18 接入示例见 crate 的 README.md。

#![forbid(unsafe_code)]

mod checkpoint;
mod context;
mod engine;
mod export;
mod goal;
mod orchestrator;
mod pi_supervisor;
mod rewind;
mod runtime;
pub mod types;

pub use engine::{EngineConfig, EngineRequestHandle, EngineSession, EngineSupervisor, KernelSupervisor};
pub use just_contracts::{
    Goal, GoalActivation, GoalBlockReason, GoalHistoryEntry, GoalOperation, GoalPhase, GoalView,
    RewindFileAction, RewindFileChange, RewindFileFailure, RewindFilePreview, RewindFileReport,
    RewindFileSkip, RewindGhostRound, RewindMarker, RewindMode, RewindPreview, RewindResult, RewindState,
    DEFAULT_GOAL_MAX_ROUNDS, GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS, MAX_CHECKPOINT_FILE_BYTES,
    MAX_GOAL_MAX_ROUNDS, MAX_REWIND_FILE_CHECKPOINTS, MIN_GOAL_MAX_ROUNDS,
};
pub use just_pi::InteractionResponse;
pub use orchestrator::SessionOrchestrator;
pub use pi_supervisor::{PiSupervisor, PERMISSION_GATE_EXTENSION};
pub use runtime::{
    PermissionHookDecision, PermissionRequestContext, PermissionRequestHooks, SessionRuntimeProvider,
};
pub use types::{
    ChatMessage, ConversationRuntimeOptions, EntryStatus, ForkConversationResult, MessageRole,
    NewConversationPresetOptions, NoticeLevel, PendingApproval, PendingInteraction, RewindHistory,
    SendDisposition, SendReceipt, SessionEvent, SessionEventKind, SessionOptions, SessionSnapshot,
    StopStatus, SubagentPermissionDecision, SubagentPermissionGate, ToolStatus, TranscriptEntry, TurnId,
    TurnOutcome, TurnReport,
};
