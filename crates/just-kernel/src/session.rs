//! 原生内核会话：进程内代理 Loop、工具执行、审批往返、上下文压缩与回退分支。

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use just_catalog::Catalog;
use just_contracts::{CredentialRef, ProviderApi, ProviderProfile};
use just_platform_win::{PwshService, resolve_credential};
use just_settings::{ResolvedModel, SettingsService};
use just_store::SqliteStore;
use serde_json::{Value, json};

use crate::error::{KernelError, timeout_ms};
use crate::event::KernelEvent;
use crate::flow::{self, FlowEnv, FlowTurnContext};
use crate::interaction::InteractionResponse;
use crate::mcp::{McpClient, mcp_tool_spec_name};
use crate::protocol::{KernelResponse, StreamingBehavior};
use crate::provider::{
    ApiKind, AssistantPart, ChatMessage, ProviderConfig, ProviderDelta, ToolSchema, ToolUse, UserPart,
    stream_chat,
};
use crate::tools::{self, ToolMode, ToolOutput, ToolSpec};

/// 宿主提供的外部工具能力（子代理 / 待办 / etc）。由 app 层注入，默认不提供。
pub trait KernelToolBackend: Send + Sync {
    /// 是否支持 `task` 子代理工具。
    fn has_task(&self) -> bool {
        false
    }

    /// 是否支持 `todowrite` 待办工具。
    fn has_todowrite(&self) -> bool {
        false
    }

    /// 派生一个子代理；返回可读结果（通常包含 agent id）。
    fn task(
        &self,
        _conversation_id: &str,
        _description: &str,
        _prompt: &str,
        _subagent_type: Option<&str>,
    ) -> Result<String, String> {
        Err("当前宿主未提供子代理能力".to_owned())
    }

    /// 写入/替换会话待办列表。
    fn todowrite(&self, _conversation_id: &str, _todos: &Value) -> Result<String, String> {
        Err("当前宿主未提供待办能力".to_owned())
    }

    /// 额外的宿主工具定义（子代理管理、任务时间线等）。
    fn extra_tools(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    /// 调用额外工具；名字不匹配返回 `None`。
    fn call_extra(
        &self,
        _conversation_id: &str,
        _name: &str,
        _input: &Value,
    ) -> Option<Result<String, String>> {
        None
    }

    /// 工具执行前钩子：`Err(reason)` 阻止调用；`Ok(Some(v))` 用新参数替换；`Ok(None)` 原样执行。
    fn pre_tool_use(
        &self,
        _conversation_id: &str,
        _tool_call_id: &str,
        _tool_name: &str,
        _input: &Value,
    ) -> Result<Option<Value>, String> {
        Ok(None)
    }

    /// 工具执行后钩子：返回的附加上下文会追加到工具结果。
    fn post_tool_use(
        &self,
        _conversation_id: &str,
        _tool_call_id: &str,
        _tool_name: &str,
        _input: &Value,
        _output: &str,
        _is_error: bool,
    ) -> Option<String> {
        None
    }
}

/// 内核会话配置。可克隆（内部共享连接/设置服务）。
#[derive(Clone)]
pub struct KernelConfig {
    pub conversation_id: String,
    pub workspace_id: Option<String>,
    pub workspace_root: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub library_root: PathBuf,
    pub session_file: Option<PathBuf>,
    /// 用户/预设追加的系统提示（Just 身份与 Agent 预设文本）。
    pub user_prompt: String,
    pub prompt_replace: bool,
    pub store: SqliteStore,
    pub settings: SettingsService,
    pub pwsh: Option<PwshService>,
    pub backend: Option<Arc<dyn KernelToolBackend>>,
    /// 一次性隔离调用（润色/命名/时间线总结）：无工具、不写会话文件。
    pub oneshot: bool,
    pub tools_enabled: bool,
    pub extra_env: Vec<(String, String)>,
}

/// 一次请求的响应句柄（等待方最多阻塞 timeout）。
pub struct RequestHandle {
    id: String,
    rx: mpsc::Receiver<Result<KernelResponse, KernelError>>,
}

impl RequestHandle {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn try_recv(&self) -> Option<Result<KernelResponse, KernelError>> {
        self.rx.try_recv().ok()
    }

    pub fn wait(self, timeout: Duration) -> Result<KernelResponse, KernelError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(KernelError::Timeout { request_id: self.id.clone(), waited_ms: timeout_ms(timeout) })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(KernelError::Closed),
        }
    }

    pub fn wait_ok(self, timeout: Duration) -> Result<Value, KernelError> {
        let response = self.wait(timeout)?;
        if response.success {
            Ok(response.data.unwrap_or(Value::Null))
        } else {
            Err(KernelError::CommandFailed {
                command: response.command.unwrap_or_default(),
                error: response.error.unwrap_or_else(|| "内核返回失败".to_owned()),
            })
        }
    }
}

#[derive(Debug, Clone)]
struct TranscriptRecord {
    id: String,
    parent_id: Option<String>,
    /// "message" 或 "compaction"
    kind: String,
    message: Value,
    summary: Option<String>,
}

impl TranscriptRecord {
    fn to_pi_json(&self) -> Value {
        match self.kind.as_str() {
            "compaction" => json!({
                "type": "compaction",
                "id": self.id,
                "parentId": self.parent_id,
                "summary": self.summary.clone().unwrap_or_default()
            }),
            _ => json!({
                "type": "message",
                "id": self.id,
                "parentId": self.parent_id,
                "message": self.message
            }),
        }
    }
}

struct KernelState {
    running: bool,
    closed: bool,
    entries: Vec<TranscriptRecord>,
    leaf_id: Option<String>,
    next_id: u64,
    session_file: Option<PathBuf>,
    override_provider: Option<String>,
    override_model: Option<String>,
    thinking: Option<String>,
    auto_compaction: bool,
    auto_compaction_threshold: u8,
    turn_active: bool,
    cancel: Arc<AtomicBool>,
    steer: VecDeque<String>,
    followup: VecDeque<String>,
    usage_input: u64,
    usage_output: u64,
    usage_cache_read: u64,
    usage_cache_write: u64,
    assistant_messages: u64,
}

struct KernelInner {
    config: KernelConfig,
    event_mutex: Mutex<VecDeque<KernelEvent>>,
    event_cv: Condvar,
    state: Mutex<KernelState>,
    interactions: Mutex<HashMap<String, mpsc::Sender<InteractionResponse>>>,
    interaction_seq: AtomicU64,
    /// 已连接的 MCP 会话（server 名 → 客户端）。
    mcp_clients: Mutex<HashMap<String, Arc<Mutex<McpClient>>>>,
    /// MCP 工具路由（注册名 → (server 名, 原始工具名)）。
    mcp_routes: Mutex<HashMap<String, (String, String)>>,
    /// 当前可暴露给模型的 MCP 工具定义。
    mcp_specs: Mutex<Vec<ToolSpec>>,
    /// 工作流桥绑定（来自运行时 overlay 的 JUST_FLOW_* 环境变量；普通聊天为 None）。
    flow_env: Option<FlowEnv>,
    /// 当前回合的工作流上下文（回合开始拉取、结束清空）。
    flow_context: Mutex<Option<FlowTurnContext>>,
    /// 分发调用序号（生成 request_id）。
    flow_dispatch_seq: AtomicU64,
}

/// 与旧 pi 会话接口对齐的原生内核会话。克隆共享同一份内核状态（Arc）。
#[derive(Clone)]
pub struct KernelSession {
    inner: Arc<KernelInner>,
}

