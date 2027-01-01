//! 进程外插件宿主：lazy 启动、JSONL 收发、请求超时、故障隔离与子进程回收。
//!
//! 每个插件一个子进程；stdout 只接受协议行，stderr 进入有界的诊断环。
//! 插件崩溃或挂起（请求超时）会把状态标记为 [`PluginState::Unhealthy`]，
//! 后续请求立即失败，只有显式 [`PluginHost::reload`] 之后才允许重新启动。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::contribution::Contribution;
use crate::manifest::{validate_manifest, DiscoveryOptions, PluginManifest};
use crate::protocol::{self, WireMessage};
use crate::registry::{ActionContext, ActionDispatch, ContributionRegistry, RegistryError};

/// 单行协议 JSON 的默认字节上限（不含结尾换行）。
pub const DEFAULT_MAX_PROTOCOL_LINE_BYTES: usize = 1024 * 1024;
/// stderr 单行保留的默认字节上限。
pub const DEFAULT_MAX_STDERR_LINE_BYTES: usize = 4 * 1024;
const TRUNCATED_STDERR_SUFFIX: &str = "…[已截断]";

/// 宿主的可调设置。
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// 单次请求的默认超时。超时即把插件标为 unhealthy。
    pub request_timeout: Duration,
    /// 关闭进程时先关 stdin 等它自己退出，超过这个时间再强杀。
    pub shutdown_grace: Duration,
    /// 每个插件 stderr 诊断环最多保留多少行。
    pub stderr_ring_capacity: usize,
    /// 允许加载的插件协议版本；默认只接受 1。可配置来拒绝别的版本。
    pub supported_protocols: Vec<u32>,
    /// 单行协议 JSON 的最大字节数（不含结尾换行）；超出视为协议错误并隔离插件。
    pub max_protocol_line_bytes: usize,
    /// 单行 stderr 最多保留的字节数；超出截断并附加“已截断”标记。
    pub max_stderr_line_bytes: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(5),
            shutdown_grace: Duration::from_millis(500),
            stderr_ring_capacity: 200,
            supported_protocols: vec![1],
            max_protocol_line_bytes: DEFAULT_MAX_PROTOCOL_LINE_BYTES,
            max_stderr_line_bytes: DEFAULT_MAX_STDERR_LINE_BYTES,
        }
    }
}

impl HostConfig {
    /// 默认设置。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置默认请求超时。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 设置允许的协议版本。
    pub fn with_supported_protocols(mut self, protocols: impl IntoIterator<Item = u32>) -> Self {
        self.supported_protocols = protocols.into_iter().collect();
        self
    }

    /// 设置单行协议 JSON 的最大字节数（不含结尾换行）。
    pub fn with_max_protocol_line_bytes(mut self, max_bytes: usize) -> Self {
        self.max_protocol_line_bytes = max_bytes;
        self
    }

    /// 设置单行 stderr 最多保留的字节数。
    pub fn with_max_stderr_line_bytes(mut self, max_bytes: usize) -> Self {
        self.max_stderr_line_bytes = max_bytes;
        self
    }
}

/// 插件的运行状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    /// 已发现但还没有启动（lazy 的初始态）。
    NotStarted,
    /// 进程在跑，协议可用。
    Running,
    /// 崩溃、超时或协议错误之后。下一次请求快速失败，只能显式 reload。
    Unhealthy { reason: String },
    /// 被 stop/shutdown 过，不会自动重启。
    Stopped,
}

impl PluginState {
    /// 是否 unhealthy。
    pub fn is_unhealthy(&self) -> bool {
        matches!(self, Self::Unhealthy { .. })
    }

    /// 是否正在运行。
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// 插件列表里的一行摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub protocol: u32,
    pub state: PluginState,
}

/// 宿主事件：订阅后能看到插件的 event / notification / 状态变化 / stderr。
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// 插件主动发出的结构化 event。
    Event { plugin_id: String, event: String, params: Value },
    /// 插件发来的无 id 通知（pi-gpui 的 method+params 写法也算这一类）。
    Notification { plugin_id: String, method: String, params: Value },
    /// 状态机变化。
    StateChanged { plugin_id: String, state: PluginState },
    /// stderr 的一行。
    Stderr { plugin_id: String, line: String },
    /// stdout 收到了不是协议 JSON 的行（被忽略，不杀进程）。
    ProtocolError { plugin_id: String, message: String },
}

