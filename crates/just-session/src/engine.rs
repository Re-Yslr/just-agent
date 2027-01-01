//! 会话执行后端适配：原生 `just-kernel` 与旧 RPC 会话的统一包装。
//!
//! 编排器只依赖这里的 `EngineSupervisor`/`EngineSession`/`EngineRequestHandle`；
//! 应用默认使用原生内核，旧 pi RPC 仅在存量测试与迁移期可显式构造。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use just_kernel::{
    KernelConfig, KernelError, KernelResponse, KernelSession, KernelToolBackend,
    RequestHandle as KernelRequestHandle, StreamingBehavior as KernelStreaming,
};
use just_pi::{PiConfig, PiError, PiEvent, PiResponse, PiSession, RequestHandle as PiRequestHandle};
use just_settings::SettingsService;
use just_store::SqliteStore;

use crate::pi_supervisor::PiSupervisor;

/// 兼容旧动作名的错误别名。
pub type EngineError = PiError;
/// 兼容旧事件类型（内核事件与旧事件同构）。
pub type EngineEvent = PiEvent;
/// 兼容旧响应类型。
pub type EngineResponse = PiResponse;

/// 请求句柄：等待方拿到统一的旧形状响应。
pub struct EngineRequestHandle {
    inner: HandleInner,
}

enum HandleInner {
    Pi(PiRequestHandle),
    Kernel(KernelRequestHandle),
}

impl EngineRequestHandle {
    pub fn id(&self) -> &str {
        match &self.inner {
            HandleInner::Pi(handle) => handle.id(),
            HandleInner::Kernel(handle) => handle.id(),
        }
    }

    pub fn wait(self, timeout: Duration) -> Result<EngineResponse, EngineError> {
        match self.inner {
            HandleInner::Pi(handle) => handle.wait(timeout),
            HandleInner::Kernel(handle) => match handle.wait(timeout) {
                Ok(response) => Ok(kernel_response_to_pi(response)),
                Err(error) => Err(kernel_error_to_pi(error)),
            },
        }
    }

    pub fn wait_ok(self, timeout: Duration) -> Result<serde_json::Value, EngineError> {
        let response = self.wait(timeout)?;
        if response.success {
            Ok(response.data.unwrap_or(serde_json::Value::Null))
        } else {
            Err(PiError::CommandFailed {
                command: response.command.unwrap_or_default(),
                error: response.error.unwrap_or_else(|| "内核返回失败".to_owned()),
            })
        }
    }
}

/// 会话执行后端（可克隆，共享同一原生内核或同一 pi 会话）。
#[derive(Clone)]
pub enum EngineSession {
    Pi(Arc<PiSession>),
    Kernel(KernelSession),
}

impl EngineSession {
    pub fn is_running(&self) -> bool {
        match self {
            EngineSession::Pi(session) => session.is_running(),
            EngineSession::Kernel(session) => session.is_running(),
        }
    }

    pub fn ensure_started(&self) -> Result<(), EngineError> {
        match self {
            EngineSession::Pi(session) => session.ensure_started(),
            EngineSession::Kernel(session) => session.ensure_started().map_err(kernel_error_to_pi),
        }
    }

    pub fn next_event(&self, timeout: Duration) -> Result<EngineEvent, EngineError> {
        match self {
            EngineSession::Pi(session) => session.next_event(timeout),
            EngineSession::Kernel(session) => match session.next_event(timeout) {
                Ok(event) => Ok(EngineEvent::from_value(event.raw)),
                Err(error) => Err(kernel_error_to_pi(error)),
            },
        }
    }