impl KernelSession {
    /// 构造会话；若 `session_file` 已存在则加载其中的原生 transcript。
    pub fn new(config: KernelConfig) -> Self {
        let session_file = config.session_file.clone();
        let mut entries: Vec<TranscriptRecord> = Vec::new();
        if let Some(path) = &session_file {
            if let Ok(text) = fs::read_to_string(path) {
                for line in text.lines() {
                    let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
                    let Some(id) = value.get("id").and_then(Value::as_str).map(str::to_owned) else {
                        continue;
                    };
                    let parent_id = value.get("parentId").and_then(Value::as_str).map(str::to_owned);
                    if value.get("type").and_then(Value::as_str) == Some("compaction") {
                        entries.push(TranscriptRecord {
                            id,
                            parent_id,
                            kind: "compaction".to_owned(),
                            message: Value::Null,
                            summary: value.get("summary").and_then(Value::as_str).map(str::to_owned),
                        });
                    } else if let Some(message) = value.get("message") {
                        entries.push(TranscriptRecord {
                            id,
                            parent_id,
                            kind: "message".to_owned(),
                            message: message.clone(),
                            summary: None,
                        });
                    }
                }
            }
        }
        let leaf_id = entries.last().map(|record| record.id.clone());
        let next_id = entries.len() as u64 + 1;
        let flow_env = FlowEnv::from_extra_env(&config.extra_env);
        let inner = Arc::new(KernelInner {
            config,
            event_mutex: Mutex::new(VecDeque::new()),
            event_cv: Condvar::new(),
            state: Mutex::new(KernelState {
                running: false,
                closed: false,
                entries,
                leaf_id,
                next_id,
                session_file,
                override_provider: None,
                override_model: None,
                thinking: None,
                auto_compaction: false,
                auto_compaction_threshold: 80,
                turn_active: false,
                cancel: Arc::new(AtomicBool::new(false)),
                steer: VecDeque::new(),
                followup: VecDeque::new(),
                usage_input: 0,
                usage_output: 0,
                usage_cache_read: 0,
                usage_cache_write: 0,
                assistant_messages: 0,
            }),
            interactions: Mutex::new(HashMap::new()),
            interaction_seq: AtomicU64::new(1),
            mcp_clients: Mutex::new(HashMap::new()),
            mcp_routes: Mutex::new(HashMap::new()),
            mcp_specs: Mutex::new(Vec::new()),
            flow_env,
            flow_context: Mutex::new(None),
            flow_dispatch_seq: AtomicU64::new(0),
        });
        Self { inner }
    }

    pub fn config(&self) -> &KernelConfig {
        &self.inner.config
    }

    pub fn is_running(&self) -> bool {
        let state = self.inner.state.lock().unwrap();
        state.running && !state.closed
    }

    pub fn ensure_started(&self) -> Result<(), KernelError> {
        let mut state = self.inner.state.lock().unwrap();
        if state.closed {
            return Err(KernelError::Closed);
        }
        state.running = true;
        Ok(())
    }

    /// 等待下一条内核事件；超时返回 `KernelError::Timeout`。
    pub fn next_event(&self, timeout: Duration) -> Result<KernelEvent, KernelError> {
        let deadline = Instant::now() + timeout;
        let mut queue = self.inner.event_mutex.lock().unwrap();
        loop {
            if let Some(event) = queue.pop_front() {
                return Ok(event);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(KernelError::Timeout {
                    request_id: "event".to_owned(),
                    waited_ms: timeout_ms(timeout),
                });
            }
            let remaining = deadline - now;
            let (guard, result) = self.inner.event_cv.wait_timeout(queue, remaining).unwrap();
            queue = guard;
            if result.timed_out() && queue.is_empty() {
                return Err(KernelError::Timeout {
                    request_id: "event".to_owned(),
                    waited_ms: timeout_ms(timeout),
                });
            }
        }
    }

    fn response_ok(command: &str) -> KernelResponse {
        KernelResponse {
            id: None,
            command: Some(command.to_owned()),
            success: true,
            data: None,
            error: None,
            raw: json!({"type": "response", "command": command, "success": true}),
        }
    }

    fn response_err(command: &str, error: impl Into<String>) -> KernelResponse {
        let error = error.into();
        KernelResponse {
            id: None,
            command: Some(command.to_owned()),
            success: false,
            data: None,
            error: Some(error.clone()),
            raw: json!({"type": "response", "command": command, "success": false, "error": error}),
        }
    }

    fn response_data(command: &str, data: Value) -> KernelResponse {
        KernelResponse {
            id: None,
            command: Some(command.to_owned()),
            success: true,
            data: Some(data.clone()),
            error: None,
            raw: json!({"type": "response", "command": command, "success": true, "data": data}),
        }
    }

    fn immediate<T>(&self, id: &str, result: T) -> RequestHandle
    where
        T: FnOnce() -> KernelResponse,
    {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(Ok(result()));
        RequestHandle { id: id.to_owned(), rx }
    }

    /// 发送用户消息（会话空闲时启动新回合）。
    pub fn prompt(&self, message: impl Into<String>) -> Result<RequestHandle, KernelError> {
        let text = message.into();
        let started = self.enqueue_prompt(text, StreamingBehavior::FollowUp, true)?;
        Ok(self.immediate("prompt", || {
            if started {
                Self::response_ok("prompt")
            } else {
                Self::response_err("prompt", "prompt 入队失败")
            }
        }))
    }

    /// 运行中发送消息：Steer 在当前工具批次后注入，FollowUp 等本轮完成再发。
    pub fn prompt_streaming(
        &self,
        message: impl Into<String>,
        behavior: StreamingBehavior,
    ) -> Result<RequestHandle, KernelError> {
        let text = message.into();
        let _ = self.enqueue_prompt(text, behavior, false)?;
        Ok(self.immediate("prompt", || Self::response_ok("prompt")))
    }

    pub fn steer(&self, message: impl Into<String>) -> Result<RequestHandle, KernelError> {
        self.prompt_streaming(message, StreamingBehavior::Steer)
    }

    pub fn follow_up(&self, message: impl Into<String>) -> Result<RequestHandle, KernelError> {
        self.prompt_streaming(message, StreamingBehavior::FollowUp)
    }

    fn enqueue_prompt(
        &self,
        text: String,
        behavior: StreamingBehavior,
        start_if_idle: bool,
    ) -> Result<bool, KernelError> {
        let state = self.inner.state.lock().unwrap();
        if state.closed {
            return Err(KernelError::Closed);
        }
        if state.turn_active {
            let mut state = state;
            match behavior {
                StreamingBehavior::Steer => state.steer.push_back(text),
                StreamingBehavior::FollowUp => state.followup.push_back(text),
            }
            return Ok(true);
        }
        if !start_if_idle {
            drop(state);
            return self.enqueue_prompt(text, behavior, true);
        }
        let mut state = state;
        state.running = true;
        state.turn_active = true;
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = cancel.clone();
        let id = self.next_entry_id(&mut state);
        let parent = state.leaf_id.clone();
        state.entries.push(TranscriptRecord {
            id: id.clone(),
            parent_id: parent,
            kind: "message".to_owned(),
            message: json!({"role": "user", "content": [{"type": "text", "text": text}]}),
            summary: None,
        });
        state.leaf_id = Some(id);
        self.persist_locked(&state);
        drop(state);
        let inner = self.inner.clone();
        let spawn = thread::Builder::new()
            .name(format!("just-kernel-{}", self.inner.config.conversation_id))
            .spawn(move || run_turn_worker(inner));
        if let Err(err) = spawn {
            let mut state = self.inner.state.lock().unwrap();
            state.turn_active = false;
            return Err(KernelError::Internal(format!("启动内核回合线程失败：{err}")));
        }
        Ok(true)
    }

    fn next_entry_id(&self, state: &mut KernelState) -> String {
        let id = format!("e{}", state.next_id);
        state.next_id += 1;
        id
    }

