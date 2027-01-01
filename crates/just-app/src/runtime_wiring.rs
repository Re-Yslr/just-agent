//! 运行时装配：构建 just-runtime Host/回环桥，注入 SessionRuntimeProvider 与审批 hooks，
//! 以及 Hook/TS 管理视图和环境页所需的真实数据读取。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

use just_catalog::Catalog;
use just_contracts::{ConversationOrigin, PermissionPreset, SendMode, Workspace};
use just_hooks::{HookCommandRequest, HookCommandResult, HookCommandRunner};
use just_kernel::{KernelToolBackend, ToolSpec};
use just_platform_win::{DiscoveryOutcome, PwshService, discover_pwsh7};
use just_runtime::{
    CatalogPort, HookCatalog, HookRuntime, HookWorkspace, NotificationQueue, OrchestratorHookEventSink,
    OrchestratorSessionPort, RuntimeHost, RuntimeHostConfig, RuntimeMcpBinding, RuntimeServer,
    RuntimeSkillBinding, RuntimeToolContext, RuntimeToolError, RuntimeToolHandler, SqliteKeyValueStore,
    TsExtensionCatalog, TsExtensionManager, TsWorkspace,
};
use just_session::SessionOrchestrator;
use just_subagents::{
    SubagentHookContext, SubagentHookOutcome, SubagentLifecycleHooks, SubagentManager, SubagentToolContext,
    handle_subagent_tool,
};
use just_workbench::task_timeline::{
    ActivityInput, GUIDANCE_PLANNING, GUIDANCE_TOOL_TASK_PROMPT, SummaryInput, SummaryModelRunner,
    TaskTimelineService, TimelineToolContext, TranscriptProvider, handle_timeline_tool,
};
use serde_json::{Value, json};

/// 应用持有的运行时装配（必须保持 server 存活；Drop 时停止桥线程）。
pub struct RuntimeWiring {
    pub host: Arc<RuntimeHost>,
    /// 回环 HTTP 桥；必须与 Host 同寿命，Drop 时停止桥线程与长轮询。
    pub server: RuntimeServer,
    /// 03 子代理管理器：由 Host 工具、HookRuntime 与后台线程共享同一实例。
    pub manager: SubagentManager,
}

impl RuntimeWiring {
    /// 构建 Host、启动回环桥并注入编排器（provider + PermissionRequest hooks + 03/04 工具与钩子）。
    pub fn build(
        orchestrator: &SessionOrchestrator,
        data_dir: &Path,
        plugins_dir: &Path,
        catalog: Catalog,
        timeline: Arc<TaskTimelineService>,
    ) -> Result<Self, String> {
        let store = orchestrator.store().clone();
        let kv = Arc::new(SqliteKeyValueStore::new(store.clone()));
        let notifications = Arc::new(NotificationQueue::new());
        let sink = Arc::new(OrchestratorHookEventSink::new(orchestrator.clone()));
        // runner 动态读取编排器当前的 PowerShell 7 服务：启动探测/保存设置后无需重建 HookRuntime。
        let runner: Arc<dyn HookCommandRunner> =
            Arc::new(OrchestratorPwshRunner { orchestrator: orchestrator.clone() });
        let hooks = Arc::new(HookRuntime::new(runner, kv.clone(), data_dir, sink, notifications.clone()));
        let ts_extensions = Arc::new(TsExtensionManager::new(kv.clone(), plugins_dir));
        let catalog_port = Arc::new(AppCatalogPort { catalog });
        // 原生内核不使用 pi 运行时扩展；若打包环境没有旧扩展文件，创建一个空占位文件，
        // 满足 RuntimeHost 的路径校验，同时避免把“缺少旧 pi 扩展”误报成发送失败。
        let extension = match resolve_runtime_extension() {
            Some(path) => path,
            None if orchestrator.is_native_kernel() => {
                let placeholder = data_dir.join("native-kernel-runtime-extension.js");
                if !placeholder.is_file() {
                    fs::create_dir_all(data_dir)
                        .map_err(|error| format!("创建运行时占位目录失败：{error}"))?;
                    fs::write(&placeholder, "// Native kernel does not load pi runtime extensions.\n")
                        .map_err(|error| format!("创建原生内核运行时占位文件失败：{error}"))?;
                }
                placeholder
            }
            None => data_dir.join("native-kernel"),
        };
        let settings = orchestrator.settings();
        let subagents_enabled = settings.subagents_enabled().unwrap_or(true);
        let subagent_max_depth = u32::from(settings.subagents_max_depth().unwrap_or(1));
        let config = RuntimeHostConfig::new(data_dir, extension)
            .with_plugins_dir(plugins_dir)
            .with_subagent_settings(subagents_enabled, subagent_max_depth)
            .with_timeline_enabled(true);
        let subagent_hooks = Arc::new(RuntimeSubagentHooks::new(orchestrator.clone()));
        let manager = SubagentManager::new(orchestrator.clone(), subagent_hooks.clone());
        let host = Arc::new(RuntimeHost::new(
            config,
            Arc::new(OrchestratorSessionPort::new(orchestrator.clone())),
            catalog_port,
            kv,
            hooks,
            ts_extensions,
            notifications,
        ));
        let server =
            RuntimeServer::spawn(host.clone()).map_err(|error| format!("启动运行时回环桥失败：{error}"))?;
        // 原生内核直接挂接同一批子代理/时间线能力与声明式 Hooks（不经过回环桥）。
        let kernel_backend: Arc<dyn KernelToolBackend> = Arc::new(KernelToolBridge {
            manager: manager.clone(),
            timeline: Arc::clone(&timeline),
            orchestrator: orchestrator.clone(),
            host: host.clone(),
        });
        orchestrator.set_kernel_tool_backend(kernel_backend);
        subagent_hooks.attach(&host);
        register_integrated_tools(&host, &manager, &timeline, orchestrator);
        let guidance_timeline = Arc::clone(&timeline);
        host.set_timeline_guidance_provider(Arc::new(move |conversation_id: &str| {
            let state =
                just_workbench::task_timeline::guidance_state_for(&guidance_timeline, conversation_id)
                    .unwrap_or_default();
            let mut text = format!("{GUIDANCE_PLANNING}\n\n{GUIDANCE_TOOL_TASK_PROMPT}");
            if !state.trim().is_empty() {
                text.push_str("\n\n");
                text.push_str(&state);
            }
            Some(text)
        }));
        if let Some(service) = orchestrator.pwsh7() {
            host.set_pwsh7(Some(service));
        }
        orchestrator.set_runtime_provider(host.clone());
        orchestrator.set_permission_request_hooks(host.permission_hooks());
        spawn_native_subagent_notification_pump(orchestrator.clone(), manager.clone());
        spawn_timeline_report_scheduler(orchestrator.clone(), Arc::downgrade(&timeline));
        Ok(Self { host, server, manager })
    }