/// 宿主错误。
#[derive(Debug, Clone, PartialEq)]
pub enum HostError {
    UnknownPlugin { plugin_id: String },
    DuplicatePlugin { plugin_id: String },
    UnsupportedProtocol { plugin_id: String, protocol: u32 },
    InvalidManifest { plugin_id: String, message: String },
    NoRun { plugin_id: String },
    Spawn { plugin_id: String, message: String },
    Timeout { plugin_id: String, method: String, timeout_ms: u64 },
    Unhealthy { plugin_id: String, reason: String },
    Crashed { plugin_id: String, code: Option<i32>, message: String },
    Stopped { plugin_id: String },
    Remote { plugin_id: String, code: String, message: String },
    Protocol { plugin_id: String, message: String },
    Io { plugin_id: String, message: String },
    Registry(RegistryError),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlugin { plugin_id } => write!(f, "未知插件 `{plugin_id}`"),
            Self::DuplicatePlugin { plugin_id } => write!(f, "插件 id `{plugin_id}` 重复"),
            Self::UnsupportedProtocol { plugin_id, protocol } => {
                write!(f, "插件 `{plugin_id}` 的协议版本 {protocol} 不受支持")
            }
            Self::InvalidManifest { plugin_id, message } => {
                write!(f, "插件 `{plugin_id}` 的清单无效：{message}")
            }
            Self::NoRun { plugin_id } => write!(f, "插件 `{plugin_id}` 没有可执行的 run 命令"),
            Self::Spawn { plugin_id, message } => {
                write!(f, "插件 `{plugin_id}` 启动失败：{message}")
            }
            Self::Timeout { plugin_id, method, timeout_ms } => {
                write!(f, "插件 `{plugin_id}` 的 `{method}` 请求超时（{timeout_ms} ms）")
            }
            Self::Unhealthy { plugin_id, reason } => {
                write!(f, "插件 `{plugin_id}` 状态 unhealthy：{reason}；请显式 reload")
            }
            Self::Crashed { plugin_id, code, message } => {
                write!(f, "插件 `{plugin_id}` 进程崩溃（code={code:?}）：{message}")
            }
            Self::Stopped { plugin_id } => write!(f, "插件 `{plugin_id}` 已停止"),
            Self::Remote { plugin_id, code, message } => {
                write!(f, "插件 `{plugin_id}` 返回错误 [{code}]：{message}")
            }
            Self::Protocol { plugin_id, message } => {
                write!(f, "插件 `{plugin_id}` 协议错误：{message}")
            }
            Self::Io { plugin_id, message } => write!(f, "插件 `{plugin_id}` I/O 错误：{message}"),
            Self::Registry(error) => write!(f, "贡献注册表错误：{error}"),
        }
    }
}

impl std::error::Error for HostError {}

/// 事件订阅：`recv_timeout` 只返回本插件的事件。
pub struct EventSubscription {
    receiver: mpsc::Receiver<HostEvent>,
    alive: Arc<AtomicBool>,
}

impl EventSubscription {
    /// 等一条事件，最长 `timeout`。
    pub fn recv_timeout(&self, timeout: Duration) -> Result<HostEvent, mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    /// 非阻塞取一条事件。
    pub fn try_recv(&self) -> Result<HostEvent, mpsc::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
    }
}

struct Subscriber {
    sender: mpsc::Sender<HostEvent>,
    alive: Arc<AtomicBool>,
}

/// 一个已发出、还没等待结果的请求句柄。
///
/// `request_async` 会立即返回它，调用线程可以在 `wait` 之前继续处理别的插件或 UI。
/// 丢弃句柄只会取消等待，不会杀插件；超时由句柄内部记录并在 `wait` 时触发。
pub struct PendingRequest {
    host: PluginHost,
    runtime: Arc<PluginRuntime>,
    process: Arc<Process>,
    id: u64,
    plugin_id: String,
    method: String,
    timeout: Duration,
    deadline: Instant,
    receiver: mpsc::Receiver<Result<Value, HostError>>,
    settled: AtomicBool,
}

impl PendingRequest {
    /// 宿主分配的数字请求 id（与协议 envelope 里的 `id` 一致）。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 目标插件 id。
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 协议 method。
    pub fn method(&self) -> &str {
        &self.method
    }

    fn expire(&self) -> HostError {
        self.process.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
        let timeout_ms = self.timeout.as_millis() as u64;
        let reason = format!("请求 `{}` 超时（{timeout_ms} ms）", self.method);
        self.host.mark_unhealthy(&self.runtime, self.process.generation, reason);
        self.host.reap_process(&self.process);
        HostError::Timeout { plugin_id: self.plugin_id.clone(), method: self.method.clone(), timeout_ms }
    }

