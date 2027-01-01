//! # just-runtime
//!
//! JA-32 运行时基座：
//! - std-only 回环 HTTP 桥（/runtime/config、/event、/tool、/poll）；
//! - RuntimeHost 配置装配、工具注册表、SessionRuntimeProvider 与 DSH 技能展开；
//! - HookRuntime（14 事件、信任/启停、并发/async/超时/取消、运行状态事件）；
//! - TS 扩展扫描/信任/显式加载（用户、受信项目、插件 contributes.piExtensions）；
//! - PermissionRequest hooks 适配器与 SubagentStart/Stop 同步方法。

#![forbid(unsafe_code)]

mod bridge;
mod hooks;
mod host;
mod notifications;
mod state;
mod tools;
mod ts_extensions;

pub use bridge::{generate_runtime_token, RuntimeServer};
pub use hooks::{
    HookCatalog, HookDecision, HookEntryView, HookEventSink, HookIssueView, HookRunLogEntry, HookRuntime,
    HookSinkEvent, HookWorkspace, NullHookEventSink, OrchestratorHookEventSink, RecordingHookEventSink,
    SubagentHookContext, HOOK_RUN_LOG_LIMIT, HOOK_STATE_PREFIX,
};
pub use host::{
    expand_skill_commands, BridgeEndpoint, CatalogPort, EmptyCatalogPort, OrchestratorSessionPort,
    RuntimeConfig, RuntimeConversationContext, RuntimeGuidance, RuntimeHost, RuntimeHostConfig,
    RuntimeHostError, RuntimeMcpBinding, RuntimeMcpServer, RuntimeSessionPort, RuntimeSkillBinding,
    RuntimeSkillCommand, RuntimeToolToggles,
};
pub use notifications::{notification_fields, NotificationQueue, RuntimeNotification};
pub use state::{KeyValueStore, MemoryKeyValueStore, SqliteKeyValueStore};
pub use tools::{RuntimeToolContext, RuntimeToolError, RuntimeToolHandler, ToolRegistry};
pub use ts_extensions::{
    ExtensionStateRecord, TsExtensionCatalog, TsExtensionEntry, TsExtensionIssue, TsExtensionManager,
    TsExtensionSource, TsWorkspace, EXTENSIONS_MIGRATED_KEY, EXTENSION_STATE_PREFIX,
};
