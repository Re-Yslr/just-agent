//! # just-subagents
//!
//! DSH 式异步子代理全栈：SubagentManager、5 个模型工具处理器、完成通知收件箱、
//! 深度/并发/名称限制、审批自动拒绝与 SubagentLifecycleHooks 接缝。
//! 不依赖 just-runtime；01 通过 handle_subagent_tool / 通知接口 / hooks trait 接入。

#![forbid(unsafe_code)]

pub mod hooks;
pub mod manager;
pub mod tools;

pub use hooks::{
    NoopSubagentHooks, SubagentHookContext, SubagentHookOutcome, SubagentLifecycleHooks,
    SubagentPermissionContext, SubagentPermissionOutcome,
};
pub use manager::{
    SubagentChanged, SubagentEntry, SubagentList, SubagentManager, SubagentNotification, SubagentSendResult,
    SubagentSpawnResult, SubagentStatus, SubagentWaitResult, SubagentsSnapshot, validate_subagent_name,
};
pub use tools::{SubagentToolContext, SubagentToolError, handle_subagent_tool};