    /// 非阻塞地取结果：`Ok(None)` 表示还在等。到 deadline 也会返回
    /// `Ok(Some(Err(HostError::Timeout)))` 并执行与 `wait` 相同的超时处理
    /// （移除 pending、mark_unhealthy、reap），不会让轮询的调用方永远等下去。
    pub fn try_recv(&self) -> Result<Option<Result<Value, HostError>>, mpsc::TryRecvError> {
        if self.settled.load(Ordering::SeqCst) {
            return Ok(None);
        }
        match self.receiver.try_recv() {
            Ok(result) => {
                self.settled.store(true, Ordering::SeqCst);
                Ok(Some(result))
            }
            Err(mpsc::TryRecvError::Empty) => {
                if Instant::now() >= self.deadline {
                    self.settled.store(true, Ordering::SeqCst);
                    Ok(Some(Err(self.expire())))
                } else {
                    Ok(None)
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.settled.store(true, Ordering::SeqCst);
                Ok(Some(Err(HostError::Unhealthy {
                    plugin_id: self.plugin_id.clone(),
                    reason: "等待响应时通道已关闭".to_string(),
                })))
            }
        }
    }

    /// 阻塞等待响应，最长到创建句柄时的超时。超时会把插件标为 unhealthy 并回收进程。
    pub fn wait(self) -> Result<Value, HostError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        match self.receiver.recv_timeout(remaining) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(self.expire()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(HostError::Unhealthy {
                plugin_id: self.plugin_id.clone(),
                reason: "等待响应时通道已关闭".to_string(),
            }),
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.process.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

struct RuntimeState {
    state: PluginState,
    process: Option<Arc<Process>>,
    generation: u64,
}

struct PluginRuntime {
    manifest: PluginManifest,
    inner: Mutex<RuntimeState>,
    subscribers: Mutex<Vec<Subscriber>>,
    stderr_ring: Mutex<VecDeque<String>>,
    stderr_capacity: usize,
    max_protocol_line_bytes: usize,
    max_stderr_line_bytes: usize,
}

impl PluginRuntime {
    fn new(manifest: PluginManifest, config: &HostConfig) -> Self {
        Self {
            manifest,
            inner: Mutex::new(RuntimeState { state: PluginState::NotStarted, process: None, generation: 0 }),
            subscribers: Mutex::new(Vec::new()),
            stderr_ring: Mutex::new(VecDeque::new()),
            stderr_capacity: config.stderr_ring_capacity,
            max_protocol_line_bytes: config.max_protocol_line_bytes,
            max_stderr_line_bytes: config.max_stderr_line_bytes,
        }
    }

    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn broadcast(&self, event: &HostEvent) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|subscriber| {
            subscriber.alive.load(Ordering::SeqCst) && subscriber.sender.send(event.clone()).is_ok()
        });
    }

    fn push_stderr(&self, line: String) {
        let mut ring = self.stderr_ring.lock().unwrap_or_else(|e| e.into_inner());
        if self.stderr_capacity > 0 {
            while ring.len() >= self.stderr_capacity {
                ring.pop_front();
            }
            ring.push_back(line);
        }
    }
}

struct Process {
    pid: u32,
    generation: u64,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, HostError>>>>,
    child: Mutex<Child>,
    alive: AtomicBool,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Process {
    fn fail_all_pending(&self, error: &HostError) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (_, sender) in pending.drain() {
            let _ = sender.send(Err(error.clone()));
        }
    }
}

struct HostShared {
    config: HostConfig,
    plugins: Mutex<HashMap<String, Arc<PluginRuntime>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

/// 进程外插件宿主。克隆它很便宜（共享同一个内部状态）。
#[derive(Clone)]
pub struct PluginHost {
    shared: Arc<HostShared>,
}

impl PluginHost {
    /// 创建空宿主（还没有任何插件）。
    pub fn new(config: HostConfig) -> Self {
        Self {
            shared: Arc::new(HostShared {
                config,
                plugins: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                closed: AtomicBool::new(false),
            }),
        }
    }

    /// 加入一个已发现的 manifest。不会启动进程。
    pub fn add_plugin(&self, manifest: PluginManifest) -> Result<(), HostError> {
        let discovery_options =
            DiscoveryOptions { supported_protocols: self.shared.config.supported_protocols.clone() };
        if !self.shared.config.supported_protocols.contains(&manifest.protocol) {
            return Err(HostError::UnsupportedProtocol {
                plugin_id: manifest.id.clone(),
                protocol: manifest.protocol,
            });
        }
        if let Err((_, message)) = validate_manifest(&manifest, &discovery_options) {
            return Err(HostError::InvalidManifest { plugin_id: manifest.id.clone(), message });
        }

        let mut plugins = self.shared.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let plugin_id = manifest.id.clone();
        if plugins.contains_key(&plugin_id) {
            return Err(HostError::DuplicatePlugin { plugin_id });
        }
        let runtime = Arc::new(PluginRuntime::new(manifest, &self.shared.config));
        plugins.insert(plugin_id, runtime);
        Ok(())
    }

    /// 批量加入 manifest，返回加入的数量。
    pub fn add_plugins<I>(&self, manifests: I) -> Result<usize, HostError>
    where
        I: IntoIterator<Item = PluginManifest>,
    {
        let mut count = 0;
        for manifest in manifests {
            self.add_plugin(manifest)?;
            count += 1;
        }
        Ok(count)
    }

    fn runtime(&self, plugin_id: &str) -> Result<Arc<PluginRuntime>, HostError> {
        self.shared
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| HostError::UnknownPlugin { plugin_id: plugin_id.to_string() })
    }

    /// 当前状态快照。
    pub fn state(&self, plugin_id: &str) -> Option<PluginState> {
        let runtime = self.runtime(plugin_id).ok()?;
        let inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        Some(inner.state.clone())
    }

