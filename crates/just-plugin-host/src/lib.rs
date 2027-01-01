//! # just-plugin-host
//!
//! Just Agent 的进程外界面插件宿主与贡献协议（工单 JA-08）。
//!
//! - [`manifest`]：`plugin.json` 解析、插件目录发现与诊断。
//! - [`contribution`]：贡献模型（Command / SidebarItem / RightPanelTab / ...）。
//! - [`registry`]：贡献注册表、按 id 查找与 action 路由。
//! - [`protocol`]：JSONL 协议 envelope。
//! - [`host`]：lazy 启动的进程外插件宿主、超时与故障隔离。
//! - [`workflow`]：workflowNodes 清单校验、节点注册表与 flow-core 描述转换。
//! - [`workflow_runtime`]：PluginRuntime 执行适配器、严格输出校验与结构化错误。
//!
//! 快速示例：
//!
//! ```no_run
//! use just_plugin_host::{discover_plugins, HostConfig, PluginHost};
//! use serde_json::json;
//!
//! let catalog = discover_plugins(std::path::Path::new("fixtures/plugins"));
//! for diagnostic in &catalog.diagnostics { eprintln!("{diagnostic:?}"); }
//! let host = PluginHost::new(HostConfig::default());
//! host.add_plugins(catalog.plugins).unwrap();
//! let reply = host.request("echo", "echo", json!({"text": "hi"})).unwrap();
//! println!("{reply}");
//! host.shutdown();
//! ```

#![forbid(unsafe_code)]

pub mod contribution;
pub mod host;
pub mod manifest;
pub mod protocol;
pub mod registry;
pub mod workflow;
pub mod workflow_runtime;

pub use contribution::{
    CommandContribution, ComposerActionContribution, Contribution, ContributionKind, KeybindingContribution,
    PiExtensionContribution, PiExtensionRef, RightPanelTabContribution, SessionLinkContribution,
    SettingField, SettingOption, SettingsSectionContribution, SidebarItemContribution,
    StatusItemContribution, ToolViewContribution,
};
pub use host::{
    EventSubscription, HostConfig, HostError, HostEvent, PendingRequest, PluginHost, PluginInfo, PluginState,
    DEFAULT_MAX_PROTOCOL_LINE_BYTES, DEFAULT_MAX_STDERR_LINE_BYTES,
};
pub use manifest::{
    discover_plugins, discover_plugins_with, Diagnostic, DiagnosticKind, DiscoveryOptions, PluginCatalog,
    PluginManifest, DEFAULT_PROTOCOL_VERSION,
};
pub use protocol::{parse_line, parse_value, ErrorPayload, WireMessage, PROTOCOL_VERSION};
pub use registry::{
    ActionCallback, ActionContext, ActionDispatch, ActionRoute, ContributionRegistry, RegisteredContribution,
    RegistryError,
};
pub use workflow::{
    parse_workflow_node, WorkflowNodeDefinition, WorkflowNodeEntry, WorkflowNodeRegistry, WorkflowPort,
    RESERVED_WORKFLOW_PORT_NAMES, WORKFLOW_INVOKE_METHOD,
};
pub use workflow_runtime::{
    WorkflowNodeError, WorkflowNodeErrorKind, WorkflowNodeRuntime, DEFAULT_IDEMPOTENCY_CACHE_CAPACITY,
};
