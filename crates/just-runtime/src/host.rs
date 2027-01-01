//! RuntimeHost：运行时桥四路由、配置装配、工具路由、SessionRuntimeProvider 与 PermissionRequest hooks。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, Weak};

use just_contracts::{ConversationOrigin, ConversationStatus, PermissionPreset};
use just_hooks::{HookEvent, HookInvocation};
use just_platform_win::PwshService;
use just_session::{
    ConversationRuntimeOptions, PermissionHookDecision, PermissionRequestContext, PermissionRequestHooks,
    SessionEventKind, SessionOrchestrator, SessionRuntimeProvider,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::hooks::{HookCatalog, HookDecision, HookRuntime, HookWorkspace, SubagentHookContext};
use crate::notifications::{NotificationQueue, RuntimeNotification};
use crate::state::KeyValueStore;
use crate::tools::{RuntimeToolContext, RuntimeToolError, RuntimeToolHandler, ToolRegistry};
use crate::ts_extensions::{TsExtensionManager, TsWorkspace};

/// 运行时桥端点（由 RuntimeServer 启动后写回 Host）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeEndpoint {
    pub url: String,
    pub token: String,
}

/// 按会话生成时间线 guidance 的提供者（由宿主/集成层注入）。
type TimelineGuidanceProvider = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// RuntimeHost 装配配置。
#[derive(Debug, Clone)]
pub struct RuntimeHostConfig {
    pub data_dir: PathBuf,
    pub runtime_extension: PathBuf,
    pub plugins_dir: PathBuf,
    pub runtime_timeout_ms: u64,
    pub subagents_enabled: bool,
    pub subagent_max_depth: u32,
    pub timeline_enabled: bool,
}

impl RuntimeHostConfig {
    pub fn new(data_dir: impl Into<PathBuf>, runtime_extension: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Self {
            plugins_dir: data_dir.join("plugins"),
            data_dir,
            runtime_extension: runtime_extension.into(),
            runtime_timeout_ms: 15_000,
            subagents_enabled: true,
            subagent_max_depth: 1,
            timeline_enabled: true,
        }
    }

    pub fn with_plugins_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.plugins_dir = dir.into();
        self
    }

    pub fn with_subagent_settings(mut self, enabled: bool, max_depth: u32) -> Self {
        self.subagents_enabled = enabled;
        self.subagent_max_depth = max_depth;
        self
    }

    pub fn with_timeline_enabled(mut self, enabled: bool) -> Self {
        self.timeline_enabled = enabled;
        self
    }
}

/// 02 的 `Catalog::runtime_skill_bindings` 同构数据（由 port 适配器提供）。
#[derive(Debug, Clone)]
pub struct RuntimeSkillBinding {
    pub name: String,
    pub description: String,
    pub entry_path: PathBuf,
    pub model_invocable: bool,
    pub user_invocable: bool,
}

/// 02 的 `Catalog::runtime_mcp_servers` 同构数据。
#[derive(Debug, Clone)]
pub struct RuntimeMcpBinding {
    pub name: String,
    pub config: Value,
}

/// 技能/MCP 数据面 port（合并时由 lead 绑定 just-catalog；本分支用 fake/Empty）。
pub trait CatalogPort: Send + Sync {
    fn runtime_skill_bindings(&self, workspace_id: Option<&str>) -> Result<Vec<RuntimeSkillBinding>, String>;
    fn runtime_mcp_servers(&self, workspace_id: Option<&str>) -> Result<Vec<RuntimeMcpBinding>, String>;
}

/// 空目录（01 分支默认；不影响其它功能）。
#[derive(Default)]
pub struct EmptyCatalogPort;

impl CatalogPort for EmptyCatalogPort {
    fn runtime_skill_bindings(&self, _: Option<&str>) -> Result<Vec<RuntimeSkillBinding>, String> {
        Ok(Vec::new())
    }

    fn runtime_mcp_servers(&self, _: Option<&str>) -> Result<Vec<RuntimeMcpBinding>, String> {
        Ok(Vec::new())
    }
}

/// 会话数据 port（生产用 SessionOrchestrator；测试可 fake）。
pub trait RuntimeSessionPort: Send + Sync {
    fn conversation_exists(&self, conversation_id: &str) -> bool;
    fn workspace_id(&self, conversation_id: &str) -> Option<String>;
    /// 返回 (工作区根目录, 是否受信)。
    fn workspace_info(&self, conversation_id: &str) -> Option<(PathBuf, bool)>;
    fn transcript_path(&self, conversation_id: &str) -> String;
    fn cwd(&self, conversation_id: &str) -> String;
    fn model(&self, conversation_id: &str) -> Option<String>;
    fn permission_mode(&self, conversation_id: &str) -> String;
    fn emit_event(&self, conversation_id: &str, kind: SessionEventKind);
    fn current_turn_id(&self, conversation_id: &str) -> Option<String>;
    /// 会话当前是否有活动回合；子代理通知泵据此跳过运行中的父会话（让 wait_agent 优先消费）。
    fn is_turn_active(&self, _conversation_id: &str) -> bool {
        false
    }