    /// 插件的 pid（未启动/已回收则是 None）。
    pub fn pid(&self, plugin_id: &str) -> Option<u32> {
        let runtime = self.runtime(plugin_id).ok()?;
        let inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PluginState::Running {
            inner.process.as_ref().map(|process| process.pid)
        } else {
            None
        }
    }

    /// 插件的安装目录（plugin.json 所在目录）；未知插件返回 None。
    pub fn plugin_dir(&self, plugin_id: &str) -> Option<PathBuf> {
        self.runtime(plugin_id).ok().map(|runtime| runtime.manifest.dir.clone())
    }

    /// 宿主配置的默认单次请求超时。
    pub fn default_request_timeout(&self) -> Duration {
        self.shared.config.request_timeout
    }

    /// 已登记插件的摘要，按 id 排序。
    pub fn list_plugins(&self) -> Vec<PluginInfo> {
        let plugins = self.shared.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let mut infos: Vec<PluginInfo> = plugins
            .values()
            .map(|runtime| {
                let state = runtime.inner.lock().unwrap_or_else(|e| e.into_inner()).state.clone();
                PluginInfo {
                    id: runtime.manifest.id.clone(),
                    name: runtime.manifest.name.clone(),
                    version: runtime.manifest.version.clone(),
                    protocol: runtime.manifest.protocol,
                    state,
                }
            })
            .collect();
        infos.sort_by(|a, b| a.id.cmp(&b.id));
        infos
    }

    /// stderr 诊断环的当前内容（旧到新）。
    pub fn stderr_lines(&self, plugin_id: &str) -> Vec<String> {
        match self.runtime(plugin_id) {
            Ok(runtime) => {
                runtime.stderr_ring.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
            }
            Err(_) => Vec::new(),
        }
    }

    /// 订阅一个插件的事件。订阅者不会阻塞插件读取线程（发送失败会被丢弃）。
    pub fn subscribe(&self, plugin_id: &str) -> Result<EventSubscription, HostError> {
        let runtime = self.runtime(plugin_id)?;
        let (sender, receiver) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let mut subscribers = runtime.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|subscriber| subscriber.alive.load(Ordering::SeqCst));
        subscribers.push(Subscriber { sender, alive: Arc::clone(&alive) });
        Ok(EventSubscription { receiver, alive })
    }

    /// 发一个请求并等 response。默认超时取自 [`HostConfig::request_timeout`]。
    pub fn request(&self, plugin_id: &str, method: &str, params: Value) -> Result<Value, HostError> {
        let timeout = self.shared.config.request_timeout;
        self.request_with_timeout(plugin_id, method, params, timeout)
    }

    /// 发起一个请求并立即返回 [`PendingRequest`]，不阻塞调用线程。
    ///
    /// 启动进程（如果还没启动）和写出一行 JSON 在返回前完成；等待响应与超时处理
    /// 发生在 `PendingRequest::wait`。多个请求可以并发，id 由宿主分配并关联。
    pub fn request_async(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<PendingRequest, HostError> {
        let runtime = self.runtime(plugin_id)?;
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        let message = WireMessage::request(id, method, params);
        let encoded = encode_message(&message, plugin_id, self.shared.config.max_protocol_line_bytes)?;
        let process = self.ensure_started(&runtime)?;

        let (sender, receiver) = mpsc::channel();
        process.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, sender);

        if let Err(error) = write_encoded(&process, &encoded, plugin_id) {
            process.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            self.mark_unhealthy(&runtime, process.generation, format!("写入请求失败：{error}"));
            return Err(error);
        }

        Ok(PendingRequest {
            host: self.clone(),
            runtime,
            process,
            id,
            plugin_id: plugin_id.to_string(),
            method: method.to_string(),
            timeout,
            deadline: Instant::now() + timeout,
            receiver,
            settled: AtomicBool::new(false),
        })
    }