    fn persist_locked(&self, state: &KernelState) {
        let Some(path) = &state.session_file else { return };
        if self.inner.config.oneshot {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut text = String::new();
        for record in &state.entries {
            if let Ok(line) = serde_json::to_string(&record.to_pi_json()) {
                text.push_str(&line);
                text.push('\n');
            }
        }
        let _ = fs::write(path, text);
    }

    /// 设置当前使用的模型（provider 名称/本地 ID + 上游 model id）。
    pub fn set_model(&self, provider: &str, model_id: &str) -> Result<RequestHandle, KernelError> {
        let exists = {
            let settings = &self.inner.config.settings;
            settings
                .list_providers()
                .ok()
                .and_then(|providers| {
                    providers.into_iter().find(|item| item.name == provider || item.id == provider)
                })
                .and_then(|profile| {
                    settings.list_models_by_provider(&profile.id).ok().map(|models| {
                        models.iter().any(|model| model.model_id == model_id || model.id == model_id)
                    })
                })
                .unwrap_or(false)
        };
        if !exists {
            return Ok(self.immediate("set_model", || {
                Self::response_err("set_model", format!("找不到模型提供商「{provider}」或模型「{model_id}」"))
            }));
        }
        {
            let mut state = self.inner.state.lock().unwrap();
            state.override_provider = Some(provider.to_owned());
            state.override_model = Some(model_id.to_owned());
        }
        Ok(self.immediate("set_model", || Self::response_ok("set_model")))
    }

    pub fn set_thinking_level(&self, level: &str) -> Result<RequestHandle, KernelError> {
        self.inner.state.lock().unwrap().thinking = Some(level.to_owned());
        Ok(self.immediate("set_thinking_level", || Self::response_ok("set_thinking_level")))
    }

    pub fn set_auto_compaction(&self, enabled: bool) -> Result<RequestHandle, KernelError> {
        self.inner.state.lock().unwrap().auto_compaction = enabled;
        Ok(self.immediate("set_auto_compaction", || Self::response_ok("set_auto_compaction")))
    }

    /// 设置自动压缩阈值百分比（10–95）。
    pub fn set_auto_compaction_threshold(&self, threshold_percent: u8) {
        self.inner.state.lock().unwrap().auto_compaction_threshold = threshold_percent.clamp(10, 95);
    }

    pub fn set_auto_retry(&self, _enabled: bool) -> Result<RequestHandle, KernelError> {
        Ok(self.immediate("set_auto_retry", || Self::response_ok("set_auto_retry")))
    }

    pub fn abort(&self) -> Result<RequestHandle, KernelError> {
        let state = self.inner.state.lock().unwrap();
        state.cancel.store(true, Ordering::SeqCst);
        Ok(self.immediate("abort", || Self::response_ok("abort")))
    }

    pub fn respond_interaction(&self, id: &str, response: InteractionResponse) -> Result<(), KernelError> {
        let sender = self.inner.interactions.lock().unwrap().get(id).cloned();
        match sender {
            Some(sender) => {
                sender.send(response).map_err(|_| KernelError::InvalidArgument(format!("交互 {id} 已失效")))
            }
            None => Err(KernelError::InvalidArgument(format!("找不到待应答交互 {id}"))),
        }
    }

    /// 手动压缩上下文（同步等待结果）。
    pub fn compact(&self, custom_instructions: Option<&str>) -> Result<RequestHandle, KernelError> {
        let result = compact_now(&self.inner, custom_instructions);
        Ok(self.immediate("compact", move || match result {
            Ok(message) => Self::response_data("compact", json!({"result": message})),
            Err(message) => Self::response_err("compact", message),
        }))
    }

    /// 会话统计（供上下文圆环使用）。
    pub fn get_session_stats(&self) -> Result<RequestHandle, KernelError> {
        let data = {
            let state = self.inner.state.lock().unwrap();
            let estimated = estimate_context_tokens(&self.inner.config, &state);
            let window = self
                .inner
                .config
                .settings
                .resolve_model(self.inner.config.workspace_id.as_deref(), None)
                .map(|resolved| resolved.model.context_window)
                .unwrap_or(128_000);
            json!({
                "tokens": {
                    "input": state.usage_input,
                    "output": state.usage_output,
                    "cacheRead": state.usage_cache_read,
                    "cacheWrite": state.usage_cache_write,
                    "total": state.usage_input + state.usage_output + state.usage_cache_read + state.usage_cache_write
                },
                "contextUsage": {"tokens": estimated, "contextWindow": window},
                "assistantMessages": state.assistant_messages
            })
        };
        Ok(self.immediate("get_session_stats", || Self::response_data("get_session_stats", data)))
    }

    /// 返回当前会话树条目（与 UI 回退逻辑兼容的 pi 形状）。
    pub fn get_entries(&self, _since: Option<&str>) -> Result<RequestHandle, KernelError> {
        let data = {
            let state = self.inner.state.lock().unwrap();
            json!({
                "leafId": state.leaf_id,
                "entries": state.entries.iter().map(TranscriptRecord::to_pi_json).collect::<Vec<_>>()
            })
        };
        Ok(self.immediate("get_entries", || Self::response_data("get_entries", data)))
    }

    pub fn get_state(&self) -> Result<RequestHandle, KernelError> {
        let data = {
            let state = self.inner.state.lock().unwrap();
            json!({
                "sessionFile": state.session_file.as_ref().map(|path| path.to_string_lossy().into_owned()),
                "model": state.override_model,
                "thinkingLevel": state.thinking,
                "isRunning": state.running && !state.closed,
                "isStreaming": state.turn_active
            })
        };
        Ok(self.immediate("get_state", || Self::response_data("get_state", data)))
    }

    /// 回退：把活动上下文切换到目标条目之前的新 transcript 文件。
    pub fn fork(&self, entry_id: &str) -> Result<RequestHandle, KernelError> {
        let result = (|| -> Result<Value, String> {
            let mut state = self.inner.state.lock().unwrap();
            let Some(target_index) = state.entries.iter().position(|record| record.id == entry_id) else {
                return Err(format!("找不到条目 {entry_id}"));
            };
            let Some(target) = state.entries.get(target_index).cloned() else {
                return Err("目标条目不存在".to_owned());
            };
            // 目标用户消息之前：保留 target 的父链（线性 transcript 即 target 之前的条目）。
            let prefix: Vec<TranscriptRecord> = state.entries[..target_index].to_vec();
            let old_path = state.session_file.clone();
            let new_path = fork_session_path(old_path.as_deref(), &target.id);
            let new_state_entries = prefix;
            let leaf = new_state_entries.last().map(|record| record.id.clone());
            let _ = target;
            state.entries = new_state_entries;
            state.leaf_id = leaf;
            state.session_file = Some(new_path.clone());
            self.persist_locked(&state);
            Ok(json!({"cancelled": false, "sessionFile": new_path.to_string_lossy()}))
        })();
        Ok(self.immediate("fork", move || match result {
            Ok(data) => Self::response_data("fork", data),
            Err(message) => Self::response_err("fork", message),
        }))
    }

    pub fn switch_session(&self, session_path: &str) -> Result<RequestHandle, KernelError> {
        let result = (|| -> Result<(), String> {
            let path = PathBuf::from(session_path);
            let text = fs::read_to_string(&path).map_err(|err| format!("读取会话文件失败：{err}"))?;
            let mut entries = Vec::new();
            for line in text.lines() {
                let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
                let Some(id) = value.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
                let parent_id = value.get("parentId").and_then(Value::as_str).map(str::to_owned);
                if value.get("type").and_then(Value::as_str) == Some("compaction") {
                    entries.push(TranscriptRecord {
                        id,
                        parent_id,
                        kind: "compaction".to_owned(),
                        message: Value::Null,
                        summary: value.get("summary").and_then(Value::as_str).map(str::to_owned),
                    });
                } else if let Some(message) = value.get("message") {
                    entries.push(TranscriptRecord {
                        id,
                        parent_id,
                        kind: "message".to_owned(),
                        message: message.clone(),
                        summary: None,
                    });
                }
            }
            let mut state = self.inner.state.lock().unwrap();
            state.leaf_id = entries.last().map(|record| record.id.clone());
            state.next_id = entries.len() as u64 + 1;
            state.entries = entries;
            state.session_file = Some(path);
            Ok(())
        })();
        Ok(self.immediate("switch_session", move || match result {
            Ok(()) => Self::response_ok("switch_session"),
            Err(message) => Self::response_err("switch_session", message),
        }))
    }

    /// 停止内核会话（终止当前回合的取消标志，不再接受新命令）。
    pub fn shutdown(&self, _timeout: Duration) -> Result<(), KernelError> {
        let mut state = self.inner.state.lock().unwrap();
        state.closed = true;
        state.running = false;
        state.cancel.store(true, Ordering::SeqCst);
        self.inner.event_cv.notify_all();
        Ok(())
    }

    pub fn close(&self) -> Result<(), KernelError> {
        self.shutdown(Duration::from_secs(1))
    }
}

fn fork_session_path(old_path: Option<&Path>, target_id: &str) -> PathBuf {
    let dir =
        old_path.and_then(|path| path.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    dir.join(format!("session-fork-{}-{target_id}-{stamp}.jsonl", std::process::id()))
}

// ===========================================================================
// 回合执行
// ===========================================================================

fn run_turn_worker(inner: Arc<KernelInner>) {
    let cancel = {
        let state = inner.state.lock().unwrap();
        state.cancel.clone()
    };
    if let Err(message) = prepare_flow_context(&inner) {
        emit_message_error(&inner, &format!("工作流桥上下文获取失败：{message}"));
        emit_raw(&inner, json!({"type": "agent_end", "willRetry": false}));
        emit_raw(&inner, json!({"type": "agent_settled", "aborted": false}));
        let mut state = inner.state.lock().unwrap();
        state.turn_active = false;
        *inner.flow_context.lock().unwrap() = None;
        return;
    }
    emit_raw(&inner, json!({"type": "agent_start"}));
    emit_raw(&inner, json!({"type": "turn_start"}));

    loop {
        if cancel.load(Ordering::SeqCst) {
            emit_aborted(&inner);
            break;
        }
        // 空闲时处理下一轮排队的 FollowUp 是在完成后处理的；此处先取 Steer 消息。
        append_pending_user(&inner, &cancel, true);
        settle_auto_compaction(&inner, &cancel);
        ensure_mcp_ready(&inner);
        let resolved = resolve_provider(&inner);
        let (provider_config, system_prompt, tools_specs, messages) = match resolved {
            Ok(value) => value,
            Err(message) => {
                emit_message_error(&inner, &message);
                emit_raw(&inner, json!({"type": "agent_end", "willRetry": false}));
                emit_raw(&inner, json!({"type": "agent_settled", "aborted": false}));
                break;
            }
        };
        let schemas: Vec<ToolSchema> = tools_specs
            .iter()
            .map(|spec| ToolSchema {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.parameters.clone(),
            })
            .collect();
        emit_raw(&inner, json!({"type": "message_start", "message": {"role": "assistant", "content": []}}));
        let turn = {
            let inner_for_delta = &inner;
            stream_chat(&provider_config, &system_prompt, &messages, &schemas, &cancel, |delta| match delta {
                ProviderDelta::Text(text) => emit_raw(
                    inner_for_delta,
                    json!({
                        "type": "message_update",
                        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": text}
                    }),
                ),
                ProviderDelta::Thinking(text) => emit_raw(
                    inner_for_delta,
                    json!({
                        "type": "message_update",
                        "assistantMessageEvent": {"type": "thinking_delta", "contentIndex": 0, "delta": text}
                    }),
                ),
                ProviderDelta::ToolUseStart { .. } | ProviderDelta::ToolUseArgs { .. } => {}
            })
        };
        let assistant_turn = match turn {
            Ok(turn) => turn,
            Err(error) => {
                emit_message_error(&inner, &error.to_string());
                emit_raw(&inner, json!({"type": "agent_end", "willRetry": false}));
                let aborted = matches!(error, KernelError::Cancelled) || cancel.load(Ordering::SeqCst);
                emit_raw(&inner, json!({"type": "agent_settled", "aborted": aborted}));
                break;
            }
        };
        // 写入 assistant 消息记录并发出 message_end。
        let content = assistant_content_json(&assistant_turn.parts);
        let tool_calls: Vec<ToolUse> = assistant_turn
            .parts
            .iter()
            .filter_map(|part| match part {
                AssistantPart::ToolUse(call) => Some(call.clone()),
                _ => None,
            })
            .collect();
        let stop_reason = if tool_calls.is_empty() { "stop" } else { "toolUse" };
        let assistant_id = {
            let mut state = inner.state.lock().unwrap();
            let id = format!("e{}", state.next_id);
            state.next_id += 1;
            let parent = state.leaf_id.clone();
            state.entries.push(TranscriptRecord {
                id: id.clone(),
                parent_id: parent,
                kind: "message".to_owned(),
                message: json!({"role": "assistant", "content": content}),
                summary: None,
            });
            state.leaf_id = Some(id.clone());
            state.usage_input += assistant_turn.usage.input_tokens;
            state.usage_output += assistant_turn.usage.output_tokens;
            state.usage_cache_read += assistant_turn.usage.cache_read_tokens;
            state.usage_cache_write += assistant_turn.usage.cache_write_tokens;
            state.assistant_messages += 1;
            let snapshot = KernelState {
                running: state.running,
                closed: state.closed,
                entries: state.entries.clone(),
                leaf_id: state.leaf_id.clone(),
                next_id: state.next_id,
                session_file: state.session_file.clone(),
                override_provider: state.override_provider.clone(),
                override_model: state.override_model.clone(),
                thinking: state.thinking.clone(),
                auto_compaction: state.auto_compaction,
                auto_compaction_threshold: state.auto_compaction_threshold,
                turn_active: state.turn_active,
                cancel: state.cancel.clone(),
                steer: VecDeque::new(),
                followup: VecDeque::new(),
                usage_input: state.usage_input,
                usage_output: state.usage_output,
                usage_cache_read: state.usage_cache_read,
                usage_cache_write: state.usage_cache_write,
                assistant_messages: state.assistant_messages,
            };
            persist_state(&inner, &snapshot);
            id
        };
        emit_raw(
            &inner,
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": content,
                    "stopReason": stop_reason,
                    "usage": {
                        "input": assistant_turn.usage.input_tokens,
                        "output": assistant_turn.usage.output_tokens,
                        "cacheRead": assistant_turn.usage.cache_read_tokens,
                        "cacheWrite": assistant_turn.usage.cache_write_tokens
                    }
                }
            }),
        );
        let _ = assistant_id;
        if tool_calls.is_empty() {
            // FollowUp 队列：继续同一轮；否则真正结束。
            if pop_pending_user(&inner, false) {
                continue;
            }
            emit_raw(&inner, json!({"type": "agent_end", "willRetry": false}));
            emit_raw(&inner, json!({"type": "agent_settled", "aborted": false}));
            break;
        }
        run_tool_calls(&inner, &tool_calls, &tools_specs, &cancel);
        if cancel.load(Ordering::SeqCst) {
            emit_aborted(&inner);
            break;
        }
        // Steer 消息在工具批次结束后注入。
        append_pending_user(&inner, &cancel, true);
    }
    let mut state = inner.state.lock().unwrap();
    state.turn_active = false;
    state.steer.clear();
    drop(state);
    *inner.flow_context.lock().unwrap() = None;
    // 若结束由 FollowUp 驱动但未被消费，保留队列交给下一回合。
}