    pub fn host(&self) -> &Arc<RuntimeHost> {
        &self.host
    }
}

/// 动态 Hook runner：每次执行时读取编排器当前已验证的 PowerShell 7 服务；
/// 缺失时返回错误（由 HookRuntime 按 onFailure 默认 fail-open 处理，不静默回退 5.1）。
struct OrchestratorPwshRunner {
    orchestrator: SessionOrchestrator,
}

impl HookCommandRunner for OrchestratorPwshRunner {
    fn run(&self, request: &HookCommandRequest) -> Result<HookCommandResult, String> {
        let Some(service) = self.orchestrator.pwsh7() else {
            return Err("未找到 PowerShell 7，Hook 无法执行（默认 fail-open）".to_owned());
        };
        just_hooks::Pwsh7HookRunner::new(service).run(request)
    }
}

/// 01 HookRuntime ↔ 03 SubagentLifecycleHooks 适配器。
struct RuntimeSubagentHooks {
    orchestrator: SessionOrchestrator,
    host: OnceLock<Weak<RuntimeHost>>,
}

impl RuntimeSubagentHooks {
    fn new(orchestrator: SessionOrchestrator) -> Self {
        Self { orchestrator, host: OnceLock::new() }
    }

    fn attach(&self, host: &Arc<RuntimeHost>) {
        let _ = self.host.set(Arc::downgrade(host));
    }

    fn host(&self) -> Option<Arc<RuntimeHost>> {
        self.host.get().and_then(Weak::upgrade)
    }

    fn runtime_context(&self, context: &SubagentHookContext) -> just_runtime::SubagentHookContext {
        let parent = self.orchestrator.get_conversation(&context.parent_conversation_id).ok();
        let workspace = parent
            .as_ref()
            .and_then(|parent| parent.workspace_id.as_deref())
            .and_then(|id| self.orchestrator.store().get_workspace(id).ok())
            .map(|workspace| HookWorkspace {
                root: PathBuf::from(workspace.path),
                trusted: workspace.trusted,
            });
        let cwd = workspace
            .as_ref()
            .map(|workspace| workspace.root.to_string_lossy().into_owned())
            .unwrap_or_default();
        let permission_mode = parent.as_ref().map(|parent| match parent.permission {
            PermissionPreset::ReadOnly => "dontAsk",
            PermissionPreset::WorkspaceWrite => "acceptEdits",
            PermissionPreset::FullAccess => "bypassPermissions",
        });
        just_runtime::SubagentHookContext {
            parent_session_id: context.parent_conversation_id.clone(),
            parent_transcript_path: parent
                .as_ref()
                .and_then(|parent| parent.session_path.clone())
                .unwrap_or_default(),
            agent_id: context.agent_id.clone(),
            agent_transcript_path: context.agent_transcript_path.clone().unwrap_or_default(),
            cwd,
            model: parent.as_ref().and_then(|parent| parent.model_ref.clone()),
            permission_mode: permission_mode.map(str::to_owned),
            workspace,
            stop_hook_active: context.stop_hook_active,
            last_assistant_message: context.last_assistant_message.clone(),
        }
    }
}

impl SubagentLifecycleHooks for RuntimeSubagentHooks {
    fn on_start(&self, context: &SubagentHookContext) -> SubagentHookOutcome {
        let Some(host) = self.host() else {
            return SubagentHookOutcome::default();
        };
        let decision = host.subagent_start(&self.runtime_context(context));
        SubagentHookOutcome {
            additional_context: decision.additional_context.into_iter().collect(),
            ..SubagentHookOutcome::default()
        }
    }

    fn on_stop(&self, context: &SubagentHookContext) -> SubagentHookOutcome {
        if context.stop_hook_active {
            return SubagentHookOutcome::default();
        }
        let Some(host) = self.host() else {
            return SubagentHookOutcome::default();
        };
        let decision = host.subagent_stop(&self.runtime_context(context));
        let additional_context: Vec<String> = decision.additional_context.into_iter().collect();
        if decision.continue_ == Some(false) {
            return SubagentHookOutcome { additional_context, stop: true, ..SubagentHookOutcome::default() };
        }
        if decision.block == Some(true) {
            return SubagentHookOutcome {
                additional_context,
                block: true,
                reason: decision.reason,
                stop: false,
            };
        }
        SubagentHookOutcome { additional_context, ..SubagentHookOutcome::default() }
    }