    /// 带单个请求超时的 `request`。多个线程可以并发调用，id 由宿主分配并关联。
    pub fn request_with_timeout(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, HostError> {
        self.request_async(plugin_id, method, params, timeout)?.wait()
    }

    /// 发一条无 id 的 notification（不等回复）。
    pub fn notify(&self, plugin_id: &str, method: &str, params: Value) -> Result<(), HostError> {
        let runtime = self.runtime(plugin_id)?;
        let message = WireMessage::notification(method, params);
        let encoded = encode_message(&message, plugin_id, self.shared.config.max_protocol_line_bytes)?;
        let process = self.ensure_started(&runtime)?;
        write_encoded(&process, &encoded, plugin_id)
    }

    /// 问插件要它当前的贡献列表（`get_contributions` 请求）。
    pub fn get_contributions(&self, plugin_id: &str) -> Result<Vec<Contribution>, HostError> {
        let value = self.request(plugin_id, "get_contributions", json!({}))?;
        let array = match value {
            Value::Array(items) => items,
            Value::Object(mut map) => match map.remove("contributions") {
                Some(Value::Array(items)) => items,
                _ => {
                    return Err(HostError::Protocol {
                        plugin_id: plugin_id.to_string(),
                        message: "get_contributions 响应缺少 contributions 数组".to_string(),
                    })
                }
            },
            _ => {
                return Err(HostError::Protocol {
                    plugin_id: plugin_id.to_string(),
                    message: "get_contributions 响应不是数组".to_string(),
                })
            }
        };
        serde_json::from_value::<Vec<Contribution>>(Value::Array(array)).map_err(|error| {
            HostError::Protocol {
                plugin_id: plugin_id.to_string(),
                message: format!("无法解析 get_contributions：{error}"),
            }
        })
    }

    /// 显式重载：回收旧进程并把状态置为 Stopped，下一次请求才会重新启动。
    /// 这是 unhealthy 之后唯一允许恢复的入口。
    pub fn reload(&self, plugin_id: &str) -> Result<(), HostError> {
        self.stop(plugin_id)
    }

    /// 停止一个插件的进程并置为 Stopped（不会自动重启）。
    pub fn stop(&self, plugin_id: &str) -> Result<(), HostError> {
        let runtime = self.runtime(plugin_id)?;
        let process = {
            let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state = PluginState::Stopped;
            inner.process.take()
        };
        if let Some(process) = process {
            process.alive.store(false, Ordering::SeqCst);
            process.fail_all_pending(&HostError::Stopped { plugin_id: plugin_id.to_string() });
            self.reap_process(&process);
        }
        runtime.broadcast(&HostEvent::StateChanged {
            plugin_id: plugin_id.to_string(),
            state: PluginState::Stopped,
        });
        Ok(())
    }

    /// 关闭宿主：停止所有插件并回收子进程。可重复调用。
    pub fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        let ids: Vec<String> = {
            let plugins = self.shared.plugins.lock().unwrap_or_else(|e| e.into_inner());
            plugins.keys().cloned().collect()
        };
        for id in ids {
            let _ = self.stop(&id);
        }
    }

    /// 按注册表的 action 路由：本地回调直接返回，否则把 route 发成请求。
    pub fn dispatch_action(
        &self,
        registry: &ContributionRegistry,
        contribution_id: &str,
        context: &ActionContext,
    ) -> Result<Value, HostError> {
        match registry.dispatch_action(contribution_id, context) {
            Ok(ActionDispatch::Handled(value)) => Ok(value),
            Ok(ActionDispatch::Routed(route)) => self.request(&route.plugin_id, &route.method, route.params),
            Err(error) => Err(HostError::Registry(error)),
        }
    }