/// 连续只读工具并行执行；写类工具（含 bash/task/todowrite/MCP）保持串行。
fn run_tool_calls(inner: &KernelInner, calls: &[ToolUse], specs: &[ToolSpec], cancel: &Arc<AtomicBool>) {
    let mut index = 0usize;
    while index < calls.len() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        if tool_is_read_only(specs, &calls[index].name) {
            let mut end = index + 1;
            while end < calls.len() && tool_is_read_only(specs, &calls[end].name) {
                end += 1;
            }
            for call in &calls[index..end] {
                emit_tool_start(inner, call);
            }
            let results: Vec<(ToolOutput, u64)> = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for call in &calls[index..end] {
                    let started = Instant::now();
                    let inner_ref: &KernelInner = inner;
                    let cancel_ref = cancel;
                    handles.push(scope.spawn(move || {
                        let output = execute_tool_call(inner_ref, call, cancel_ref);
                        (output, started.elapsed().as_millis() as u64)
                    }));
                }
                handles
                    .into_iter()
                    .map(|handle| {
                        handle.join().unwrap_or_else(|_| (ToolOutput::error("只读工具线程异常终止"), 0))
                    })
                    .collect()
            });
            for (call, (output, duration_ms)) in calls[index..end].iter().zip(results) {
                finish_tool_call(inner, call, output, duration_ms);
            }
            index = end;
        } else {
            let call = &calls[index];
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            emit_tool_start(inner, call);
            let started = Instant::now();
            let output = execute_tool_call(inner, call, cancel);
            let duration_ms = started.elapsed().as_millis() as u64;
            finish_tool_call(inner, call, output, duration_ms);
            index += 1;
        }
    }
}

fn tool_is_read_only(specs: &[ToolSpec], name: &str) -> bool {
    specs.iter().any(|spec| spec.name == name && spec.mode == ToolMode::ReadOnly)
}