    // PermissionRequest 由 01 在进入 Pending 前统一执行（含子代理）；这里保持默认 Undecided，
    // 子代理 Pending 时由 03 的审批门自动拒绝，避免同一 Hook 被执行两次。
}

fn map_subagent_error(error: just_subagents::SubagentToolError) -> RuntimeToolError {
    RuntimeToolError::new(error.code(), error.message())
}

/// 原生内核的工具后端：直接复用子代理管理器与任务时间线服务（与旧运行时桥同一实现）。
struct KernelToolBridge {
    manager: SubagentManager,
    timeline: Arc<TaskTimelineService>,
    orchestrator: SessionOrchestrator,
    host: Arc<RuntimeHost>,
}

impl KernelToolBackend for KernelToolBridge {
    fn has_task(&self) -> bool {
        true
    }

    fn has_todowrite(&self) -> bool {
        true
    }

    fn task(
        &self,
        conversation_id: &str,
        description: &str,
        prompt: &str,
        subagent_type: Option<&str>,
    ) -> Result<String, String> {
        if let Some(kind) = subagent_type.map(str::trim).filter(|kind| !kind.is_empty()) {
            if !matches!(kind, "general" | "default") {
                return Err(format!(
                    "Just Agent 目前只提供通用子代理（subagent_type=general 或省略），不支持「{kind}」"
                ));
            }
        }
        let result = handle_subagent_tool(
            &self.manager,
            &SubagentToolContext::new(conversation_id.to_owned()),
            "subagent",
            &json!({"description": description, "prompt": prompt}),
        )
        .map_err(|error| format!("{}：{}", error.code(), error.message()))?;
        Ok(result.to_string())
    }

    fn todowrite(&self, conversation_id: &str, todos: &Value) -> Result<String, String> {
        let items = todos.as_array().ok_or_else(|| "todos 必须是数组".to_owned())?;
        let mut managed: Vec<(String, String, &'static str, String)> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let content = item
                .get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|content| !content.is_empty())
                .ok_or_else(|| format!("todos[{index}].content 不能为空"))?;
            let status = match item.get("status").and_then(Value::as_str).unwrap_or("") {
                "pending" => "pending",
                "in_progress" => "active",
                "completed" => "done",
                "cancelled" => "retired",
                other => {
                    return Err(format!(
                        "todos[{index}].status 无效：{other}（只能是 pending/in_progress/completed/cancelled）"
                    ));
                }
            };
            let priority = item.get("priority").and_then(Value::as_str).unwrap_or("");
            let note = if priority.is_empty() { String::new() } else { format!("priority: {priority}") };
            let title: String = content.chars().take(120).collect();
            managed.push((format!("todo-{}", index + 1), title, status, note));
        }
        let is_subagent = self
            .orchestrator
            .get_conversation(conversation_id)
            .map(|conversation| matches!(conversation.origin, ConversationOrigin::Subagent))
            .unwrap_or(false);
        let context = TimelineToolContext { conversation_id: conversation_id.to_owned(), is_subagent };
        let view = self.timeline.view(conversation_id).map_err(|error| error.message().to_owned())?;
        let existing_todo_ids: Vec<String> = view
            .active_tree_id
            .as_deref()
            .and_then(|tree_id| view.trees.iter().find(|tree| tree.id == tree_id))
            .map(|tree| {
                tree.tasks.iter().map(|task| task.id.clone()).filter(|id| id.starts_with("todo-")).collect()
            })
            .unwrap_or_default();
        if view.active_tree_id.is_none() {
            if managed.is_empty() {
                return Ok("待办列表已清空（当前没有任务树）".to_owned());
            }
            handle_timeline_tool(
                &self.timeline,
                &context,
                "timeline_tree",
                &json!({"action": "start", "title": "待办", "description": "由 todowrite 维护的扁平待办"}),
            )
            .map_err(|error| format!("{}：{}", error.code, error.message))?;
        }
        let desired_ids: Vec<String> = managed.iter().map(|(id, _, _, _)| id.clone()).collect();
        let mut tasks: Vec<Value> = managed
            .iter()
            .map(|(id, title, status, note)| {
                let mut task = json!({"id": id, "title": title, "status": status});
                if !note.is_empty() {
                    task["note"] = json!(note);
                }
                task
            })
            .collect();
        for stale in existing_todo_ids.iter().filter(|id| !desired_ids.contains(id)) {
            tasks.push(json!({"id": stale, "status": "retired"}));
        }
        if tasks.is_empty() {
            return Ok("待办列表为空".to_owned());
        }
        let result =
            handle_timeline_tool(&self.timeline, &context, "timeline_tasks", &json!({"tasks": tasks}))
                .map_err(|error| format!("{}：{}", error.code, error.message))?;
        Ok(format!("已同步 {} 项待办：{}", managed.len(), result))
    }

    fn extra_tools(&self) -> Vec<ToolSpec> {
        just_kernel::tools::just_tool_specs()
    }

    fn call_extra(&self, conversation_id: &str, name: &str, input: &Value) -> Option<Result<String, String>> {
        match name {
            "list_agents" | "send_message" | "wait_agent" | "interrupt_agent" => Some(
                handle_subagent_tool(
                    &self.manager,
                    &SubagentToolContext::new(conversation_id.to_owned()),
                    name,
                    input,
                )
                .map(|value| value.to_string())
                .map_err(|error| format!("{}：{}", error.code(), error.message())),
            ),
            "timeline_tree" | "timeline_tasks" | "timeline_pull" | "timeline_read" | "timeline_reply" => {
                let is_subagent = self
                    .orchestrator
                    .get_conversation(conversation_id)
                    .map(|conversation| matches!(conversation.origin, ConversationOrigin::Subagent))
                    .unwrap_or(false);
                let context =
                    TimelineToolContext { conversation_id: conversation_id.to_owned(), is_subagent };
                Some(
                    handle_timeline_tool(&self.timeline, &context, name, input)
                        .map(|value| value.to_string())
                        .map_err(|error| format!("{}：{}", error.code, error.message)),
                )
            }
            _ => None,
        }
    }

    fn pre_tool_use(
        &self,
        conversation_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        input: &Value,
    ) -> Result<Option<Value>, String> {
        let payload = json!({
            "tool_name": tool_name,
            "tool_use_id": tool_call_id,
            "tool_input": input
        });
        match self.host.handle_event(conversation_id, "PreToolUse", &payload, None) {
            Ok(decision) => {
                if decision.block == Some(true) || decision.permission_decision.as_deref() == Some("deny") {
                    let reason = decision
                        .reason
                        .or(decision.permission_decision_reason)
                        .unwrap_or_else(|| "PreToolUse Hook 阻止了该工具调用".to_owned());
                    return Err(reason);
                }
                Ok(decision.updated_input)
            }
            Err(_) => Ok(None),
        }
    }

    fn post_tool_use(
        &self,
        conversation_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        input: &Value,
        output: &str,
        is_error: bool,
    ) -> Option<String> {
        let payload = json!({
            "tool_name": tool_name,
            "tool_use_id": tool_call_id,
            "tool_input": input,
            "tool_response": output,
            "is_error": is_error
        });
        self.host
            .handle_event(conversation_id, "PostToolUse", &payload, None)
            .ok()
            .and_then(|decision| decision.additional_context)
    }
}