    fn ensure_started(&self, runtime: &Arc<PluginRuntime>) -> Result<Arc<Process>, HostError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(HostError::Stopped { plugin_id: runtime.id().to_string() });
        }
        let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(HostError::Stopped { plugin_id: runtime.id().to_string() });
        }
        match &inner.state {
            PluginState::Running => {
                if let Some(process) = &inner.process {
                    return Ok(process.clone());
                }
            }
            PluginState::Unhealthy { reason } => {
                return Err(HostError::Unhealthy {
                    plugin_id: runtime.id().to_string(),
                    reason: reason.clone(),
                });
            }
            PluginState::NotStarted | PluginState::Stopped => {}
        }

        let generation = inner.generation.wrapping_add(1);
        let process = spawn_process(runtime, generation).inspect_err(|error| {
            inner.state = match error {
                HostError::NoRun { .. } => PluginState::Stopped,
                _ => PluginState::Unhealthy { reason: error.to_string() },
            };
        })?;
        inner.generation = generation;
        inner.process = Some(process.clone());
        inner.state = PluginState::Running;

        // 仍持有 inner 锁，直到 initialize 写入完成：其它线程在锁上等待，
        // 不会抢在 initialize 之前发出首个 request。
        let initialize = WireMessage::notification("initialize", initialize_params(runtime));
        if let Err(error) =
            write_message(&process, &initialize, runtime.id(), runtime.max_protocol_line_bytes)
        {
            let reason = format!("发送 initialize 失败：{error}");
            inner.state = PluginState::Unhealthy { reason: reason.clone() };
            drop(inner);
            process.alive.store(false, Ordering::SeqCst);
            runtime.broadcast(&HostEvent::StateChanged {
                plugin_id: runtime.id().to_string(),
                state: PluginState::Unhealthy { reason },
            });
            self.reap_process(&process);
            return Err(error);
        }
        runtime.broadcast(&HostEvent::StateChanged {
            plugin_id: runtime.id().to_string(),
            state: PluginState::Running,
        });
        drop(inner);

        Ok(process)
    }

    fn mark_unhealthy(&self, runtime: &Arc<PluginRuntime>, generation: u64, reason: String) -> bool {
        let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.generation != generation || !matches!(inner.state, PluginState::Running) {
            return false;
        }
        inner.state = PluginState::Unhealthy { reason: reason.clone() };
        let process = inner.process.clone();
        drop(inner);

        if let Some(process) = process {
            process.alive.store(false, Ordering::SeqCst);
            process.fail_all_pending(&HostError::Unhealthy {
                plugin_id: runtime.id().to_string(),
                reason: reason.clone(),
            });
            runtime.broadcast(&HostEvent::StateChanged {
                plugin_id: runtime.id().to_string(),
                state: PluginState::Unhealthy { reason },
            });
        }
        true
    }

    fn reap_process(&self, process: &Arc<Process>) {
        if let Some(stdin) = process.stdin.lock().unwrap_or_else(|e| e.into_inner()).take() {
            drop(stdin);
        }
        let deadline = Instant::now() + self.shared.config.shutdown_grace;
        loop {
            let exited = {
                let mut child = process.child.lock().unwrap_or_else(|e| e.into_inner());
                match child.try_wait() {
                    Ok(Some(_)) => true,
                    Ok(None) => false,
                    Err(_) => true,
                }
            };
            if exited {
                break;
            }
            if Instant::now() >= deadline {
                let mut child = process.child.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        process.alive.store(false, Ordering::SeqCst);
        let handles: Vec<JoinHandle<()>> =
            process.threads.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for HostShared {
    fn drop(&mut self) {
        let plugins: Vec<Arc<PluginRuntime>> =
            self.plugins.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for runtime in plugins {
            let process = {
                let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.state = PluginState::Stopped;
                inner.process.take()
            };
            if let Some(process) = process {
                let stdin = process.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
                drop(stdin);
                let deadline = Instant::now() + self.config.shutdown_grace;
                loop {
                    let exited = {
                        let mut child = process.child.lock().unwrap_or_else(|e| e.into_inner());
                        matches!(child.try_wait(), Ok(Some(_)) | Err(_))
                    };
                    if exited || Instant::now() >= deadline {
                        if !exited {
                            let mut child = process.child.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}

fn initialize_params(runtime: &PluginRuntime) -> Value {
    json!({
        "protocol": protocol::PROTOCOL_VERSION,
        "app": "just-agent",
        "plugin": {
            "id": runtime.manifest.id,
            "dir": runtime.manifest.dir.to_string_lossy(),
        },
        "settings": {},
    })
}

fn resolve_program(runtime: &PluginRuntime, program: &str) -> std::path::PathBuf {
    let is_path =
        program.contains('/') || program.contains('\\') || program.contains(':') || program.starts_with('.');
    if is_path {
        runtime.manifest.dir.join(program)
    } else {
        std::path::PathBuf::from(program)
    }
}

fn spawn_process(runtime: &Arc<PluginRuntime>, generation: u64) -> Result<Arc<Process>, HostError> {
    let manifest = &runtime.manifest;
    let run = manifest
        .run
        .as_ref()
        .filter(|run| !run.is_empty())
        .ok_or_else(|| HostError::NoRun { plugin_id: manifest.id.clone() })?;
    let program = resolve_program(runtime, &run[0]);

    let mut command = Command::new(&program);
    command
        .args(&run[1..])
        .current_dir(&manifest.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|error| HostError::Spawn {
        plugin_id: manifest.id.clone(),
        message: format!("{error}（program={}）", program.display()),
    })?;
    let stdin = child.stdin.take().ok_or_else(|| HostError::Spawn {
        plugin_id: manifest.id.clone(),
        message: "无法取得子进程 stdin".to_string(),
    })?;
    let stdout = child.stdout.take().ok_or_else(|| HostError::Spawn {
        plugin_id: manifest.id.clone(),
        message: "无法取得子进程 stdout".to_string(),
    })?;
    let stderr = child.stderr.take().ok_or_else(|| HostError::Spawn {
        plugin_id: manifest.id.clone(),
        message: "无法取得子进程 stderr".to_string(),
    })?;

    let process = Arc::new(Process {
        pid: child.id(),
        generation,
        stdin: Mutex::new(Some(stdin)),
        pending: Mutex::new(HashMap::new()),
        child: Mutex::new(child),
        alive: AtomicBool::new(true),
        threads: Mutex::new(Vec::new()),
    });

    let stdout_handle = {
        let runtime = runtime.clone();
        let process = process.clone();
        thread::Builder::new()
            .name(format!("just-plugin-stdout-{}", manifest.id))
            .spawn(move || stdout_loop(runtime, process, stdout))
            .map_err(|error| HostError::Spawn {
                plugin_id: manifest.id.clone(),
                message: format!("无法启动 stdout 线程：{error}"),
            })?
    };
    let stderr_handle = {
        let runtime = runtime.clone();
        let process = process.clone();
        thread::Builder::new()
            .name(format!("just-plugin-stderr-{}", manifest.id))
            .spawn(move || stderr_loop(runtime, process, stderr))
            .map_err(|error| HostError::Spawn {
                plugin_id: manifest.id.clone(),
                message: format!("无法启动 stderr 线程：{error}"),
            })?
    };
    let mut threads = process.threads.lock().unwrap_or_else(|e| e.into_inner());
    threads.push(stdout_handle);
    threads.push(stderr_handle);
    drop(threads);

    Ok(process)
}

fn stdout_loop(runtime: Arc<PluginRuntime>, process: Arc<Process>, stdout: ChildStdout) {
    let mut reader = BufReader::new(stdout);
    loop {
        let bytes = match read_protocol_line(&mut reader, runtime.max_protocol_line_bytes) {
            Ok(BoundedLine::Eof) => break,
            Ok(BoundedLine::TooLong) => {
                protocol_line_too_long(
                    &runtime,
                    &process,
                    format!("stdout 协议行超过上限 {} 字节", runtime.max_protocol_line_bytes),
                );
                return;
            }
            Ok(BoundedLine::Line(bytes)) => bytes,
            Err(_) => break,
        };
        let line = String::from_utf8_lossy(&bytes);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match protocol::parse_line(line) {
            Ok(WireMessage::Response { id, result }) => {
                if let Some(sender) = process.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                    let _ = sender.send(Ok(result));
                }
            }
            Ok(WireMessage::Error { id, error }) => {
                if let Some(sender) = process.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                    let _ = sender.send(Err(HostError::Remote {
                        plugin_id: runtime.manifest.id.clone(),
                        code: error.code,
                        message: error.message,
                    }));
                }
            }
            Ok(WireMessage::Event { event, params }) => {
                runtime.broadcast(&HostEvent::Event { plugin_id: runtime.manifest.id.clone(), event, params })
            }
            Ok(WireMessage::Notification { method, params }) => runtime.broadcast(&HostEvent::Notification {
                plugin_id: runtime.manifest.id.clone(),
                method,
                params,
            }),
            Ok(WireMessage::Request { id, method, params }) => {
                respond_to_plugin_request(&runtime, &process, id, &method, &params);
            }
            Err(message) => runtime
                .broadcast(&HostEvent::ProtocolError { plugin_id: runtime.manifest.id.clone(), message }),
        }
    }
    process_exited(&runtime, &process);
}

fn respond_to_plugin_request(
    runtime: &PluginRuntime,
    process: &Arc<Process>,
    id: u64,
    method: &str,
    _params: &Value,
) {
    let message = if method == "host.ping" {
        WireMessage::response(id, json!({ "ok": true }))
    } else {
        WireMessage::error(id, "method_not_found", format!("宿主不支持来自插件的请求：{method}"))
    };
    let _ = write_message(process, &message, runtime.id(), runtime.max_protocol_line_bytes);
}

fn process_exited(runtime: &Arc<PluginRuntime>, process: &Arc<Process>) {
    if !process.alive.swap(false, Ordering::SeqCst) {
        return;
    }
    let wait_started = Instant::now();
    let code = loop {
        let mut child = process.child.lock().unwrap_or_else(|e| e.into_inner());
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {}
            Err(_) => break None,
        }
        drop(child);
        if wait_started.elapsed() > Duration::from_millis(300) {
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };

    let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.generation != process.generation || inner.state != PluginState::Running {
        return;
    }
    let reason = format!("插件进程意外退出（code={code:?}）");
    inner.state = PluginState::Unhealthy { reason: reason.clone() };
    drop(inner);

    process.fail_all_pending(&HostError::Crashed {
        plugin_id: runtime.id().to_string(),
        code,
        message: "插件进程退出，未完成请求被取消".to_string(),
    });
    runtime.broadcast(&HostEvent::StateChanged {
        plugin_id: runtime.id().to_string(),
        state: PluginState::Unhealthy { reason },
    });
}

fn stderr_loop(runtime: Arc<PluginRuntime>, process: Arc<Process>, stderr: ChildStderr) {
    let mut reader = BufReader::new(stderr);
    loop {
        let (bytes, truncated) = match read_stderr_line(&mut reader, runtime.max_stderr_line_bytes) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => break,
        };
        let mut line = decode_stderr_line(&bytes).trim_end_matches('\r').to_string();
        if truncated {
            line.push_str(TRUNCATED_STDERR_SUFFIX);
        }
        runtime.push_stderr(line.clone());
        runtime.broadcast(&HostEvent::Stderr { plugin_id: runtime.id().to_string(), line });
    }
    let _ = &process;
}

fn encode_message(message: &WireMessage, plugin_id: &str, max_bytes: usize) -> Result<Vec<u8>, HostError> {
    let line = message.to_line();
    let content_len = line.strip_suffix('\n').map(str::len).unwrap_or(line.len());
    if content_len > max_bytes {
        return Err(HostError::Protocol {
            plugin_id: plugin_id.to_string(),
            message: format!("协议消息 {content_len} 字节超过上限 {max_bytes} 字节"),
        });
    }
    Ok(line.into_bytes())
}

fn write_message(
    process: &Arc<Process>,
    message: &WireMessage,
    plugin_id: &str,
    max_bytes: usize,
) -> Result<(), HostError> {
    let encoded = encode_message(message, plugin_id, max_bytes)?;
    write_encoded(process, &encoded, plugin_id)
}

fn write_encoded(process: &Arc<Process>, bytes: &[u8], plugin_id: &str) -> Result<(), HostError> {
    let mut guard = process.stdin.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stdin) = guard.as_mut() else {
        return Err(HostError::Stopped { plugin_id: plugin_id.to_string() });
    };
    stdin
        .write_all(bytes)
        .and_then(|()| stdin.flush())
        .map_err(|error| HostError::Io { plugin_id: plugin_id.to_string(), message: error.to_string() })
}

enum BoundedLine {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

/// 按 LF 读取一行并限制字节数；超限时不继续缓存，由调用方隔离插件。
fn read_protocol_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> std::io::Result<BoundedLine> {
    let mut buffer = Vec::new();
    loop {
        let (consume_len, finished) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                return Ok(if buffer.is_empty() { BoundedLine::Eof } else { BoundedLine::Line(buffer) });
            }
            match available.iter().position(|byte| *byte == b'\n') {
                Some(position) => {
                    if buffer.len().saturating_add(position) > max_bytes {
                        return Ok(BoundedLine::TooLong);
                    }
                    buffer.extend_from_slice(&available[..position]);
                    (position + 1, true)
                }
                None => {
                    if buffer.len().saturating_add(available.len()) > max_bytes {
                        return Ok(BoundedLine::TooLong);
                    }
                    buffer.extend_from_slice(available);
                    (available.len(), false)
                }
            }
        };
        reader.consume(consume_len);
        if finished {
            return Ok(BoundedLine::Line(buffer));
        }
    }
}

/// 按 LF 读取 stderr 一行；超过上限的部分只丢弃、不缓存，返回是否被截断。
fn read_stderr_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<(Vec<u8>, bool)>> {
    let mut buffer = Vec::new();
    let mut truncated = false;
    loop {
        let (consume_len, finished) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                return Ok(if buffer.is_empty() && !truncated { None } else { Some((buffer, truncated)) });
            }
            match available.iter().position(|byte| *byte == b'\n') {
                Some(position) => {
                    if !truncated {
                        let room = max_bytes.saturating_sub(buffer.len());
                        if position > room {
                            buffer.extend_from_slice(&available[..room]);
                            truncated = true;
                        } else {
                            buffer.extend_from_slice(&available[..position]);
                        }
                    }
                    (position + 1, true)
                }
                None => {
                    if !truncated {
                        let room = max_bytes.saturating_sub(buffer.len());
                        if available.len() > room {
                            buffer.extend_from_slice(&available[..room]);
                            truncated = true;
                        } else {
                            buffer.extend_from_slice(available);
                        }
                    }
                    (available.len(), false)
                }
            }
        };
        reader.consume(consume_len);
        if finished {
            return Ok(Some((buffer, truncated)));
        }
    }
}

fn decode_stderr_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// stdout 出现超长协议行：立即失败所有待处理请求并把该插件代际隔离为 unhealthy。
fn protocol_line_too_long(runtime: &Arc<PluginRuntime>, process: &Arc<Process>, reason: String) {
    let error = HostError::Protocol { plugin_id: runtime.id().to_string(), message: reason.clone() };
    let marked = {
        let mut inner = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.generation == process.generation && matches!(inner.state, PluginState::Running) {
            inner.state = PluginState::Unhealthy { reason: reason.clone() };
            true
        } else {
            false
        }
    };
    if marked {
        process.alive.store(false, Ordering::SeqCst);
        runtime.broadcast(&HostEvent::StateChanged {
            plugin_id: runtime.id().to_string(),
            state: PluginState::Unhealthy { reason },
        });
    }
    process.fail_all_pending(&error);
    if marked {
        process.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Ok(mut child) = process.child.lock() {
            let _ = child.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::discover_plugins;
    use std::path::Path;

    #[test]
    fn dropped_subscriptions_are_pruned_for_reuse() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("fixtures").join("plugins");
        let catalog = discover_plugins(&root);
        let host = PluginHost::new(HostConfig::default());
        host.add_plugins(catalog.plugins).expect("fixture plugins");
        let runtime = host.runtime("echo").expect("echo runtime");

        for _ in 0..16 {
            let subscription = host.subscribe("echo").expect("subscribe");
            drop(subscription);
        }
        assert_eq!(
            runtime.subscribers.lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "each subscribe prunes previous dead senders instead of accumulating them"
        );
        let active = host.subscribe("echo").expect("new subscription");
        assert_eq!(
            runtime.subscribers.lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "the dropped sender is pruned before the active one is added"
        );
        drop(active);
        let active = host.subscribe("echo").expect("another subscription");
        assert_eq!(runtime.subscribers.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
        host.request("echo", "emit", serde_json::json!({"value": 1})).expect("emit");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match active.try_recv() {
                Ok(HostEvent::Event { event, .. }) if event == "echo.emitted" => break,
                Ok(_) => {}
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("active subscription did not receive event: {error}"),
            }
        }
        drop(active);
        host.shutdown();
    }
}