    pub fn prompt(&self, message: impl Into<String>) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.prompt(message).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .prompt(message)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn prompt_streaming(
        &self,
        message: impl Into<String>,
        behavior: just_pi::StreamingBehavior,
    ) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.prompt_streaming(message, behavior).map(wrap_pi_handle),
            EngineSession::Kernel(session) => {
                let behavior = match behavior {
                    just_pi::StreamingBehavior::Steer => KernelStreaming::Steer,
                    just_pi::StreamingBehavior::FollowUp => KernelStreaming::FollowUp,
                };
                session
                    .prompt_streaming(message, behavior)
                    .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                    .map_err(kernel_error_to_pi)
            }
        }
    }

    pub fn abort(&self) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.abort().map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .abort()
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn set_model(&self, provider: &str, model_id: &str) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.set_model(provider, model_id).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .set_model(provider, model_id)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn set_thinking_level(&self, level: &str) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.set_thinking_level(level).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .set_thinking_level(level)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn set_auto_compaction(&self, enabled: bool) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.set_auto_compaction(enabled).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .set_auto_compaction(enabled)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    /// 同步自动压缩开关与阈值（原生内核立即生效；legacy 仅同步开关）。
    pub fn apply_compaction_settings(&self, enabled: bool, threshold_percent: u8) -> Result<(), EngineError> {
        match self {
            EngineSession::Pi(session) => {
                let handle = session.set_auto_compaction(enabled)?;
                let _ = handle.wait(Duration::from_millis(800));
                Ok(())
            }
            EngineSession::Kernel(session) => {
                session.set_auto_compaction_threshold(threshold_percent);
                let handle = session.set_auto_compaction(enabled).map_err(kernel_error_to_pi)?;
                let _ = handle.wait(Duration::from_millis(800));
                Ok(())
            }
        }
    }

    pub fn compact(&self, instructions: Option<&str>) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.compact(instructions).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .compact(instructions)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn respond_interaction(
        &self,
        id: &str,
        response: just_pi::InteractionResponse,
    ) -> Result<(), EngineError> {
        match self {
            EngineSession::Pi(session) => session.respond_interaction(id, response),
            EngineSession::Kernel(session) => {
                let response = match response {
                    just_pi::InteractionResponse::Value(value) => {
                        just_kernel::InteractionResponse::Value(value)
                    }
                    just_pi::InteractionResponse::Confirmed(value) => {
                        just_kernel::InteractionResponse::Confirmed(value)
                    }
                    just_pi::InteractionResponse::Cancelled => just_kernel::InteractionResponse::Cancelled,
                };
                session.respond_interaction(id, response).map_err(kernel_error_to_pi)
            }
        }
    }

    pub fn get_session_stats(&self) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.get_session_stats().map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .get_session_stats()
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn get_entries(&self, since: Option<&str>) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.get_entries(since).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .get_entries(since)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn get_state(&self) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.get_state().map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .get_state()
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn fork(&self, entry_id: &str) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.fork(entry_id).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .fork(entry_id)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn switch_session(&self, path: &str) -> Result<EngineRequestHandle, EngineError> {
        match self {
            EngineSession::Pi(session) => session.switch_session(path).map(wrap_pi_handle),
            EngineSession::Kernel(session) => session
                .switch_session(path)
                .map(|handle| EngineRequestHandle { inner: HandleInner::Kernel(handle) })
                .map_err(kernel_error_to_pi),
        }
    }

    pub fn shutdown(&self, timeout: Duration) -> Result<(), EngineError> {
        match self {
            EngineSession::Pi(session) => session.shutdown(timeout).map(|_| ()),
            EngineSession::Kernel(session) => session.shutdown(timeout).map_err(kernel_error_to_pi),
        }
    }
}

fn wrap_pi_handle(handle: PiRequestHandle) -> EngineRequestHandle {
    EngineRequestHandle { inner: HandleInner::Pi(handle) }
}

fn kernel_response_to_pi(response: KernelResponse) -> PiResponse {
    PiResponse::from_value(&response.raw).unwrap_or(PiResponse {
        id: response.id,
        command: response.command,
        success: response.success,
        data: response.data,
        error: response.error,
        raw: response.raw,
    })
}

/// 把内核错误映射为旧错误类型（供上层既有中文错误包装复用）。
pub fn kernel_error_to_pi(error: KernelError) -> EngineError {
    match error {
        KernelError::Timeout { request_id, waited_ms } => PiError::Timeout { request_id, waited_ms },
        KernelError::InvalidArgument(message) => PiError::InvalidArgument(message),
        KernelError::Closed => PiError::Closed,
        KernelError::QueueFull => PiError::QueueFull,
        other => PiError::CommandFailed { command: "kernel".to_owned(), error: other.to_string() },
    }
}

/// 原生内核装配器：只提供路径与一次性配置；进程内会话无需外部运行时。
#[derive(Clone)]
pub struct KernelSupervisor {
    data_dir: PathBuf,
    store: SqliteStore,
    settings: SettingsService,
}

impl KernelSupervisor {
    pub fn new(store: SqliteStore, settings: SettingsService, data_dir: impl Into<PathBuf>) -> Self {
        Self { data_dir: data_dir.into(), store, settings }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    pub fn prompts_dir(&self) -> PathBuf {
        self.data_dir.join("prompts")
    }

    pub fn session_file_for(&self, conversation_id: &str) -> PathBuf {
        self.sessions_dir().join(format!("session-{}.jsonl", hex_encode(conversation_id.as_bytes())))
    }

    pub fn write_prompt_file(&self, conversation_id: &str, text: &str) -> Result<PathBuf, String> {
        let dir = self.prompts_dir();
        fs::create_dir_all(&dir).map_err(|err| format!("创建提示词目录失败（{}）：{err}", dir.display()))?;
        let path = dir.join(format!("session-{}.md", hex_encode(conversation_id.as_bytes())));
        fs::write(&path, text.as_bytes())
            .map_err(|err| format!("写入提示词文件失败（{}）：{err}", path.display()))?;
        Ok(path)
    }

    /// 一次性隔离调用的配置（无工具、无会话文件、无子代理后端）。
    pub fn oneshot_config(&self, workspace_root: Option<&Path>) -> KernelConfig {
        KernelConfig {
            conversation_id: "oneshot".to_owned(),
            workspace_id: None,
            workspace_root: workspace_root.map(Path::to_path_buf),
            data_dir: self.data_dir.clone(),
            library_root: self.data_dir.join("skills"),
            session_file: None,
            user_prompt: String::new(),
            prompt_replace: false,
            store: self.store.clone(),
            settings: self.settings.clone(),
            pwsh: None,
            backend: None,
            oneshot: true,
            tools_enabled: false,
            extra_env: Vec::new(),
        }
    }
}

/// 执行后端装配器（原生或 legacy）。
#[derive(Clone)]
pub enum EngineSupervisor {
    Pi(PiSupervisor),
    Kernel(KernelSupervisor),
}

/// 一次引擎配置（原生内核配置或旧 RPC 配置）。
pub enum EngineConfig {
    Pi(PiConfig),
    Kernel(KernelConfig),
}

impl EngineSupervisor {
    pub fn is_native(&self) -> bool {
        matches!(self, EngineSupervisor::Kernel(_))
    }