/// 5 个子代理工具 → 01 RuntimeToolRegistry。
struct SubagentRuntimeTool {
    manager: SubagentManager,
    host: Arc<RuntimeHost>,
    name: &'static str,
}

impl RuntimeToolHandler for SubagentRuntimeTool {
    fn handle(&self, context: &RuntimeToolContext, params: &Value) -> Result<Value, RuntimeToolError> {
        if self.name == "wait_agent" {
            let object = params
                .as_object()
                .ok_or_else(|| RuntimeToolError::invalid_input("wait_agent 的参数必须是 JSON 对象"))?;
            let timeout_ms = match object.get("timeout_ms") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.as_u64().ok_or_else(|| {
                    RuntimeToolError::invalid_input("wait_agent 的 timeout_ms 必须是非负整数")
                })?),
            };
            let result = self
                .manager
                .wait_agent_with_stop(&context.conversation_id, timeout_ms, &context.stop)
                .map_err(map_subagent_error)?;
            let notifications: Vec<Value> = result
                .notifications
                .into_iter()
                .map(|notification| {
                    json!({
                        "agent_id": notification.agent_id,
                        "name": notification.name,
                        "status": notification.status,
                        "result_text": notification.result_text,
                    })
                })
                .collect();
            return Ok(json!({ "timedOut": result.timed_out, "notifications": notifications }));
        }
        let result = handle_subagent_tool(
            &self.manager,
            &SubagentToolContext::new(context.conversation_id.clone()),
            self.name,
            params,
        )
        .map_err(map_subagent_error)?;
        if self.name == "subagent" {
            if let Some(agent_id) = result.get("agent_id").and_then(Value::as_str) {
                for text in self.manager.take_start_context(agent_id) {
                    self.host.push_pending_context(agent_id, &text);
                }
            }
        }
        Ok(result)
    }
}

/// 5 个任务时间线工具 → 01 RuntimeToolRegistry（子代理一律拒绝）。
struct TimelineRuntimeTool {
    service: Arc<TaskTimelineService>,
    orchestrator: SessionOrchestrator,
    name: &'static str,
}

impl RuntimeToolHandler for TimelineRuntimeTool {
    fn handle(&self, context: &RuntimeToolContext, params: &Value) -> Result<Value, RuntimeToolError> {
        let is_subagent = self
            .orchestrator
            .get_conversation(&context.conversation_id)
            .map(|conversation| matches!(conversation.origin, ConversationOrigin::Subagent))
            .unwrap_or(false);
        handle_timeline_tool(
            &self.service,
            &TimelineToolContext { conversation_id: context.conversation_id.clone(), is_subagent },
            self.name,
            params,
        )
        .map_err(|error| RuntimeToolError::new(error.code, error.message))
    }
}

fn register_integrated_tools(
    host: &Arc<RuntimeHost>,
    manager: &SubagentManager,
    timeline: &Arc<TaskTimelineService>,
    orchestrator: &SessionOrchestrator,
) {
    for name in ["subagent", "list_agents", "send_message", "wait_agent", "interrupt_agent"] {
        host.register_tool(
            name,
            Arc::new(SubagentRuntimeTool { manager: manager.clone(), host: Arc::clone(host), name }),
        );
    }
    for name in ["timeline_tree", "timeline_tasks", "timeline_pull", "timeline_read", "timeline_reply"] {
        host.register_tool(
            name,
            Arc::new(TimelineRuntimeTool {
                service: Arc::clone(timeline),
                orchestrator: orchestrator.clone(),
                name,
            }),
        );
    }
}