fn emit_tool_start(inner: &KernelInner, call: &ToolUse) {
    emit_raw(
        inner,
        json!({
            "type": "tool_execution_start",
            "toolCallId": call.id,
            "toolName": call.name,
            "args": call.input
        }),
    );
}

fn finish_tool_call(inner: &KernelInner, call: &ToolUse, output: ToolOutput, duration_ms: u64) {
    let result_text = output.content.clone();
    emit_raw(
        inner,
        json!({
            "type": "tool_execution_end",
            "toolCallId": call.id,
            "toolName": call.name,
            "result": result_text,
            "isError": output.is_error,
            "durationMs": duration_ms
        }),
    );
    let mut state = inner.state.lock().unwrap();
    let id = format!("e{}", state.next_id);
    state.next_id += 1;
    let parent = state.leaf_id.clone();
    state.entries.push(TranscriptRecord {
        id: id.clone(),
        parent_id: parent,
        kind: "message".to_owned(),
        message: json!({
            "role": "toolResult",
            "toolCallId": call.id,
            "toolName": call.name,
            "content": [{"type": "text", "text": result_text}],
            "isError": output.is_error
        }),
        summary: None,
    });
    state.leaf_id = Some(id);
    let snapshot = clone_state(&state);
    persist_state(inner, &snapshot);
}

/// 工作流回合开始前向桥拉取隐藏上下文与分发工具绑定；普通聊天无桥时清空。
fn prepare_flow_context(inner: &KernelInner) -> Result<(), String> {
    let Some(env) = &inner.flow_env else {
        *inner.flow_context.lock().unwrap() = None;
        return Ok(());
    };
    match flow::fetch_turn_context(env) {
        Ok(context) => {
            *inner.flow_context.lock().unwrap() = Some(context);
            Ok(())
        }
        Err(error) => {
            *inner.flow_context.lock().unwrap() = None;
            Err(error.to_string())
        }
    }
}

fn clone_state(state: &KernelState) -> KernelState {
    KernelState {
        running: state.running,
        closed: state.closed,
        entries: state.entries.clone(),
        leaf_id: state.leaf_id.clone(),
        next_id: state.next_id,
        session_file: state.session_file.clone(),
        override_provider: state.override_provider.clone(),
        override_model: state.override_model.clone(),
        thinking: state.thinking.clone(),
        auto_compaction: state.auto_compaction,
        auto_compaction_threshold: state.auto_compaction_threshold,
        turn_active: state.turn_active,
        cancel: state.cancel.clone(),
        steer: state.steer.clone(),
        followup: state.followup.clone(),
        usage_input: state.usage_input,
        usage_output: state.usage_output,
        usage_cache_read: state.usage_cache_read,
        usage_cache_write: state.usage_cache_write,
        assistant_messages: state.assistant_messages,
    }
}

fn persist_state(inner: &KernelInner, state: &KernelState) {
    let Some(path) = &state.session_file else { return };
    if inner.config.oneshot {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut text = String::new();
    for record in &state.entries {
        if let Ok(line) = serde_json::to_string(&record.to_pi_json()) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    let _ = fs::write(path, text);
}

fn emit_raw(inner: &KernelInner, value: Value) {
    let event = KernelEvent::from_value(value);
    inner.event_mutex.lock().unwrap().push_back(event);
    inner.event_cv.notify_all();
}

fn emit_aborted(inner: &KernelInner) {
    emit_raw(
        inner,
        json!({
            "type": "message_end",
            "message": {"role": "assistant", "content": [], "stopReason": "aborted"}
        }),
    );
    emit_raw(inner, json!({"type": "agent_end", "willRetry": false}));
    emit_raw(inner, json!({"type": "agent_settled", "aborted": true}));
}

fn emit_message_error(inner: &KernelInner, message: &str) {
    emit_raw(
        inner,
        json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": message
            }
        }),
    );
}

fn append_pending_user(inner: &KernelInner, _cancel: &AtomicBool, steer_only: bool) {
    pop_pending_user(inner, steer_only);
}

fn pop_pending_user(inner: &KernelInner, steer_only: bool) -> bool {
    let mut state = inner.state.lock().unwrap();
    let next = if steer_only { state.steer.pop_front() } else { state.followup.pop_front() };
    let Some(text) = next else { return false };
    let id = format!("e{}", state.next_id);
    state.next_id += 1;
    let parent = state.leaf_id.clone();
    state.entries.push(TranscriptRecord {
        id: id.clone(),
        parent_id: parent,
        kind: "message".to_owned(),
        message: json!({"role": "user", "content": [{"type": "text", "text": text}]}),
        summary: None,
    });
    state.leaf_id = Some(id);
    let snapshot = clone_state(&state);
    persist_state(inner, &snapshot);
    true
}

fn assistant_content_json(parts: &[AssistantPart]) -> Vec<Value> {
    let mut out = Vec::new();
    for part in parts {
        match part {
            AssistantPart::Text(text) if !text.is_empty() => out.push(json!({"type": "text", "text": text})),
            AssistantPart::Thinking(text) if !text.is_empty() => {
                out.push(json!({"type": "thinking", "thinking": text}))
            }
            AssistantPart::ToolUse(call) => out.push(json!({
                "type": "toolCall", "id": call.id, "name": call.name, "arguments": call.input
            })),
            _ => {}
        }
    }
    out
}

fn resolve_provider(
    inner: &KernelInner,
) -> Result<(ProviderConfig, String, Vec<ToolSpec>, Vec<ChatMessage>), String> {
    let config = &inner.config;
    let (provider, model) = resolve_model_profile(inner)?;
    let api_key = match provider.api_key_ref.as_ref() {
        Some(CredentialRef::Environment { variable }) => std::env::var(variable).map_err(|_| {
            format!("环境变量 {variable} 未设置，无法取得提供商「{}」的 API Key", provider.name)
        })?,
        Some(reference) => resolve_credential(reference)?,
        None => String::new(),
    };
    let state = inner.state.lock().unwrap();
    let api = match provider.api {
        ProviderApi::OpenAiCompletions => ApiKind::OpenAiChat,
        ProviderApi::OpenAiResponses => ApiKind::OpenAiResponses,
        ProviderApi::AnthropicMessages => ApiKind::AnthropicMessages,
    };
    let provider_config = ProviderConfig {
        api,
        base_url: provider.base_url.clone(),
        api_key,
        model_id: model.model_id.clone(),
        context_window: model.context_window,
        max_output_tokens: model.max_output_tokens,
        thinking_level: state.thinking.clone(),
    };
    let tools_specs = build_tool_specs(inner, &state);
    let skill_names = skill_bindings(inner).unwrap_or_default();
    let mut system_prompt = compose_system_prompt(config, &tools_specs, &skill_names);
    let messages = build_provider_messages(inner, &state);
    drop(state);
    if let Some(context) = inner.flow_context.lock().unwrap().as_ref() {
        let hidden = context.hidden_context_text.trim();
        if !hidden.is_empty() {
            system_prompt.push_str("\n\n<workflow_context>\n");
            system_prompt.push_str(hidden);
            system_prompt.push_str("\n</workflow_context>\n");
        }
    }
    Ok((provider_config, system_prompt, tools_specs, messages))
}

fn resolve_model_profile(
    inner: &KernelInner,
) -> Result<(ProviderProfile, just_contracts::ModelSpec), String> {
    let config = &inner.config;
    let state = inner.state.lock().unwrap();
    if let (Some(provider_name), Some(model_id)) = (&state.override_provider, &state.override_model) {
        let providers = config.settings.list_providers().map_err(|err| err.message().to_owned())?;
        let provider = providers
            .into_iter()
            .find(|item| item.name == *provider_name || item.id == *provider_name)
            .ok_or_else(|| format!("找不到模型提供商「{provider_name}」"))?;
        let models =
            config.settings.list_models_by_provider(&provider.id).map_err(|err| err.message().to_owned())?;
        let model = models
            .into_iter()
            .find(|item| item.model_id == *model_id || item.id == *model_id)
            .ok_or_else(|| format!("找不到模型「{model_id}」"))?;
        return Ok((provider, model));
    }
    drop(state);
    let requested =
        config.store.get_conversation(&config.conversation_id).ok().and_then(|meta| meta.model_ref);
    let workspace_id = config.workspace_id.as_deref();
    match config.settings.resolve_model(workspace_id, requested.as_deref()) {
        Ok(ResolvedModel { model, provider, .. }) => Ok((provider, model)),
        Err(err) => Err(format!("解析模型失败：{}", err.message())),
    }
}