    pub fn data_dir(&self) -> PathBuf {
        match self {
            EngineSupervisor::Pi(supervisor) => supervisor.data_dir().to_path_buf(),
            EngineSupervisor::Kernel(supervisor) => supervisor.data_dir().to_path_buf(),
        }
    }

    pub fn agent_dir(&self) -> Option<PathBuf> {
        match self {
            EngineSupervisor::Pi(supervisor) => supervisor.base_config().agent_dir.clone(),
            EngineSupervisor::Kernel(_) => None,
        }
    }

    pub fn session_file_for(&self, conversation_id: &str) -> PathBuf {
        match self {
            EngineSupervisor::Pi(supervisor) => supervisor.session_file_for(conversation_id),
            EngineSupervisor::Kernel(supervisor) => supervisor.session_file_for(conversation_id),
        }
    }

    pub fn write_prompt_file(&self, conversation_id: &str, text: &str) -> Result<PathBuf, String> {
        match self {
            EngineSupervisor::Pi(supervisor) => {
                supervisor.write_prompt_file(conversation_id, text).map_err(|err| err.to_string())
            }
            EngineSupervisor::Kernel(supervisor) => supervisor.write_prompt_file(conversation_id, text),
        }
    }

    pub fn polish_config(&self, workspace_root: Option<&Path>) -> EngineConfig {
        match self {
            EngineSupervisor::Pi(supervisor) => EngineConfig::Pi(supervisor.polish_config(workspace_root)),
            EngineSupervisor::Kernel(supervisor) => {
                EngineConfig::Kernel(supervisor.oneshot_config(workspace_root))
            }
        }
    }

    pub fn open_session(&self, config: EngineConfig) -> EngineSession {
        match config {
            EngineConfig::Pi(config) => match self {
                EngineSupervisor::Pi(supervisor) => {
                    EngineSession::Pi(Arc::new(supervisor.open_session(config)))
                }
                EngineSupervisor::Kernel(_) => {
                    unreachable!("legacy PiConfig must not be opened by native supervisor")
                }
            },
            EngineConfig::Kernel(config) => EngineSession::Kernel(KernelSession::new(config)),
        }
    }

    /// 构建给定对话的原生或旧引擎配置。
    #[allow(clippy::too_many_arguments)]
    pub fn build_conversation_config(
        &self,
        conversation_id: &str,
        workspace_id: Option<&str>,
        workspace_root: Option<&Path>,
        session_file: Option<&Path>,
        prompt_text: &str,
        prompt_replace: bool,
        pwsh: Option<just_platform_win::PwshService>,
        backend: Option<Arc<dyn KernelToolBackend>>,
        runtime_options: &crate::types::ConversationRuntimeOptions,
    ) -> Result<EngineConfig, String> {
        match self {
            EngineSupervisor::Kernel(supervisor) => Ok(EngineConfig::Kernel(KernelConfig {
                conversation_id: conversation_id.to_owned(),
                workspace_id: workspace_id.map(str::to_owned),
                workspace_root: workspace_root.map(Path::to_path_buf),
                data_dir: supervisor.data_dir.clone(),
                library_root: supervisor.data_dir.join("skills"),
                session_file: Some(match session_file {
                    Some(path) if !path.as_os_str().is_empty() => path.to_path_buf(),
                    _ => supervisor.session_file_for(conversation_id),
                }),
                user_prompt: prompt_text.to_owned(),
                prompt_replace,
                store: supervisor.store.clone(),
                settings: supervisor.settings.clone(),
                pwsh,
                backend,
                oneshot: false,
                tools_enabled: true,
                extra_env: runtime_options.env.clone(),
            })),
            EngineSupervisor::Pi(supervisor) => {
                let args = vec![
                    if prompt_replace { "--system-prompt" } else { "--append-system-prompt" }.to_owned(),
                    supervisor
                        .write_prompt_file(conversation_id, prompt_text)
                        .map_err(|err| err.to_string())?
                        .to_string_lossy()
                        .into_owned(),
                ];
                let config = supervisor
                    .build_config_with_session(
                        conversation_id,
                        session_file,
                        workspace_root,
                        &args,
                        &runtime_options.extensions,
                        &runtime_options.env,
                        &runtime_options.extra_args,
                    )
                    .map_err(|err| err.to_string())?;
                Ok(EngineConfig::Pi(config))
            }
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