/// 原生内核：把子代理完成通知直接注入父会话（运行中走 Steer，空闲时作为新消息发送）。
fn spawn_native_subagent_notification_pump(orchestrator: SessionOrchestrator, manager: SubagentManager) {
    let _ = std::thread::Builder::new().name("just-subagent-notify-native".to_owned()).spawn(move || {
        loop {
            let notifications = manager.take_poll_notifications_where(&|_| true);
            for (conversation_id, note) in notifications {
                let text = note.injection_text();
                let running = orchestrator
                    .status(&conversation_id)
                    .map(|status| {
                        matches!(
                            status,
                            just_contracts::ConversationStatus::Running
                                | just_contracts::ConversationStatus::Starting
                                | just_contracts::ConversationStatus::Stopping
                        )
                    })
                    .unwrap_or(false);
                if running {
                    let _ = orchestrator.send_with_mode(&conversation_id, &text, SendMode::Steer);
                } else {
                    let _ = orchestrator.send(&conversation_id, &text);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
    });
}

/// 04 周期报告：主会话片段提供者（从真实会话快照截取时间窗口内的可读前缀）。
struct OrchestratorTranscriptProvider {
    orchestrator: SessionOrchestrator,
}

impl OrchestratorTranscriptProvider {
    fn entry_time(entry: &just_session::TranscriptEntry) -> i64 {
        match entry {
            just_session::TranscriptEntry::User { at_ms, .. }
            | just_session::TranscriptEntry::Notice { at_ms, .. } => *at_ms,
            just_session::TranscriptEntry::Assistant { updated_at, .. }
            | just_session::TranscriptEntry::Thinking { updated_at, .. }
            | just_session::TranscriptEntry::ToolCall { updated_at, .. } => *updated_at,
        }
    }
}

impl TranscriptProvider for OrchestratorTranscriptProvider {
    fn transcript_prefix(&self, conversation_id: &str, start_ms: i64, end_ms: i64) -> Result<String, String> {
        let snapshot = self
            .orchestrator
            .snapshot(conversation_id)
            .map_err(|error| format!("读取主会话片段失败：{}", error.message()))?;
        let mut lines = Vec::new();
        for entry in snapshot.entries.iter().filter(|entry| {
            let at = Self::entry_time(entry);
            at >= start_ms && at <= end_ms
        }) {
            match entry {
                just_session::TranscriptEntry::User { text, .. } => {
                    let text = text.trim();
                    if !text.is_empty() {
                        lines.push(format!("用户：{}", truncate_chars(text, 600)));
                    }
                }
                just_session::TranscriptEntry::Assistant { text, status, .. } => {
                    let text = text.trim();
                    if !text.is_empty() && !matches!(status, just_session::EntryStatus::Streaming) {
                        lines.push(format!("助手：{}", truncate_chars(text, 900)));
                    }
                }
                just_session::TranscriptEntry::ToolCall { name, summary, status, .. } => {
                    let status =
                        if matches!(status, just_session::ToolStatus::Failed) { " 失败" } else { "" };
                    lines.push(format!("[工具 {name}{status}] {}", truncate_chars(summary.trim(), 240)));
                }
                just_session::TranscriptEntry::Thinking { .. }
                | just_session::TranscriptEntry::Notice { .. } => {}
            }
        }
        let mut text = lines.join("\n");
        if text.trim().is_empty() {
            return Ok(
                "（本时间窗口内没有新的用户/助手文本消息；请主要依据任务树与下级报告总结。）".to_owned()
            );
        }
        let max_chars = 16_000;
        if text.chars().count() > max_chars {
            let head: String = text.chars().take(8_000).collect();
            let tail: String = {
                let count = text.chars().count();
                text.chars().skip(count.saturating_sub(6_000)).collect()
            };
            text = format!("{head}\n…（中间省略）…\n{tail}");
        }
        Ok(text)
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// 04 周期报告：用一次性隔离 pi 会话（无工具/无扩展/无会话文件）生成摘要 JSON。
struct OrchestratorSummaryRunner {
    orchestrator: SessionOrchestrator,
    model: String,
}

impl SummaryModelRunner for OrchestratorSummaryRunner {
    fn model_id(&self) -> Option<String> {
        Some(self.model.clone())
    }

    fn run(&self, input: &SummaryInput) -> Result<String, String> {
        let workspace_id = self
            .orchestrator
            .get_conversation(&input.conversation_id)
            .ok()
            .and_then(|conversation| conversation.workspace_id);
        let prompt = build_timeline_report_prompt(input);
        self.orchestrator
            .run_isolated_model_prompt(
                workspace_id.as_deref(),
                &input.model,
                &prompt,
                std::time::Duration::from_secs(120),
            )
            .map_err(|error| error.message().to_owned())
    }
}

fn build_timeline_report_prompt(input: &SummaryInput) -> String {
    let mut prompt = String::from(
        "你是 Just Agent 的任务时间线周期报告助手。只输出一个 JSON 对象，不要 markdown 代码块、不要解释文字。格式：{\"progress\":[\"...\"],\"uncertainties\":[\"...\"],\"userActions\":[\"...\"]}。progress 写 1 到 4 条已完成的进展；uncertainties 写 0 到 2 条不确定/风险；userActions 写 0 到 2 条用户需要做的操作。每条中文简洁具体，不要复述无关内容。",
    );
    prompt.push_str("\n\n主会话片段（时间窗口内）：\n");
    prompt.push_str(&truncate_chars(&input.transcript_prefix, 16_000));
    prompt.push_str("\n\n当前任务树摘要（JSON）：\n");
    prompt.push_str(&truncate_chars(&input.tree_summary, 8_000));
    if !input.child_reports.is_empty() {
        prompt.push_str("\n\n下级周期报告摘要（JSON）：\n");
        prompt.push_str(&serde_json::to_string(&input.child_reports).unwrap_or_default());
    }
    prompt.push_str(&format!(
        "\n\n时间窗口：{} .. {}（UTC 毫秒）；工具调用数 {}；有效工作约 {} 毫秒。",
        input.start_ms,
        input.end_ms,
        input.tool_count,
        input.work_ms.unwrap_or(0)
    ));
    prompt
}

/// 2027-01-01 起的 UTC 毫秒。
fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// 从真实会话快照构造 04 的活动观察：累计工具调用数、工具调用时间区间、运行中状态。
fn activity_from_snapshot(snapshot: &just_session::SessionSnapshot) -> ActivityInput {
    let mut tool_count = 0_u64;
    let mut ranges: Vec<[i64; 2]> = Vec::new();
    for entry in &snapshot.entries {
        if let just_session::TranscriptEntry::ToolCall { at_ms, updated_at, .. } = entry {
            tool_count = tool_count.saturating_add(1);
            let start = *at_ms;
            let end = (*updated_at).max(start);
            if end > start {
                ranges.push([start, end]);
            }
        }
    }
    ranges.sort_by_key(|range| range[0]);
    let mut merged: Vec<[i64; 2]> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range[0] <= last[1] {
                last[1] = last[1].max(range[1]);
                continue;
            }
        }
        merged.push(range);
    }
    let running = matches!(
        snapshot.status,
        just_contracts::ConversationStatus::Starting
            | just_contracts::ConversationStatus::Running
            | just_contracts::ConversationStatus::WaitingApproval
    );
    ActivityInput { running, tool_count, ranges: merged, open: running }
}

/// 每 60 秒 tick：只处理当前有活动任务树的主会话；有活动才调用模型，否则写 no-activity。
fn spawn_timeline_report_scheduler(orchestrator: SessionOrchestrator, timeline: Weak<TaskTimelineService>) {
    let _ = std::thread::Builder::new().name("just-timeline-reports".to_owned()).spawn(move || {
        loop {
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if timeline.strong_count() == 0 {
                    return;
                }
            }
            let Some(service) = timeline.upgrade() else {
                return;
            };
            let Ok(conversations) = orchestrator.store().list_main_conversations(None) else {
                continue;
            };
            let transcript = OrchestratorTranscriptProvider { orchestrator: orchestrator.clone() };
            for conversation in conversations {
                let Ok(Some(_)) = orchestrator.store().active_timeline_tree_id(&conversation.id) else {
                    continue;
                };
                let Ok(snapshot) = orchestrator.snapshot(&conversation.id) else {
                    continue;
                };
                service.note_activity(&conversation.id, activity_from_snapshot(&snapshot));
                let workspace_id = conversation.workspace_id.as_deref();
                let model = service.resolve_summary_model(workspace_id);
                let runner = model
                    .map(|model| OrchestratorSummaryRunner { orchestrator: orchestrator.clone(), model });
                let runner_ref: Option<&dyn SummaryModelRunner> =
                    runner.as_ref().map(|runner| runner as &dyn SummaryModelRunner);
                let _ = service.generate_due_reports(
                    &conversation.id,
                    unix_now_ms(),
                    runner_ref,
                    workspace_id,
                    Some(&transcript),
                );
            }
        }
    });
}

/// 用现有 Catalog API（快照 + 生效判定）适配 just-runtime 的 port trait。
/// 02 合并后 lead 可改为直接调用 catalog.runtime_skill_bindings / runtime_mcp_servers。
pub struct AppCatalogPort {
    catalog: Catalog,
}

impl AppCatalogPort {
    pub fn new(catalog: Catalog) -> Self {
        Self { catalog }
    }
}

impl CatalogPort for AppCatalogPort {
    fn runtime_skill_bindings(&self, workspace_id: Option<&str>) -> Result<Vec<RuntimeSkillBinding>, String> {
        let bindings =
            self.catalog.runtime_skill_bindings(workspace_id).map_err(|error| error.message().to_owned())?;
        Ok(bindings
            .into_iter()
            .map(|binding| RuntimeSkillBinding {
                name: binding.name,
                description: binding.description,
                entry_path: binding.entry_path,
                model_invocable: binding.model_invocable,
                user_invocable: binding.user_invocable,
            })
            .collect())
    }

    fn runtime_mcp_servers(&self, workspace_id: Option<&str>) -> Result<Vec<RuntimeMcpBinding>, String> {
        let bindings =
            self.catalog.runtime_mcp_servers(workspace_id).map_err(|error| error.message().to_owned())?;
        Ok(bindings
            .into_iter()
            .map(|binding| RuntimeMcpBinding { name: binding.name, config: binding.config })
            .collect())
    }
}

/// 查找打包/源码树内的 just-runtime pi 扩展入口。
pub fn resolve_runtime_extension() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("JUST_RUNTIME_EXTENSION") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(6) {
            candidates.push(ancestor.join("extensions").join("just-runtime").join("index.js"));
        }
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("extensions")
            .join("just-runtime")
            .join("index.js"),
    );
    candidates.into_iter().find(|path| path.is_file())
}