    /// (is_subagent, depth)：子代理会话默认隐藏 subagent/timeline 工具。
    fn conversation_identity(&self, _conversation_id: &str) -> (bool, u32) {
        (false, 0)
    }
}

/// SessionOrchestrator 适配器。
#[derive(Clone)]
pub struct OrchestratorSessionPort {
    orchestrator: SessionOrchestrator,
}

impl OrchestratorSessionPort {
    pub fn new(orchestrator: SessionOrchestrator) -> Self {
        Self { orchestrator }
    }
}

impl RuntimeSessionPort for OrchestratorSessionPort {
    fn conversation_exists(&self, conversation_id: &str) -> bool {
        self.orchestrator.get_conversation(conversation_id).is_ok()
    }

    fn workspace_id(&self, conversation_id: &str) -> Option<String> {
        self.orchestrator
            .get_conversation(conversation_id)
            .ok()
            .and_then(|conversation| conversation.workspace_id)
    }

    fn workspace_info(&self, conversation_id: &str) -> Option<(PathBuf, bool)> {
        let workspace_id = self.workspace_id(conversation_id)?;
        let workspace = self.orchestrator.store().get_workspace(&workspace_id).ok()?;
        Some((PathBuf::from(workspace.path), workspace.trusted))
    }

    fn transcript_path(&self, conversation_id: &str) -> String {
        self.orchestrator
            .get_conversation(conversation_id)
            .ok()
            .and_then(|conversation| conversation.session_path)
            .unwrap_or_default()
    }

    fn cwd(&self, conversation_id: &str) -> String {
        self.workspace_info(conversation_id)
            .map(|(root, _)| root.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn model(&self, conversation_id: &str) -> Option<String> {
        self.orchestrator
            .get_conversation(conversation_id)
            .ok()
            .and_then(|conversation| conversation.model_ref)
    }

    fn permission_mode(&self, conversation_id: &str) -> String {
        match self.orchestrator.get_conversation(conversation_id).map(|conversation| conversation.permission)
        {
            Ok(PermissionPreset::ReadOnly) => "dontAsk",
            Ok(PermissionPreset::WorkspaceWrite) => "acceptEdits",
            Ok(PermissionPreset::FullAccess) => "bypassPermissions",
            Err(_) => "default",
        }
        .to_owned()
    }

    fn emit_event(&self, conversation_id: &str, kind: SessionEventKind) {
        let _ = self.orchestrator.emit_runtime_event(conversation_id, kind);
    }

    fn current_turn_id(&self, conversation_id: &str) -> Option<String> {
        self.orchestrator
            .snapshot(conversation_id)
            .ok()
            .and_then(|snapshot| snapshot.last_turn)
            .map(|turn| turn.turn_id.to_string())
    }

    fn is_turn_active(&self, conversation_id: &str) -> bool {
        self.orchestrator
            .snapshot(conversation_id)
            .map(|snapshot| {
                matches!(
                    snapshot.status,
                    ConversationStatus::Starting
                        | ConversationStatus::Running
                        | ConversationStatus::Stopping
                        | ConversationStatus::WaitingApproval
                )
            })
            .unwrap_or(false)
    }

    fn conversation_identity(&self, conversation_id: &str) -> (bool, u32) {
        let is_subagent = self
            .orchestrator
            .get_conversation(conversation_id)
            .map(|conversation| matches!(conversation.origin, ConversationOrigin::Subagent))
            .unwrap_or(false);
        let depth =
            self.orchestrator.store().get_subagent(conversation_id).map(|record| record.depth).unwrap_or(0);
        (is_subagent, depth)
    }
}

/// 对话级运行时上下文（由 03 子代理/04 时间线在合并时写入）。
#[derive(Debug, Clone)]
pub struct RuntimeConversationContext {
    pub depth: u32,
    pub is_subagent: bool,
    pub enabled: bool,
    pub max_depth: Option<u32>,
    pub workspace_id: Option<String>,
    pub guidance_timeline: Option<String>,
    pub guidance_subagent: Option<String>,
}

impl Default for RuntimeConversationContext {
    fn default() -> Self {
        Self {
            depth: 0,
            is_subagent: false,
            enabled: true,
            max_depth: None,
            workspace_id: None,
            guidance_timeline: None,
            guidance_subagent: None,
        }
    }
}

/// 工具开关（/runtime/config）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeToolToggles {
    pub subagent: bool,
    pub timeline: bool,
    pub list_agents: bool,
    pub send_message: bool,
    pub wait_agent: bool,
    pub interrupt_agent: bool,
}

impl RuntimeToolToggles {
    pub fn all_disabled() -> Self {
        Self {
            subagent: false,
            timeline: false,
            list_agents: false,
            send_message: false,
            wait_agent: false,
            interrupt_agent: false,
        }
    }
}

/// guidance（系统提示/隐藏上下文）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeGuidance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_planning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
}