fn skill_bindings(inner: &KernelInner) -> Result<Vec<just_catalog::RuntimeSkillBinding>, String> {
    let config = &inner.config;
    if !config.tools_enabled || config.oneshot {
        return Ok(Vec::new());
    }
    let catalog =
        Catalog::new(config.store.clone(), config.library_root.clone()).with_default_external_skill_roots();
    catalog
        .runtime_skill_bindings(config.workspace_id.as_deref())
        .map(|mut skills| {
            skills.retain(|skill| skill.model_invocable);
            skills
        })
        .map_err(|err| err.message().to_owned())
}

/// 懒连接目录中已启用的 MCP 服务器，并把工具注册进当前内核会话。
fn ensure_mcp_ready(inner: &KernelInner) {
    let config = &inner.config;
    if !config.tools_enabled || config.oneshot {
        return;
    }
    let catalog =
        Catalog::new(config.store.clone(), config.library_root.clone()).with_default_external_skill_roots();
    let Ok(bindings) = catalog.runtime_mcp_tool_bindings(config.workspace_id.as_deref()) else {
        return;
    };
    let active_servers: std::collections::HashSet<String> =
        bindings.iter().map(|binding| binding.name.clone()).collect();
    inner.mcp_clients.lock().unwrap().retain(|server, _| active_servers.contains(server));
    let mut policies: HashMap<String, (Option<Vec<String>>, Vec<String>)> = HashMap::new();
    for binding in &bindings {
        policies
            .insert(binding.name.clone(), (binding.allowed_tools.clone(), binding.disabled_tools.clone()));
        {
            let clients = inner.mcp_clients.lock().unwrap();
            if clients.contains_key(&binding.name) {
                continue;
            }
        }
        let cfg = &binding.config;
        let timeout = Duration::from_secs(30);
        let kind = cfg.get("type").and_then(Value::as_str).unwrap_or("");
        let client = match kind {
            "stdio" => {
                let Some(command) = cfg.get("command").and_then(Value::as_str) else {
                    continue;
                };
                let args: Vec<String> = cfg
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                let env: std::collections::BTreeMap<String, String> = cfg
                    .get("env")
                    .and_then(Value::as_object)
                    .map(|map| {
                        map.iter()
                            .filter_map(|(key, value)| {
                                value.as_str().map(|value| (key.clone(), value.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let cwd = cfg.get("cwd").and_then(Value::as_str);
                McpClient::connect_stdio(&binding.name, command, &args, &env, cwd, timeout)
            }
            "streamable-http" => {
                let Some(url) = cfg.get("url").and_then(Value::as_str) else {
                    continue;
                };
                let headers: std::collections::BTreeMap<String, String> = cfg
                    .get("headers")
                    .and_then(Value::as_object)
                    .map(|map| {
                        map.iter()
                            .filter_map(|(key, value)| {
                                value.as_str().map(|value| (key.clone(), value.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                McpClient::connect_http(&binding.name, url, &headers, timeout)
            }
            _ => continue,
        };
        if let Ok(client) = client {
            inner.mcp_clients.lock().unwrap().insert(binding.name.clone(), Arc::new(Mutex::new(client)));
        }
    }
    let clients: Vec<(String, Arc<Mutex<McpClient>>)> = inner
        .mcp_clients
        .lock()
        .unwrap()
        .iter()
        .map(|(name, client)| (name.clone(), client.clone()))
        .collect();
    let mut specs: Vec<ToolSpec> = Vec::new();
    let mut routes: HashMap<String, (String, String)> = HashMap::new();
    for (server, client) in clients {
        let tools = client.lock().unwrap().tools.clone();
        for tool in tools {
            if let Some((allowed, disabled)) = policies.get(&server) {
                if disabled.iter().any(|name| name == &tool.name) {
                    continue;
                }
                if let Some(allowed) = allowed {
                    if !allowed.iter().any(|name| name == &tool.name) {
                        continue;
                    }
                }
            }
            let registered = mcp_tool_spec_name(&server, &tool.name);
            if specs.iter().any(|spec| spec.name == registered) {
                continue;
            }
            let description = if tool.description.trim().is_empty() {
                format!("MCP tool {} provided by server {}.", tool.name, server)
            } else {
                format!("[MCP {}] {}", server, tool.description.trim())
            };
            routes.insert(registered.clone(), (server.clone(), tool.name.clone()));
            specs.push(ToolSpec {
                name: registered,
                description,
                parameters: tool.input_schema,
                mode: ToolMode::Mutating,
            });
        }
    }
    *inner.mcp_specs.lock().unwrap() = specs;
    *inner.mcp_routes.lock().unwrap() = routes;
}

fn execute_mcp_tool(inner: &KernelInner, registered: &str, input: &Value) -> ToolOutput {
    let Some((server, tool)) = inner.mcp_routes.lock().unwrap().get(registered).cloned() else {
        return ToolOutput::error(format!("未知 MCP 工具：{registered}"));
    };
    let Some(client) = inner.mcp_clients.lock().unwrap().get(&server).cloned() else {
        return ToolOutput::error(format!("MCP 服务器「{server}」未连接"));
    };
    let result = client.lock().unwrap().call_tool(&tool, input.clone(), Duration::from_secs(120));
    match result {
        Ok((text, is_error)) => ToolOutput { content: text, is_error, metadata: Value::Null },
        Err(message) => ToolOutput::error(message),
    }
}

fn build_tool_specs(inner: &KernelInner, _state: &KernelState) -> Vec<ToolSpec> {
    let config = &inner.config;
    if !config.tools_enabled || config.oneshot {
        return Vec::new();
    }
    let mut specs: Vec<ToolSpec> = Vec::new();
    specs.extend(tools::builtin_specs());
    if !skill_bindings(inner).unwrap_or_default().is_empty() {
        specs.push(tools::skill_spec());
    }
    if let Some(backend) = &config.backend {
        if backend.has_task() {
            specs.push(tools::task_spec());
        }
        if backend.has_todowrite() {
            specs.push(tools::todowrite_spec());
        }
        specs.extend(backend.extra_tools());
    }
    if let Some(context) = inner.flow_context.lock().unwrap().as_ref() {
        for binding in &context.dispatch_tools {
            let targets = if binding.targets.is_empty() {
                "（无目标）".to_owned()
            } else {
                binding.targets.join("、")
            };
            let description = if binding.description.trim().is_empty() {
                format!(
                    "向固定目标角色提交一条分发提示词；目标：{targets}。未知目标、重复填槽、空提示词会被引擎拒绝并返回错误，可在本回合修正。"
                )
            } else {
                binding.description.clone()
            };
            specs.push(ToolSpec {
                name: binding.tool_name.clone(),
                description,
                parameters: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "target_name": {"type": "string", "description": format!("固定目标角色显示名（必须属于 {targets}）。")},
                        "prompt": {"type": "string", "description": "发给该目标的非空提示词。"}
                    },
                    "required": ["target_name", "prompt"]
                }),
                mode: ToolMode::Mutating,
            });
        }
    }
    specs.extend(inner.mcp_specs.lock().unwrap().iter().cloned());
    specs
}

fn compose_system_prompt(
    config: &KernelConfig,
    tools_specs: &[ToolSpec],
    skills: &[just_catalog::RuntimeSkillBinding],
) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "你是 Just，Just Agent 的编程助手。直接、准确地完成用户的编码任务；不要声称自己是其他产品。\n\n",
    );
    if config.prompt_replace && !config.user_prompt.trim().is_empty() {
        prompt.push_str(config.user_prompt.trim());
        prompt.push_str("\n\n");
    } else {
        prompt.push_str("工作方式：\n- 先读再改：修改文件前先用 read 查看相关上下文；优先 edit 做精确小改动，不要整文件重写。\n- 只读操作（read/grep/glob）可以批量调用；写文件、编辑与 shell 命令按顺序执行。\n- 完成修改后运行相关测试或构建验证，并如实报告结果。\n- 用中文回复，保持简洁；不要编造未执行的命令或测试结果。\n\n");
        if !config.user_prompt.trim().is_empty() {
            prompt.push_str(config.user_prompt.trim());
            prompt.push_str("\n\n");
        }
    }
    if let Some(root) = &config.workspace_root {
        if let Ok(agents) = fs::read_to_string(root.join("AGENTS.md")) {
            let trimmed = agents.trim();
            if !trimmed.is_empty() {
                prompt.push_str("## 项目指令（AGENTS.md）\n");
                prompt.push_str(&trimmed.chars().take(16_000).collect::<String>());
                prompt.push_str("\n\n");
            }
        }
    }
    if !tools_specs.is_empty() {
        prompt.push_str("<tools>\n");
        for spec in tools_specs {
            prompt.push_str(&format!("- {}: {}\n", spec.name, tool_summary(&spec.description)));
        }
        prompt.push_str("</tools>\n\n");
    }
    if !skills.is_empty() {
        prompt.push_str("## 可用技能\n");
        for skill in skills {
            prompt.push_str(&format!("- {}: {}\n", skill.name, skill.description));
        }
        prompt.push_str("任务与某技能匹配时，先用 skill 工具加载完整说明，再按说明执行。\n\n");
    }
    prompt
}

/// 工具摘要只取第一句（兼容中英文句号），并限制长度，避免把完整描述重复塞进系统提示。
fn tool_summary(description: &str) -> String {
    let line = description.lines().next().unwrap_or("").trim();
    let sentence = line.split('。').next().unwrap_or(line);
    let sentence = match sentence.find(". ") {
        Some(index) => &sentence[..index],
        None => sentence,
    };
    let sentence = sentence.trim().trim_end_matches('.');
    if sentence.chars().count() > 140 {
        let mut out: String = sentence.chars().take(137).collect();
        out.push_str("...");
        out
    } else {
        sentence.to_owned()
    }
}

fn build_provider_messages(inner: &KernelInner, state: &KernelState) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    for record in &state.entries {
        match record.kind.as_str() {
            "compaction" => {
                if let Some(summary) = &record.summary {
                    messages.push(ChatMessage::User {
                        parts: vec![UserPart::Text(format!(
                            "以下是之前对话的压缩摘要，请将其作为上下文继续：\n{}",
                            summary
                        ))],
                    });
                }
            }
            _ => {
                if let Some(message) = message_to_chat(&record.message) {
                    messages.push(message);
                }
            }
        }
    }
    let _ = inner;
    messages
}

fn message_to_chat(message: &Value) -> Option<ChatMessage> {
    let role = message.get("role").and_then(Value::as_str).unwrap_or("");
    match role {
        "user" => {
            let mut parts = Vec::new();
            match message.get("content") {
                Some(Value::String(text)) => parts.push(UserPart::Text(text.clone())),
                Some(Value::Array(items)) => {
                    for item in items {
                        match item.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text" => {
                                if let Some(text) = item.get("text").and_then(Value::as_str) {
                                    parts.push(UserPart::Text(text.to_owned()));
                                }
                            }
                            "image" => {
                                let media_type = item
                                    .get("mediaType")
                                    .or_else(|| item.get("media_type"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("image/png")
                                    .to_owned();
                                if let Some(data) = item.get("data").and_then(Value::as_str) {
                                    parts.push(UserPart::Image { media_type, data_base64: data.to_owned() });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            Some(ChatMessage::User { parts })
        }
        "assistant" => {
            let mut parts = Vec::new();
            if let Some(items) = message.get("content").and_then(Value::as_array) {
                for item in items {
                    match item.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(text) =
                                item.get("text").and_then(Value::as_str).filter(|text| !text.is_empty())
                            {
                                parts.push(AssistantPart::Text(text.to_owned()));
                            }
                        }
                        "thinking" => {
                            if let Some(text) =
                                item.get("thinking").and_then(Value::as_str).filter(|text| !text.is_empty())
                            {
                                parts.push(AssistantPart::Thinking(text.to_owned()));
                            }
                        }
                        "toolCall" => {
                            let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                            let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                            let input = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
                            if !name.is_empty() {
                                parts.push(AssistantPart::ToolUse(ToolUse { id, name, input }));
                            }
                        }
                        _ => {}
                    }
                }
            }
            if parts.is_empty() {
                return None;
            }
            Some(ChatMessage::Assistant { parts })
        }
        "toolResult" => {
            let tool_use_id = message.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned();
            let content = message
                .get("content")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .or_else(|| message.get("content").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            let is_error = message.get("isError").and_then(Value::as_bool).unwrap_or(false);
            Some(ChatMessage::Tool { tool_use_id, content, is_error })
        }
        _ => None,
    }
}

fn execute_tool_call(inner: &KernelInner, call: &ToolUse, cancel: &Arc<AtomicBool>) -> ToolOutput {
    let mut input = call.input.clone();
    if let Some(backend) = &inner.config.backend {
        match backend.pre_tool_use(&inner.config.conversation_id, &call.id, &call.name, &input) {
            Ok(Some(updated)) => input = updated,
            Ok(None) => {}
            Err(reason) => return ToolOutput::error(reason),
        }
    }
    if needs_approval(&call.name) {
        let approved = request_approval(inner, &call.name, &call.id, &input, cancel);
        if !approved {
            return ToolOutput::error("Just Agent：用户或权限策略拒绝了该工具调用");
        }
    }
    let cwd = inner
        .config
        .workspace_root
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut output = if let Some(output) =
        tools::execute_builtin(&call.name, &input, &cwd, inner.config.pwsh.as_ref(), cancel)
    {
        output
    } else {
        match execute_non_builtin(inner, &call.name, &call.id, &input) {
            Some(output) => output,
            None => ToolOutput::error(format!("未知工具：{}", call.name)),
        }
    };
    if let Some(backend) = &inner.config.backend {
        if let Some(extra) = backend.post_tool_use(
            &inner.config.conversation_id,
            &call.id,
            &call.name,
            &input,
            &output.content,
            output.is_error,
        ) {
            if !extra.trim().is_empty() {
                output.content.push_str("\n\n[Hook additional context]\n");
                output.content.push_str(&extra);
            }
        }
    }
    output
}

fn execute_non_builtin(
    inner: &KernelInner,
    name: &str,
    _tool_call_id: &str,
    input: &Value,
) -> Option<ToolOutput> {
    let call = ToolUse { id: _tool_call_id.to_owned(), name: name.to_owned(), input: input.clone() };
    match call.name.as_str() {
        "skill" => Some(execute_skill(inner, input)),
        "task" => {
            let Some(backend) = &inner.config.backend else {
                return Some(ToolOutput::error("当前宿主未提供子代理能力"));
            };
            if !backend.has_task() {
                return Some(ToolOutput::error("当前宿主未提供子代理能力"));
            }
            let description = input.get("description").and_then(Value::as_str).unwrap_or("");
            let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
            let subagent_type = input.get("subagent_type").and_then(Value::as_str);
            match backend.task(&inner.config.conversation_id, description, prompt, subagent_type) {
                Ok(text) => Some(ToolOutput::ok(text)),
                Err(message) => Some(ToolOutput::error(message)),
            }
        }
        "todowrite" => {
            let Some(backend) = &inner.config.backend else {
                return Some(ToolOutput::error("当前宿主未提供待办能力"));
            };
            if !backend.has_todowrite() {
                return Some(ToolOutput::error("当前宿主未提供待办能力"));
            }
            let todos = input.get("todos").cloned().unwrap_or(Value::Null);
            match backend.todowrite(&inner.config.conversation_id, &todos) {
                Ok(text) => Some(ToolOutput::ok(text)),
                Err(message) => Some(ToolOutput::error(message)),
            }
        }
        name if name.starts_with("mcp__") => Some(execute_mcp_tool(inner, name, input)),
        name if name.starts_with("flow_dispatch_") => {
            Some(execute_flow_dispatch(inner, name, _tool_call_id, input))
        }
        other => Some(
            match inner
                .config
                .backend
                .as_ref()
                .and_then(|backend| backend.call_extra(&inner.config.conversation_id, other, input))
            {
                Some(Ok(text)) => ToolOutput::ok(text),
                Some(Err(message)) => ToolOutput::error(message),
                None => return None,
            },
        ),
    }
}

fn execute_flow_dispatch(inner: &KernelInner, name: &str, tool_call_id: &str, input: &Value) -> ToolOutput {
    let Some(env) = &inner.flow_env else {
        return ToolOutput::error("当前回合没有工作流桥绑定，无法分发");
    };
    let target = input.get("target_name").and_then(Value::as_str).unwrap_or("");
    let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
    let sequence = inner.flow_dispatch_seq.fetch_add(1, Ordering::SeqCst) + 1;
    match flow::dispatch(env, name, tool_call_id, sequence, target, prompt) {
        Ok(data) => ToolOutput::ok(json!({"ok": true, "tool": name, "data": data}).to_string()),
        Err(error) => ToolOutput::error(
            json!({
                "ok": false,
                "tool": name,
                "error": {"code": error.code, "message": error.message},
                "errors": error.errors
            })
            .to_string(),
        ),
    }
}

fn execute_skill(inner: &KernelInner, input: &Value) -> ToolOutput {
    let Some(name) = input.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty())
    else {
        return ToolOutput::error("缺少参数 name");
    };
    let skills = match skill_bindings(inner) {
        Ok(skills) => skills,
        Err(message) => return ToolOutput::error(format!("读取技能目录失败：{message}")),
    };
    let Some(skill) = skills.iter().find(|skill| skill.name == name) else {
        let available: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        return ToolOutput::error(format!(
            "未找到可调用的技能「{name}」。可用技能：{}",
            if available.is_empty() { "（无）".to_owned() } else { available.join(", ") }
        ));
    };
    match fs::read_to_string(&skill.entry_path) {
        Ok(text) => {
            let base = skill
                .entry_path
                .parent()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            ToolOutput::ok(format!("技能：{}\n基目录：{}\n\n{}", skill.name, base, text))
        }
        Err(err) => ToolOutput::error(format!("读取技能 {} 失败：{err}", skill.name)),
    }
}

fn needs_approval(tool_name: &str) -> bool {
    !matches!(tool_name, "read" | "grep" | "skill")
}

fn request_approval(
    inner: &KernelInner,
    tool_name: &str,
    tool_call_id: &str,
    input: &Value,
    cancel: &Arc<AtomicBool>,
) -> bool {
    let id = format!("perm-{}", inner.interaction_seq.fetch_add(1, Ordering::SeqCst));
    let mut payload = json!({
        "justAgentPermission": 1,
        "toolName": tool_name,
        "toolCallId": tool_call_id,
        "toolInput": input
    });
    if let Some(path) = input.get("path").and_then(Value::as_str) {
        payload["path"] = json!(path);
    }
    if let Some(command) = input.get("command").or_else(|| input.get("script")).and_then(Value::as_str) {
        payload["command"] = json!(command.chars().take(500).collect::<String>());
    }
    let message = payload.to_string();
    let (tx, rx) = mpsc::channel();
    inner.interactions.lock().unwrap().insert(id.clone(), tx);
    emit_raw(
        inner,
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "confirm",
            "title": "Just Agent 权限确认",
            "message": message
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(600);
    let approved = loop {
        if cancel.load(Ordering::SeqCst) {
            break false;
        }
        if Instant::now() >= deadline {
            break false;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(InteractionResponse::Confirmed(value)) => break value,
            Ok(InteractionResponse::Value(value)) => break value == "true" || value == "yes",
            Ok(InteractionResponse::Cancelled) => break false,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break false,
        }
    };
    inner.interactions.lock().unwrap().remove(&id);
    approved
}

// ===========================================================================
// 压缩
// ===========================================================================

fn estimate_context_tokens(config: &KernelConfig, state: &KernelState) -> u64 {
    let mut chars = 0usize;
    for record in &state.entries {
        match record.kind.as_str() {
            "compaction" => chars += record.summary.as_deref().unwrap_or("").chars().count(),
            _ => chars += record.message.to_string().chars().count(),
        }
    }
    chars += config.user_prompt.chars().count();
    (chars as u64 / 3).max(1)
}

fn settle_auto_compaction(inner: &KernelInner, cancel: &AtomicBool) {
    let (enabled, estimated, window, threshold) = {
        let state = inner.state.lock().unwrap();
        if !state.auto_compaction || state.entries.len() < 6 {
            return;
        }
        let threshold = state.auto_compaction_threshold.clamp(10, 95) as u64;
        let window = inner
            .config
            .settings
            .resolve_model(inner.config.workspace_id.as_deref(), None)
            .map(|resolved| resolved.model.context_window)
            .unwrap_or(128_000);
        (true, estimate_context_tokens(&inner.config, &state), window, threshold)
    };
    if !enabled || estimated * 100 < window as u64 * threshold {
        return;
    }
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    let _ = compact_now(inner, Some("上下文接近上限，请自动压缩较早的对话。"));
}

fn compact_now(inner: &KernelInner, custom: Option<&str>) -> Result<String, String> {
    let (messages, system_prompt, provider_config) = {
        let state = inner.state.lock().unwrap();
        if state.entries.len() < 4 {
            return Err("Nothing to compact".to_owned());
        }
        let provider_config = {
            let (provider, model) = resolve_model_profile(inner)?;
            let api_key = match provider.api_key_ref.as_ref() {
                Some(CredentialRef::Environment { variable }) => {
                    std::env::var(variable).map_err(|_| format!("环境变量 {variable} 未设置，无法压缩"))?
                }
                Some(reference) => resolve_credential(reference)?,
                None => String::new(),
            };
            let api = match provider.api {
                ProviderApi::OpenAiCompletions => ApiKind::OpenAiChat,
                ProviderApi::OpenAiResponses => ApiKind::OpenAiResponses,
                ProviderApi::AnthropicMessages => ApiKind::AnthropicMessages,
            };
            ProviderConfig {
                api,
                base_url: provider.base_url,
                api_key,
                model_id: model.model_id,
                context_window: model.context_window,
                max_output_tokens: model.max_output_tokens,
                thinking_level: None,
            }
        };
        let messages = build_provider_messages(inner, &state);
        let system_prompt = "你负责压缩对话上下文。请把以下对话压缩成简洁、可继续工作的摘要，保留目标、已完成操作、关键文件路径、重要结论与未决事项；不要编造信息。".to_owned();
        (messages, system_prompt, provider_config)
    };
    emit_raw(
        inner,
        json!({"type": "compaction_start", "reason": if custom.is_some() { "manual" } else { "auto" }}),
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let summary_prompt =
        if let Some(custom) = custom { format!("额外的压缩要求：{custom}") } else { String::new() };
    let mut request_messages = messages;
    if !summary_prompt.is_empty() {
        request_messages.push(ChatMessage::User { parts: vec![UserPart::Text(summary_prompt)] });
    }
    let turn = stream_chat(&provider_config, &system_prompt, &request_messages, &[], &cancel, |_| {});
    match turn {
        Ok(turn) => {
            let summary: String = turn
                .parts
                .iter()
                .filter_map(|part| match part {
                    AssistantPart::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if summary.trim().is_empty() {
                emit_raw(
                    inner,
                    json!({"type": "compaction_end", "reason": "error", "errorMessage": "模型未返回摘要"}),
                );
                return Err("模型未返回压缩摘要".to_owned());
            }
            let mut state = inner.state.lock().unwrap();
            let keep_from = state.entries.len().saturating_sub(4);
            let kept: Vec<TranscriptRecord> = state.entries[keep_from..].to_vec();
            let id = format!("e{}", state.next_id);
            state.next_id += 1;
            let mut compacted = vec![TranscriptRecord {
                id: id.clone(),
                parent_id: None,
                kind: "compaction".to_owned(),
                message: Value::Null,
                summary: Some(summary.clone()),
            }];
            let mut parent = Some(id);
            for mut record in kept {
                record.parent_id = parent;
                parent = Some(record.id.clone());
                compacted.push(record);
            }
            state.leaf_id = parent;
            state.entries = compacted;
            let snapshot = clone_state(&state);
            persist_state(inner, &snapshot);
            drop(state);
            emit_raw(
                inner,
                json!({"type": "compaction_end", "reason": "manual", "result": {"summary": summary.chars().take(200).collect::<String>()}}),
            );
            Ok("压缩完成".to_owned())
        }
        Err(error) => {
            let message = error.to_string();
            emit_raw(inner, json!({"type": "compaction_end", "reason": "error", "errorMessage": message}));
            Err(message)
        }
    }
}