/// 合并全局与全部受信工作区的 Hook 管理视图（启动审查与设置页共用）。
pub fn merged_hook_catalog(host: &RuntimeHost, workspaces: &[Workspace]) -> HookCatalog {
    let mut merged = host.hook_catalog(None);
    let mut seen_keys: HashSet<String> = merged.entries.iter().map(|entry| entry.key.clone()).collect();
    let mut seen_issues: HashSet<(String, String)> =
        merged.issues.iter().map(|issue| (issue.path.clone(), issue.message.clone())).collect();
    let mut seen_files: HashSet<String> = merged.files.iter().cloned().collect();
    for workspace in workspaces.iter().filter(|workspace| workspace.trusted) {
        let context = HookWorkspace { root: PathBuf::from(&workspace.path), trusted: true };
        let catalog = host.hook_catalog(Some(&context));
        for entry in catalog.entries {
            if seen_keys.insert(entry.key.clone()) {
                merged.entries.push(entry);
            }
        }
        for issue in catalog.issues {
            if seen_issues.insert((issue.path.clone(), issue.message.clone())) {
                merged.issues.push(issue);
            }
        }
        for file in catalog.files {
            if seen_files.insert(file.clone()) {
                merged.files.push(file);
            }
        }
    }
    merged.installed = merged.entries.len();
    merged.pending_review = merged.entries.iter().filter(|entry| !entry.trusted).count();
    merged.active = merged.entries.iter().filter(|entry| entry.runnable).count();
    merged
}