/// /runtime/config 的 MCP 条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeMcpServer {
    pub name: String,
    pub config: Value,
}

/// /runtime/config 的技能命令条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSkillCommand {
    pub name: String,
    pub description: String,
    pub model_invocable: bool,
}

/// /runtime/config 响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub tools: RuntimeToolToggles,
    pub guidance: RuntimeGuidance,
    pub pending_context: Vec<String>,
    pub mcp_servers: Vec<RuntimeMcpServer>,
    pub skill_commands: Vec<RuntimeSkillCommand>,
    pub max_depth: u32,
    pub depth: u32,
    pub enabled: bool,
}

/// RuntimeHost 路由错误（HTTP 层映射状态码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeHostError {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl RuntimeHostError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self { code: code.into(), message: message.into(), status }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message, 400)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message, 404)
    }

    pub fn not_allowed(message: impl Into<String>) -> Self {
        Self::new("not_allowed", message, 403)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("unavailable", message, 503)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message, 500)
    }
}

/// 运行时宿主。
pub struct RuntimeHost {
    config: RuntimeHostConfig,
    session: Arc<dyn RuntimeSessionPort>,
    catalog: Arc<dyn CatalogPort>,
    store: Arc<dyn KeyValueStore>,
    hooks: Arc<HookRuntime>,
    ts_extensions: Arc<TsExtensionManager>,
    notifications: Arc<NotificationQueue>,
    tools: Mutex<ToolRegistry>,
    conversations: Mutex<HashMap<String, RuntimeConversationContext>>,
    pending_context: Mutex<HashMap<String, Vec<String>>>,
    bridge: Mutex<Option<BridgeEndpoint>>,
    pwsh7: Mutex<Option<PwshService>>,
    /// 合并 04 后由宿主注入：按会话生成 timeline:planning + 当前任务树状态 guidance。
    timeline_guidance_provider: Mutex<Option<TimelineGuidanceProvider>>,
}