/// 当前工作区（或全局）TS 扩展扫描。
pub fn ts_catalog_for(host: &RuntimeHost, workspace: Option<&Workspace>) -> TsExtensionCatalog {
    let context = workspace
        .map(|workspace| TsWorkspace { root: PathBuf::from(&workspace.path), trusted: workspace.trusted });
    host.ts_extensions().scan(context.as_ref())
}

/// 合并全局与全部受信工作区的 TS 扩展（启动迁移提示与待审查计数使用）。
pub fn merged_ts_catalog(host: &RuntimeHost, workspaces: &[Workspace]) -> TsExtensionCatalog {
    let mut merged = host.ts_extensions().scan(None);
    let mut seen_ids: HashSet<String> = merged.entries.iter().map(|entry| entry.id.clone()).collect();
    let mut seen_issues: HashSet<(String, String)> =
        merged.issues.iter().map(|issue| (issue.path.clone(), issue.message.clone())).collect();
    for workspace in workspaces.iter().filter(|workspace| workspace.trusted) {
        let context = TsWorkspace { root: PathBuf::from(&workspace.path), trusted: true };
        let catalog = host.ts_extensions().scan(Some(&context));
        for entry in catalog.entries {
            if seen_ids.insert(entry.id.clone()) {
                merged.entries.push(entry);
            }
        }
        for issue in catalog.issues {
            if seen_issues.insert((issue.path.clone(), issue.message.clone())) {
                merged.issues.push(issue);
            }
        }
    }
    merged
}

/// 发送前环境预检（Windows 缺失 pwsh7 时为 Err；UI 据此显示提示/阻止发送）。
pub fn environment_preflight(orchestrator: &SessionOrchestrator) -> Result<(), String> {
    #[cfg(windows)]
    {
        if orchestrator.pwsh7().is_none() {
            return Err(
                "未找到 PowerShell 7。Windows 上模型命令工具必须使用 PowerShell 7，已阻止发送；请打开 设置→环境 配置 pwsh7.exe 路径（不会回退到 Windows PowerShell 5.1 或 Git Bash）。"
                    .to_owned(),
            );
        }
    }
    let _ = orchestrator;
    Ok(())
}

/// 环境页的 PowerShell 7 检测结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PwshEnvironmentStatus {
    pub path: Option<String>,
    pub version: Option<String>,
    pub source: Option<String>,
    pub source_label: Option<String>,
    pub status: String,
    pub detail: Option<String>,
    pub override_path: String,
    pub using_override: bool,
}

/// 环境页完整真实检测快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentSnapshot {
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub pwsh7: PwshEnvironmentStatus,
    pub node_version: Option<String>,
    pub node_path: Option<String>,
    pub pi_version: Option<String>,
    pub just_version: String,
    pub command_tool_status: String,
    pub command_tool_blocked: bool,
}

/// 读取真实环境信息（PowerShell 7 / Node / pi / Just / 模型命令工具状态）。
pub fn environment_snapshot(orchestrator: &SessionOrchestrator) -> EnvironmentSnapshot {
    let pwsh7 = pwsh_environment_status(orchestrator);
    // 原生 Rust 内核不再依赖 Node/pi 运行时。
    let node_path = None;
    let node_version = None;
    let pi_version = None;
    let ready = pwsh7.status == "ready";
    EnvironmentSnapshot {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        pwsh7,
        node_version,
        node_path,
        pi_version,
        just_version: env!("CARGO_PKG_VERSION").to_owned(),
        command_tool_status: if ready {
            "PowerShell 7（强制）".to_owned()
        } else {
            "未找到 PowerShell 7：模型无法执行命令（阻止发送）".to_owned()
        },
        command_tool_blocked: !ready,
    }
}

pub fn pwsh_environment_status(orchestrator: &SessionOrchestrator) -> PwshEnvironmentStatus {
    let override_path = orchestrator.settings().pwsh7_path().unwrap_or_default();
    let using_override = !override_path.trim().is_empty();
    if let Some(service) = orchestrator.pwsh7() {
        let install = service.install();
        return PwshEnvironmentStatus {
            path: Some(install.path().to_string_lossy().into_owned()),
            version: Some(install.version().to_string()),
            source: Some(install.source().as_str().to_owned()),
            source_label: Some(install.source().to_string()),
            status: "ready".to_owned(),
            detail: Some(format!("PowerShell {}（主版本 7）", install.version())),
            override_path,
            using_override,
        };
    }
    let outcome = if using_override {
        discover_pwsh7(Some(Path::new(override_path.trim())))
    } else {
        discover_pwsh7(None)
    };
    match outcome {
        DiscoveryOutcome::Found(install) => PwshEnvironmentStatus {
            path: Some(install.path().to_string_lossy().into_owned()),
            version: Some(install.version().to_string()),
            source: Some(install.source().as_str().to_owned()),
            source_label: Some(install.source().to_string()),
            status: "ready".to_owned(),
            detail: Some(format!("PowerShell {}（主版本 7）", install.version())),
            override_path,
            using_override,
        },
        DiscoveryOutcome::Missing(report) => PwshEnvironmentStatus {
            status: "missing".to_owned(),
            detail: Some(discovery_report_summary(
                &report,
                "未找到 PowerShell 7（未运行 Windows PowerShell 5.1 探测）",
            )),
            override_path,
            using_override,
            ..PwshEnvironmentStatus::default()
        },
        DiscoveryOutcome::Invalid(report) => PwshEnvironmentStatus {
            status: "invalid".to_owned(),
            detail: Some(discovery_report_summary(&report, "已找到候选但未通过 PowerShell 7 验证")),
            override_path,
            using_override,
            ..PwshEnvironmentStatus::default()
        },
    }
}

pub fn discovery_report_summary(report: &just_platform_win::DiscoveryReport, fallback: &str) -> String {
    if report.attempts.is_empty() {
        return fallback.to_owned();
    }
    report
        .attempts
        .iter()
        .map(|attempt| format!("{}：{}（{}）", attempt.source, attempt.problem, attempt.path.display()))
        .collect::<Vec<_>>()
        .join("；")
}

/// 保存 pwsh7 路径覆盖：验证失败返回 Err 且不写入设置/不替换服务；空值恢复自动检测。
/// 成功后更新编排器/Host 服务并失效所有运行时 base 缓存。
pub fn save_pwsh7_path(
    orchestrator: &SessionOrchestrator,
    host: &RuntimeHost,
    path: &str,
) -> Result<String, String> {
    let trimmed = path.trim();
    let outcome =
        if trimmed.is_empty() { discover_pwsh7(None) } else { discover_pwsh7(Some(Path::new(trimmed))) };
    let service = match &outcome {
        DiscoveryOutcome::Found(install) => Some(PwshService::new(install.clone())),
        DiscoveryOutcome::Missing(report) => {
            if trimmed.is_empty() {
                None
            } else {
                return Err(format!("路径无效：{}", discovery_report_summary(report, "路径不存在")));
            }
        }
        DiscoveryOutcome::Invalid(report) => {
            return Err(format!(
                "无法使用该路径：{}",
                discovery_report_summary(report, "不是有效的 PowerShell 7")
            ));
        }
    };
    orchestrator
        .settings()
        .set_pwsh7_path(trimmed)
        .map_err(|error| format!("保存 PowerShell 7 路径失败：{}", error.message()))?;
    orchestrator.set_pwsh7(service.clone());
    host.set_pwsh7(service.clone());
    invalidate_all_runtime(orchestrator);
    Ok(match (trimmed.is_empty(), service) {
        (true, Some(service)) => format!(
            "已恢复自动检测：PowerShell {}（{}）",
            service.install().version(),
            service.path().display()
        ),
        (true, None) => "已恢复自动检测，但当前未找到 PowerShell 7；发送将被阻止。".to_owned(),
        (false, Some(service)) => format!(
            "已保存并验证：PowerShell {}（{}）",
            service.install().version(),
            service.path().display()
        ),
        (false, None) => "已保存路径，但未找到可用的 PowerShell 7；发送将被阻止。".to_owned(),
    })
}

pub fn invalidate_all_runtime(orchestrator: &SessionOrchestrator) {
    if let Ok(workspaces) = orchestrator.store().list_workspaces() {
        for workspace in workspaces {
            let _ = orchestrator.invalidate_workspace(&workspace.id);
        }
    }
    if let Ok(conversations) = orchestrator.store().list_conversations() {
        for conversation in conversations {
            if conversation.workspace_id.is_none() {
                let _ = orchestrator.invalidate_runtime(&conversation.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_session::{KernelSupervisor, SessionOrchestrator};
    use just_settings::SettingsService;
    use just_store::SqliteStore;

    #[test]
    fn runtime_bridge_is_started_before_runtime_options_are_computed() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let plugins_dir = data_dir.join("plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        let store = SqliteStore::open(dir.path().join("db.sqlite")).unwrap();
        let settings = SettingsService::new(store.clone());
        let supervisor = KernelSupervisor::new(store.clone(), settings.clone(), &data_dir);
        let orchestrator = SessionOrchestrator::new_native(store.clone(), settings, supervisor);
        let workspace =
            store.create_workspace(dir.path().join("ws").to_string_lossy().as_ref(), "ws", true).unwrap();
        let conversation = orchestrator.create_conversation(Some(&workspace.id), "c").unwrap();
        let catalog = Catalog::new(store.clone(), data_dir.join("skills"));
        let timeline = Arc::new(TaskTimelineService::new(store.clone()));

        let wiring =
            RuntimeWiring::build(&orchestrator, &data_dir, &plugins_dir, catalog, Arc::clone(&timeline))
                .expect("runtime wiring");
        let options = orchestrator
            .conversation_runtime_options(&conversation.id)
            .expect("runtime options must be available once wiring completes");
        let url = options
            .env
            .iter()
            .find(|(key, _)| key == "JUST_RUNTIME_URL")
            .map(|(_, value)| value.clone())
            .expect("runtime bridge URL");
        assert_eq!(wiring.server.url(), url);
        assert!(url.starts_with("http://127.0.0.1:"));
        assert_ne!(url, "http://127.0.0.1:1");
    }
}