impl RuntimeHost {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: RuntimeHostConfig,
        session: Arc<dyn RuntimeSessionPort>,
        catalog: Arc<dyn CatalogPort>,
        store: Arc<dyn KeyValueStore>,
        hooks: Arc<HookRuntime>,
        ts_extensions: Arc<TsExtensionManager>,
        notifications: Arc<NotificationQueue>,
    ) -> Self {
        Self {
            config,
            session,
            catalog,
            store,
            hooks,
            ts_extensions,
            notifications,
            tools: Mutex::new(ToolRegistry::new()),
            conversations: Mutex::new(HashMap::new()),
            pending_context: Mutex::new(HashMap::new()),
            bridge: Mutex::new(None),
            pwsh7: Mutex::new(None),
            timeline_guidance_provider: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &RuntimeHostConfig {
        &self.config
    }

    pub fn store(&self) -> &Arc<dyn KeyValueStore> {
        &self.store
    }

    pub fn hooks(&self) -> &Arc<HookRuntime> {
        &self.hooks
    }

    pub fn ts_extensions(&self) -> &Arc<TsExtensionManager> {
        &self.ts_extensions
    }

    pub fn notifications(&self) -> &Arc<NotificationQueue> {
        &self.notifications
    }

    pub fn set_bridge_endpoint(&self, url: impl Into<String>, token: impl Into<String>) {
        *self.bridge.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(BridgeEndpoint { url: url.into(), token: token.into() });
    }

    pub fn bridge_endpoint(&self) -> Option<BridgeEndpoint> {
        self.bridge.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// 挂接已验证的 PowerShell 7 服务（None 表示缺失）。
    pub fn set_pwsh7(&self, service: Option<PwshService>) {
        *self.pwsh7.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = service;
    }

    pub fn pwsh7_available(&self) -> bool {
        #[cfg(windows)]
        {
            self.pwsh7.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    pub fn set_conversation_context(&self, conversation_id: &str, context: RuntimeConversationContext) {
        self.conversations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(conversation_id.to_owned(), context);
    }

    pub fn conversation_context(&self, conversation_id: &str) -> RuntimeConversationContext {
        if let Some(context) = self
            .conversations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(conversation_id)
            .cloned()
        {
            return context;
        }
        let (is_subagent, depth) = self.session.conversation_identity(conversation_id);
        RuntimeConversationContext { is_subagent, depth, ..RuntimeConversationContext::default() }
    }

    pub fn register_tool(&self, name: impl Into<String>, handler: Arc<dyn RuntimeToolHandler>) {
        self.tools.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).register(name, handler);
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).names()
    }

    /// 合并 04：注入按会话生成 timeline guidance（planning + 当前任务树状态）的提供者。
    pub fn set_timeline_guidance_provider(&self, provider: TimelineGuidanceProvider) {
        *self.timeline_guidance_provider.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(provider);
    }

    /// 会话当前是否有活动回合（供子代理通知泵使用）。
    pub fn is_turn_active(&self, conversation_id: &str) -> bool {
        self.session.is_turn_active(conversation_id)
    }

    pub fn push_pending_context(&self, conversation_id: &str, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let mut pending = self.pending_context.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let list = pending.entry(conversation_id.to_owned()).or_default();
        if !list.iter().any(|existing| existing == text) {
            if list.len() >= 32 {
                list.remove(0);
            }
            list.push(text.to_owned());
        }
    }

    pub fn pending_context(&self, conversation_id: &str) -> Vec<String> {
        self.pending_context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(conversation_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn take_pending_context(&self, conversation_id: &str) -> Vec<String> {
        self.pending_context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(conversation_id)
            .unwrap_or_default()
    }

    pub fn push_notification(&self, conversation_id: &str, notification: RuntimeNotification) {
        self.notifications.push(conversation_id, notification);
    }

    pub fn conversation_exists(&self, conversation_id: &str) -> bool {
        self.session.conversation_exists(conversation_id)
    }

    fn workspace_id_for(
        &self,
        conversation_id: &str,
        context: &RuntimeConversationContext,
    ) -> Option<String> {
        context.workspace_id.clone().or_else(|| self.session.workspace_id(conversation_id))
    }

    fn ts_workspace_for(&self, conversation_id: &str) -> Option<TsWorkspace> {
        self.session.workspace_info(conversation_id).map(|(root, trusted)| TsWorkspace { root, trusted })
    }

    fn hook_workspace_for(&self, conversation_id: &str) -> Option<HookWorkspace> {
        self.session.workspace_info(conversation_id).map(|(root, trusted)| HookWorkspace { root, trusted })
    }

    fn toggles_for(&self, conversation_id: &str) -> (RuntimeToolToggles, u32, u32, bool) {
        let context = self.conversation_context(conversation_id);
        let max_depth = context.max_depth.unwrap_or(self.config.subagent_max_depth);
        let depth = context.depth;
        let enabled = context.enabled;
        let can_subagent = enabled && self.config.subagents_enabled && depth < max_depth;
        let timeline = enabled && self.config.timeline_enabled && !context.is_subagent;
        (
            RuntimeToolToggles {
                subagent: can_subagent,
                timeline,
                list_agents: can_subagent,
                send_message: can_subagent,
                wait_agent: can_subagent,
                interrupt_agent: can_subagent,
            },
            max_depth,
            depth,
            enabled,
        )
    }

    /// 读取 /runtime/config；`consume_pending_context` 为 true 时取走并清空 pending_context。
    pub fn runtime_config(
        &self,
        conversation_id: &str,
        consume_pending_context: bool,
    ) -> Result<RuntimeConfig, RuntimeHostError> {
        if !self.conversation_exists(conversation_id) {
            return Err(RuntimeHostError::not_found(format!("会话不存在：{conversation_id}")));
        }
        let context = self.conversation_context(conversation_id);
        let (tools, max_depth, depth, enabled) = self.toggles_for(conversation_id);
        let workspace_id = self.workspace_id_for(conversation_id, &context);
        let skills = self
            .catalog
            .runtime_skill_bindings(workspace_id.as_deref())
            .map_err(RuntimeHostError::unavailable)?;
        let mcp = self
            .catalog
            .runtime_mcp_servers(workspace_id.as_deref())
            .map_err(RuntimeHostError::unavailable)?;
        let pending_context = if consume_pending_context {
            self.take_pending_context(conversation_id)
        } else {
            self.pending_context(conversation_id)
        };
        let provider_guidance = if tools.timeline {
            self.timeline_guidance_provider
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .and_then(|provider| provider(conversation_id))
        } else {
            None
        };
        let guidance = RuntimeGuidance {
            timeline_planning: if tools.timeline {
                Some(
                    context.guidance_timeline.or(provider_guidance).unwrap_or_else(|| {
                        "使用 timeline_tree/timeline_tasks/timeline_pull/timeline_read/timeline_reply 工具维护当前任务树、进度与时间脉络；先建立任务树，再在推进中更新状态与 note。"
                            .to_owned()
                    }),
                )
            } else {
                None
            },
            subagent: if tools.subagent {
                Some(context.guidance_subagent.unwrap_or_else(|| {
                    "需要并行处理独立任务时，使用 subagent 工具派生后台子代理；用 list_agents/wait_agent/send_message/interrupt_agent 管理，完成后结果会自动通知。"
                        .to_owned()
                }))
            } else {
                None
            },
        };
        Ok(RuntimeConfig {
            tools,
            guidance,
            pending_context,
            mcp_servers: mcp
                .into_iter()
                .map(|binding| RuntimeMcpServer { name: binding.name, config: binding.config })
                .collect(),
            skill_commands: skills
                .iter()
                .map(|binding| RuntimeSkillCommand {
                    name: binding.name.clone(),
                    description: binding.description.clone(),
                    model_invocable: binding.model_invocable,
                })
                .collect(),
            max_depth,
            depth,
            enabled,
        })
    }

    /// 解析 /runtime/event 并执行 hooks（含 UserPromptSubmit 的技能展开与 pending_context）。
    pub fn handle_event(
        &self,
        conversation_id: &str,
        event_name: &str,
        payload: &Value,
        turn_id: Option<&str>,
    ) -> Result<HookDecision, RuntimeHostError> {
        if !self.conversation_exists(conversation_id) {
            return Err(RuntimeHostError::not_found(format!("会话不存在：{conversation_id}")));
        }
        let Some(event) = HookEvent::from_codex_name(event_name) else {
            return Err(RuntimeHostError::invalid_input(format!("未知 Hook 事件：{event_name}")));
        };
        let payload_obj = match payload {
            Value::Object(map) => map.clone(),
            Value::Null => Map::new(),
            _ => return Err(RuntimeHostError::invalid_input("payload 必须是对象")),
        };
        let mut invocation = HookInvocation::new(
            event,
            conversation_id,
            self.session.transcript_path(conversation_id),
            self.session.cwd(conversation_id),
        );
        invocation.model = self.session.model(conversation_id);
        invocation.turn_id =
            turn_id.map(str::to_owned).or_else(|| self.session.current_turn_id(conversation_id));
        invocation.permission_mode = Some(self.session.permission_mode(conversation_id));
        invocation.extra = payload_obj.clone();
        let workspace = self.hook_workspace_for(conversation_id);
        let mut decision = self.hooks.dispatch(event, &invocation, workspace.as_ref());
        // PostToolUse 的 additionalContext 由 just-runtime 扩展直接追加到工具结果 content；
        // 宿主不再同时塞入 pending_context，避免模型在下一轮 before_agent_start 又收到一遍。
        if event != HookEvent::PostToolUse {
            if let Some(context) = decision.additional_context.clone() {
                self.push_pending_context(conversation_id, &context);
            }
        }
        if event == HookEvent::UserPromptSubmit {
            let prompt = payload_obj.get("prompt").and_then(Value::as_str).unwrap_or("");
            let blocked = decision.block == Some(true) || decision.continue_ == Some(false);
            if blocked {
                decision.action = Some("handled".to_owned());
                if decision.reason.is_none() {
                    decision.reason = Some(
                        decision.system_message.clone().unwrap_or_else(|| "Hook 阻止了该提示词".to_owned()),
                    );
                }
            } else if prompt.is_empty() {
                decision.action = Some("continue".to_owned());
            } else {
                let context = self.conversation_context(conversation_id);
                let workspace_id = self.workspace_id_for(conversation_id, &context);
                let bindings = self
                    .catalog
                    .runtime_skill_bindings(workspace_id.as_deref())
                    .map_err(RuntimeHostError::unavailable)?;
                let expanded = expand_skill_commands(prompt, &bindings);
                if expanded != prompt {
                    decision.action = Some("transform".to_owned());
                    decision.text = Some(expanded);
                } else {
                    decision.action = Some("continue".to_owned());
                }
            }
        }
        if event == HookEvent::PreCompact && decision.block == Some(true) {
            decision.cancel = Some(true);
        }
        if matches!(event, HookEvent::Stop | HookEvent::SubagentStop)
            && payload_obj.get("stop_hook_active").and_then(Value::as_bool) == Some(true)
        {
            // stop_hook_active 防止 Hook 无限续跑：已处于 Hook 触发的续跑时不再阻断/继续。
            decision.block = None;
            decision.continue_ = None;
            decision.cancel = None;
            decision.reason = None;
        }
        if event == HookEvent::SessionEnd {
            self.hooks.cancel_session(conversation_id);
        }
        Ok(decision)
    }

    /// 解析 /runtime/tool 并路由到已注册处理器。
    pub fn handle_tool(
        &self,
        conversation_id: &str,
        tool_call_id: &str,
        tool: &str,
        params: &Value,
        stop: Arc<AtomicBool>,
    ) -> Result<Value, RuntimeToolError> {
        if !self.conversation_exists(conversation_id) {
            return Err(RuntimeToolError::not_found(format!("会话不存在：{conversation_id}")));
        }
        let (toggles, _, _, _) = self.toggles_for(conversation_id);
        let allowed = match tool {
            "subagent" => toggles.subagent,
            "list_agents" => toggles.list_agents,
            "send_message" => toggles.send_message,
            "wait_agent" => toggles.wait_agent,
            "interrupt_agent" => toggles.interrupt_agent,
            "timeline_tree" | "timeline_tasks" | "timeline_pull" | "timeline_read" | "timeline_reply" => {
                toggles.timeline
            }
            _ => true,
        };
        if !allowed {
            return Err(RuntimeToolError::not_allowed(format!(
                "工具 {tool} 在当前会话不可用（已禁用、处于子代理或深度达到上限）"
            )));
        }
        let registry = self.tools.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(handler) = registry.get(tool).cloned() else {
            return Err(RuntimeToolError::not_found(format!("工具未注册：{tool}")));
        };
        drop(registry);
        handler.handle(
            &RuntimeToolContext {
                conversation_id: conversation_id.to_owned(),
                tool_call_id: tool_call_id.to_owned(),
                stop,
            },
            params,
        )
    }

    /// 读取 /runtime/poll（长轮询 ≤25s、stop-aware）。
    pub fn poll_notifications(
        &self,
        conversation_id: &str,
        wait_ms: u64,
        stop: &Arc<AtomicBool>,
    ) -> Result<Vec<RuntimeNotification>, RuntimeHostError> {
        if !self.conversation_exists(conversation_id) {
            return Err(RuntimeHostError::not_found(format!("会话不存在：{conversation_id}")));
        }
        Ok(self.notifications.poll(conversation_id, wait_ms, stop))
    }

    /// HTTP 桥路由分发（认证、会话校验与 HTTP 编解码在 RuntimeServer）。
    pub fn handle_route(
        &self,
        path: &str,
        conversation_id: &str,
        body: &Value,
        stop: &Arc<AtomicBool>,
    ) -> Result<Value, RuntimeHostError> {
        match path {
            "/runtime/config" => {
                let consume = body
                    .get("consume_pending_context")
                    .or_else(|| body.get("drain_pending_context"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let config = self.runtime_config(conversation_id, consume)?;
                serde_json::to_value(config).map_err(|error| RuntimeHostError::internal(error.to_string()))
            }
            "/runtime/event" => {
                let event = body
                    .get("event")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RuntimeHostError::invalid_input("缺少 event"))?;
                let payload = body.get("payload").cloned().unwrap_or(Value::Null);
                let turn_id = body.get("turn_id").and_then(|value| {
                    value.as_str().map(str::to_owned).or_else(|| value.as_u64().map(|v| v.to_string()))
                });
                let decision = self.handle_event(conversation_id, event, &payload, turn_id.as_deref())?;
                serde_json::to_value(decision).map_err(|error| RuntimeHostError::internal(error.to_string()))
            }
            "/runtime/tool" => {
                let tool = body
                    .get("tool")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| RuntimeHostError::invalid_input("缺少 tool"))?;
                let tool_call_id = body.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                let params = body.get("params").cloned().unwrap_or(Value::Null);
                self.handle_tool(conversation_id, tool_call_id, tool, &params, Arc::clone(stop))
                    .map_err(|error| RuntimeHostError::new(error.code, error.message, 400))
            }
            "/runtime/poll" => {
                let wait_ms = body.get("wait_ms").and_then(Value::as_u64).unwrap_or(0).min(25_000);
                let notifications = self.poll_notifications(conversation_id, wait_ms, stop)?;
                Ok(json!({ "notifications": notifications }))
            }
            _ => Err(RuntimeHostError::not_found("未知的运行时桥端点")),
        }
    }

    /// PermissionRequest hooks 评估（由编排器在 Ask 前调用；可同步阻塞等待 hook）。
    pub fn evaluate_permission_request(&self, context: &PermissionRequestContext) -> PermissionHookDecision {
        let conversation_id = context.conversation_id.as_str();
        if !self.conversation_exists(conversation_id) {
            return PermissionHookDecision::Undecided;
        }
        let mut invocation = HookInvocation::new(
            HookEvent::PermissionRequest,
            conversation_id,
            self.session.transcript_path(conversation_id),
            self.session.cwd(conversation_id),
        );
        invocation.model = self.session.model(conversation_id);
        invocation.permission_mode = Some(self.session.permission_mode(conversation_id));
        invocation.extra.insert("tool_name".to_owned(), Value::String(context.tool_name.clone()));
        invocation.extra.insert("tool_input".to_owned(), context.tool_input.clone());
        if let Some(call_id) = &context.tool_call_id {
            invocation.extra.insert("tool_use_id".to_owned(), Value::String(call_id.clone()));
        }
        let workspace = self.hook_workspace_for(conversation_id);
        let decision = self.hooks.dispatch(HookEvent::PermissionRequest, &invocation, workspace.as_ref());
        if let Some(additional) = decision.additional_context.clone() {
            self.push_pending_context(conversation_id, &additional);
        }
        if decision.permission_behavior.as_deref() == Some("deny") || decision.block == Some(true) {
            return PermissionHookDecision::Deny { message: decision.permission_message.or(decision.reason) };
        }
        if decision.permission_behavior.as_deref() == Some("allow") {
            return PermissionHookDecision::Allow;
        }
        PermissionHookDecision::Undecided
    }

    /// 创建供编排器注入的 PermissionRequest hooks 适配器（弱引用，避免 Arc 环）。
    pub fn permission_hooks(self: &Arc<Self>) -> Arc<dyn PermissionRequestHooks> {
        Arc::new(RuntimePermissionHookAdapter { host: Arc::downgrade(self) })
    }

    /// 子代理启动前同步 hooks（03 合并时适配 SubagentLifecycleHooks）。
    pub fn subagent_start(&self, context: &SubagentHookContext) -> HookDecision {
        self.hooks.subagent_start(context)
    }

    /// 子代理结束前同步 hooks（block/exit2 可要求继续该子代理）。
    pub fn subagent_stop(&self, context: &SubagentHookContext) -> HookDecision {
        self.hooks.subagent_stop(context)
    }

    /// 当前工作区的 Hook 管理视图。
    pub fn hook_catalog(&self, workspace: Option<&HookWorkspace>) -> HookCatalog {
        self.hooks.catalog(workspace)
    }

    fn base_extension_path(&self) -> Result<PathBuf, String> {
        let path = &self.config.runtime_extension;
        if path.as_os_str().is_empty() || !path.is_file() {
            return Err(format!("just-runtime pi 扩展不存在或为空：{}", path.display()));
        }
        Ok(just_hooks::normalize_absolute_path(path))
    }

    /// DSH 技能展开（纯函数；供测试与 handle_event 使用）。
    pub fn expand_skill_commands(&self, text: &str, bindings: &[RuntimeSkillBinding]) -> String {
        expand_skill_commands(text, bindings)
    }
}

/// PermissionRequestHooks 弱引用适配器。
struct RuntimePermissionHookAdapter {
    host: Weak<RuntimeHost>,
}

impl PermissionRequestHooks for RuntimePermissionHookAdapter {
    fn evaluate(&self, context: &PermissionRequestContext) -> PermissionHookDecision {
        match self.host.upgrade() {
            Some(host) => host.evaluate_permission_request(context),
            None => PermissionHookDecision::Undecided,
        }
    }
}

impl SessionRuntimeProvider for RuntimeHost {
    fn base_options(&self, conversation_id: &str) -> Result<ConversationRuntimeOptions, String> {
        if !self.session.conversation_exists(conversation_id) {
            return Err(format!("会话不存在：{conversation_id}"));
        }
        let endpoint = self.bridge_endpoint().ok_or_else(|| "运行时桥尚未启动".to_owned())?;
        let context = self.conversation_context(conversation_id);
        let workspace_id = self.workspace_id_for(conversation_id, &context);
        let skills = self.catalog.runtime_skill_bindings(workspace_id.as_deref())?;
        let _mcp = self.catalog.runtime_mcp_servers(workspace_id.as_deref())?;
        let mut options = ConversationRuntimeOptions::default();
        options.extensions.push(self.base_extension_path()?);
        options
            .extensions
            .extend(self.ts_extensions.loadable_paths(self.ts_workspace_for(conversation_id).as_ref()));
        options.env.push(("JUST_RUNTIME_URL".to_owned(), endpoint.url));
        options.env.push(("JUST_RUNTIME_TOKEN".to_owned(), endpoint.token));
        options.env.push(("JUST_RUNTIME_CONVERSATION_ID".to_owned(), conversation_id.to_owned()));
        options.env.push(("JUST_RUNTIME_TIMEOUT_MS".to_owned(), self.config.runtime_timeout_ms.to_string()));
        let mut extra_args = vec!["--no-extensions".to_owned(), "--no-skills".to_owned()];
        for skill in &skills {
            let path = if skill.entry_path.is_absolute() {
                skill.entry_path.clone()
            } else {
                std::path::absolute(&skill.entry_path).unwrap_or_else(|_| skill.entry_path.clone())
            };
            extra_args.push("--skill".to_owned());
            extra_args.push(path.to_string_lossy().into_owned());
        }
        extra_args.push("--no-mcp".to_owned());
        #[cfg(windows)]
        {
            let pwsh = self.pwsh7.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
            if let Some(service) = pwsh {
                if let Some(dir) = service.path().parent() {
                    let old_path = std::env::var_os("PATH").unwrap_or_default();
                    let prefix = dir.to_string_lossy();
                    let full = if old_path.is_empty() {
                        prefix.into_owned()
                    } else {
                        format!("{prefix};{}", old_path.to_string_lossy())
                    };
                    options.env.push(("PATH".to_owned(), full));
                }
                extra_args.push("--tools".to_owned());
                extra_args.push("+powershell,-bash".to_owned());
            }
        }
        options.extra_args = extra_args;
        Ok(options)
    }

    fn on_conversation_closed(&self, conversation_id: &str) {
        self.hooks.cancel_session(conversation_id);
        self.pending_context.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(conversation_id);
        self.conversations.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(conversation_id);
    }

    fn preflight_send(&self, _conversation_id: &str) -> Result<(), String> {
        #[cfg(windows)]
        {
            if !self.pwsh7_available() {
                return Err(
                    "未找到 PowerShell 7。Windows 上模型命令工具必须使用 PowerShell 7，已阻止发送；请打开 设置→环境 配置 pwsh7.exe 路径（不会回退到 Windows PowerShell 5.1 或 Git Bash）。"
                        .to_owned(),
                );
            }
        }
        Ok(())
    }
}

/// DSH 技能展开：任意空白/行首后的 `/skill-name` 命中 user_invocable 技能时注入
/// `<skill_content name="...">全文</skill_content>`；多次出现去重保序，未知保持普通文本。
pub fn expand_skill_commands(text: &str, bindings: &[RuntimeSkillBinding]) -> String {
    let lookup: HashMap<&str, &RuntimeSkillBinding> = bindings
        .iter()
        .filter(|binding| binding.user_invocable)
        .map(|binding| (binding.name.as_str(), binding))
        .collect();
    if lookup.is_empty() {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut seen: HashSet<String> = HashSet::new();
    let mut index = 0usize;
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap_or_default();
        let at_start_or_after_whitespace =
            index == 0 || text[..index].chars().next_back().is_some_and(char::is_whitespace);
        if ch == '/' && at_start_or_after_whitespace {
            let mut end = index + 1;
            while end < text.len() {
                let next = text[end..].chars().next().unwrap_or_default();
                if next.is_ascii_alphanumeric() || next == '_' || next == '-' {
                    end += next.len_utf8();
                } else {
                    break;
                }
            }
            let name = &text[index + 1..end];
            if let Some(binding) = lookup.get(name) {
                if seen.contains(name) {
                    // 去重：后续同技能命令不再重复注入全文。
                    index = end;
                    continue;
                }
                if let Ok(content) = std::fs::read_to_string(&binding.entry_path) {
                    seen.insert(name.to_owned());
                    output.push_str("<skill_content name=\"");
                    output.push_str(name);
                    output.push_str("\">\n");
                    output.push_str(content.trim_end_matches(['\r', '\n']));
                    output.push_str("\n</skill_content>");
                    index = end;
                    continue;
                }
            }
        }
        output.push(ch);
        index += ch.len_utf8();
    }
    output
}
