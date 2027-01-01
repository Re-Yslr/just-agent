//! PiSession：一个会话一个 pi --mode rpc 子进程的 RPC 桥与生命周期管理。
//!
//! - lazy spawn：PiSession::new 不启动进程，首次 ensure_started / request 才 spawn。
//! - 请求：每条命令带唯一 id，response 按 id 异步对应到 RequestHandle；可并发多个。
//! - 事件：reader 线程持续读 stdout（只按 LF 切 JSONL），经有界事件队列交付 PiEvent；
//!   队列满时 reader 阻塞形成对子进程的背压，并按批把连续文本 delta 合帧。
//! - stderr：进有界 StderrRing，不当作协议。
//! - 生命周期：shutdown 先关 stdin，等 timeout，超时再 TerminateJobObject 杀整棵树；
//!   Windows Job Object（KILL_ON_JOB_CLOSE）保证子进程树不残留。
//! - 异常退出：PiEventKind::ProcessExited + pending 请求的 PiError::ProcessExited；
//!   同一会话文件可用 ensure_started / restart 重开。

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::{timeout_ms, PiError};
use crate::event::{MessageDelta, PiEvent, PiEventKind, ProcessExit};
use crate::interaction::{InteractionRequest, InteractionResponse};
use crate::job_object::JobObject;
use crate::jsonl::{DecodedLine, JsonlDecoder};
use crate::protocol::{PiResponse, StreamingBehavior};
use crate::stderr::{StderrRing, StderrSnapshot};

/// 事件队列默认容量（条）。满时 reader 线程阻塞 = 对 pi 的 stdout 背压。
pub const DEFAULT_EVENT_CAPACITY: usize = 1024;
/// 命令写队列默认容量（条）。满时 request 返回 PiError::QueueFull。
pub const DEFAULT_COMMAND_QUEUE_CAPACITY: usize = 64;
/// stderr 环形诊断默认字节数。
pub const DEFAULT_STDERR_RING_BYTES: usize = 16 * 1024;
/// 单条 JSONL 记录默认最大字节数（64 MiB）；0 表示不限。
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
/// 推荐 shutdown 等待时间：契约要求关闭会话 3 秒内释放整棵子进程树。
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// pi 子进程的启动配置。可在字段上直接改，也有 builder 方法。
#[derive(Debug, Clone)]
pub struct PiConfig {
    /// node 可执行文件（绝对路径或 PATH 上的名字）。
    pub node: PathBuf,
    /// pi CLI 的入口 JS（.../dist/bundle/cli.js）。作为 node 的第一个参数。
    pub pi_cli: PathBuf,
    /// 子进程工作目录（pi 的 cwd）。
    pub cwd: Option<PathBuf>,
    /// --agent-dir：配置/认证/资源目录（PI_CODING_AGENT_DIR）。
    pub agent_dir: Option<PathBuf>,
    /// --session-dir：会话存储目录。
    pub session_dir: Option<PathBuf>,
    /// --session：要打开（或重开）的会话文件路径。
    pub session_file: Option<PathBuf>,
    /// 追加在协议参数之后的额外 CLI 参数。
    pub extra_args: Vec<String>,
    /// 追加的环境变量（继承当前进程环境）。
    pub env: Vec<(String, String)>,
    /// 有界事件队列容量（条）。0 用默认。
    pub event_capacity: usize,
    /// 命令写队列容量（条）。0 用默认。
    pub command_queue_capacity: usize,
    /// stderr 环形缓冲容量（字节）。0 用默认。
    pub stderr_ring_bytes: usize,
    /// 单条 JSONL 最大字节数。0 表示不限。
    pub max_line_bytes: usize,
}

impl PiConfig {
    /// 最小配置：node 可执行文件 + pi CLI JS 入口。
    pub fn new(node: impl Into<PathBuf>, pi_cli: impl Into<PathBuf>) -> Self {
        Self {
            node: node.into(),
            pi_cli: pi_cli.into(),
            cwd: None,
            agent_dir: None,
            session_dir: None,
            session_file: None,
            extra_args: Vec::new(),
            env: Vec::new(),
            event_capacity: DEFAULT_EVENT_CAPACITY,
            command_queue_capacity: DEFAULT_COMMAND_QUEUE_CAPACITY,
            stderr_ring_bytes: DEFAULT_STDERR_RING_BYTES,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
        }
    }

    /// 从 stage-pi-runtime.ps1 的运行时根（默认 .runtime/pi）推导路径。
    ///
    /// 约定：<root>/node/node.exe 与
    /// <root>/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js。
    pub fn from_runtime_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        let node = root.join("node").join("node.exe");
        let pi_cli = root
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-coding-agent")
            .join("dist")
            .join("bundle")
            .join("cli.js");
        Self::new(node, pi_cli)
    }

    /// 设置 cwd。
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// 设置 --agent-dir。
    pub fn with_agent_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.agent_dir = Some(dir.into());
        self
    }

    /// 设置 --session-dir。
    pub fn with_session_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.session_dir = Some(dir.into());
        self
    }

    /// 设置 --session（会话文件路径）。
    pub fn with_session_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.session_file = Some(file.into());
        self
    }

    /// 追加额外 CLI 参数。
    pub fn with_extra_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.extra_args.extend(args.into_iter().map(Into::into));
        self
    }

    /// 构造传给 node 的参数（不含 node 本体）：先 pi_cli，再 --mode rpc，再各配置项。
    pub fn to_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        args.push(self.pi_cli.clone().into_os_string());
        args.push(OsString::from("--mode"));
        args.push(OsString::from("rpc"));
        if let Some(dir) = &self.agent_dir {
            args.push(OsString::from("--agent-dir"));
            args.push(dir.clone().into_os_string());
        }
        if let Some(dir) = &self.session_dir {
            args.push(OsString::from("--session-dir"));
            args.push(dir.clone().into_os_string());
        }
        if let Some(file) = &self.session_file {
            args.push(OsString::from("--session"));
            args.push(file.clone().into_os_string());
        }
        for extra in &self.extra_args {
            args.push(OsString::from(extra));
        }
        args
    }
}

/// PiSession 的生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// 还没 spawn 过。
    NotStarted,
    /// 有运行中的 pi 子进程。
    Running,
    /// shutdown 正等待子进程退出（不再接受新请求）。
    Stopping,
    /// 子进程已退出（正常、异常或被关闭）。
    Stopped,
}

/// shutdown 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownReport {
    /// 子进程的退出信息（若已退出）。
    pub exit: Option<ProcessExit>,
    /// 是否因为等待超时被 TerminateJobObject 强制结束（以及随后等待到退出）。
    pub forced: bool,
    /// 调用时本来就没有运行中的进程。
    pub already_stopped: bool,
    /// 从调用到返回的耗时。
    pub elapsed: Duration,
}

#[derive(Debug)]
enum WriterMessage {
    Line(String),
    Close,
}

struct PendingEntry {
    generation: u64,
    tx: SyncSender<Result<PiResponse, PiError>>,
}

struct InteractionEntry {
    generation: u64,
    request: InteractionRequest,
}

struct StateData {
    phase: SessionState,
    generation: u64,
    pid: Option<u32>,
    writer_tx: Option<SyncSender<WriterMessage>>,
    job: Option<JobObject>,
    exit: Option<ProcessExit>,
}

struct Inner {
    config: PiConfig,
    state: Mutex<StateData>,
    state_cv: Condvar,
    event_tx: SyncSender<PiEvent>,
    event_rx: Mutex<Receiver<PiEvent>>,
    pending: Mutex<HashMap<String, PendingEntry>>,
    interactions: Mutex<Vec<InteractionEntry>>,
    stderr: StderrRing,
    next_request_id: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// 一个已发出请求的句柄：按 id 拿到对应的 response（可能迟到/超时）。
pub struct RequestHandle {
    id: String,
    rx: Receiver<Result<PiResponse, PiError>>,
}

impl RequestHandle {
    /// 这个请求的唯一 id（也写进了发的 JSON）。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 非阻塞取结果：还没有就返回 None。
    pub fn try_recv(&self) -> Option<Result<PiResponse, PiError>> {
        self.rx.try_recv().ok()
    }

    /// 阻塞等待 response，最多 timeout。超时返回 PiError::Timeout（请求仍可能稍后到）。
    pub fn wait(&self, timeout: Duration) -> Result<PiResponse, PiError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                Err(PiError::Timeout { request_id: self.id.clone(), waited_ms: timeout_ms(timeout) })
            }
            Err(RecvTimeoutError::Disconnected) => Err(PiError::Closed),
        }
    }

    /// 等 response，并把 success:true 的 data 取出来（success:false -> CommandFailed）。
    pub fn wait_ok(&self, timeout: Duration) -> Result<Value, PiError> {
        self.wait(timeout)?.into_result()
    }
}

/// 一个会话的 pi RPC 桥（纯库，无 UI 依赖）。
pub struct PiSession {
    inner: Arc<Inner>,
}

impl PiSession {
    /// 创建会话句柄。lazy：这里不会 spawn 任何进程。
    pub fn new(config: PiConfig) -> Self {
        let event_capacity =
            if config.event_capacity == 0 { DEFAULT_EVENT_CAPACITY } else { config.event_capacity };
        let stderr_capacity =
            if config.stderr_ring_bytes == 0 { DEFAULT_STDERR_RING_BYTES } else { config.stderr_ring_bytes };
        let (event_tx, event_rx) = mpsc::sync_channel(event_capacity.max(1));
        Self {
            inner: Arc::new(Inner {
                config,
                state: Mutex::new(StateData {
                    phase: SessionState::NotStarted,
                    generation: 0,
                    pid: None,
                    writer_tx: None,
                    job: None,
                    exit: None,
                }),
                state_cv: Condvar::new(),
                event_tx,
                event_rx: Mutex::new(event_rx),
                pending: Mutex::new(HashMap::new()),
                interactions: Mutex::new(Vec::new()),
                stderr: StderrRing::new(stderr_capacity),
                next_request_id: AtomicU64::new(0),
            }),
        }
    }

    /// 只读配置。
    pub fn config(&self) -> &PiConfig {
        &self.inner.config
    }

    /// 当前生命周期状态。
    pub fn state(&self) -> SessionState {
        lock(&self.inner.state).phase
    }

    /// 是否有运行中的子进程。
    pub fn is_running(&self) -> bool {
        self.state() == SessionState::Running
    }

    /// 最近一次进程退出的信息。
    pub fn exit_info(&self) -> Option<ProcessExit> {
        lock(&self.inner.state).exit.clone()
    }

    /// 取 stderr 环形诊断快照（有界）。
    pub fn stderr_snapshot(&self) -> StderrSnapshot {
        self.inner.stderr.snapshot()
    }

    /// 清空 stderr 环。
    pub fn clear_stderr(&self) {
        self.inner.stderr.clear();
    }

    /// 当前尚未回答的 dialog 型 InteractionRequest 快照。
    pub fn pending_interactions(&self) -> Vec<InteractionRequest> {
        lock(&self.inner.interactions).iter().map(|entry| entry.request.clone()).collect()
    }

    /// 按 id 读取一个待回答的 interaction（只读快照，不从待答列表移除）。
    ///
    /// 看完之后照常调用 respond_interaction 应答；take_interaction 不消费请求。
    pub fn take_interaction(&self, id: &str) -> Option<InteractionRequest> {
        lock(&self.inner.interactions)
            .iter()
            .find(|entry| entry.request.id == id)
            .map(|entry| entry.request.clone())
    }

    /// 回答一个 dialog 型 extension_ui_request：发送 extension_ui_response 到 stdin。
    ///
    /// 适用于 select / confirm / input / editor。未知或已应答的 id 返回 InvalidArgument。
    /// 只有成功放进写队列之后才从待答列表移除；QueueFull / Closed 时请求仍在，
    /// 调用方可以稍后重试 respond_interaction。
    pub fn respond_interaction(&self, id: &str, response: InteractionResponse) -> Result<(), PiError> {
        let mut text = serde_json::to_string(&response.to_value(id))
            .map_err(|e| PiError::Protocol(format!("序列化 extension_ui_response 失败：{e}")))?;
        text.push('\n');

        let state = lock(&self.inner.state);
        if state.phase != SessionState::Running {
            return Err(PiError::Closed);
        }
        let mut list = lock(&self.inner.interactions);
        let Some(index) = list.iter().position(|entry| entry.request.id == id) else {
            return Err(PiError::InvalidArgument(format!("未知或已应答的 interaction id: {id}")));
        };
        let Some(tx) = state.writer_tx.as_ref() else {
            return Err(PiError::Closed);
        };
        match tx.try_send(WriterMessage::Line(text)) {
            Ok(()) => {
                list.remove(index);
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(PiError::QueueFull),
            Err(TrySendError::Disconnected(_)) => Err(PiError::Closed),
        }
    }

    /// 取下一条事件（阻塞最多 timeout）。事件队列有界；这是唯一的消费口。
    pub fn next_event(&self, timeout: Duration) -> Result<PiEvent, PiError> {
        let rx = lock(&self.inner.event_rx);
        match rx.recv_timeout(timeout) {
            Ok(event) => Ok(event),
            Err(RecvTimeoutError::Timeout) => {
                Err(PiError::Timeout { request_id: "events".to_owned(), waited_ms: timeout_ms(timeout) })
            }
            Err(RecvTimeoutError::Disconnected) => Err(PiError::Closed),
        }
    }

    /// 非阻塞取下一条事件。
    pub fn try_next_event(&self) -> Option<PiEvent> {
        let rx = lock(&self.inner.event_rx);
        rx.try_recv().ok()
    }

    /// 如果还没启动就启动（lazy spawn）；已运行则直接返回 Ok。
    ///
    /// 从 Stopped（异常退出或上一次 shutdown 后）调用会按相同配置重新 spawn；
    /// 若配置带 session_file，就是重开同一会话文件。
    pub fn ensure_started(&self) -> Result<(), PiError> {
        let inner = &self.inner;
        let mut state = lock(&inner.state);
        match state.phase {
            SessionState::Running => return Ok(()),
            SessionState::Stopping => return Err(PiError::Closed),
            SessionState::NotStarted | SessionState::Stopped => {}
        }

        let config = &inner.config;
        if config.pi_cli.as_os_str().is_empty() {
            return Err(PiError::InvalidArgument("pi_cli 不能为空".to_owned()));
        }

        let job = JobObject::new_kill_on_close()
            .map_err(|e| PiError::Spawn(format!("创建 Job Object 失败：{e}")))?;

        let mut cmd = Command::new(&config.node);
        for arg in config.to_args() {
            cmd.arg(arg);
        }
        if let Some(cwd) = &config.cwd {
            cmd.current_dir(cwd);
        }
        for (key, value) in &config.env {
            cmd.env(key, value);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            PiError::Spawn(format!(
                "无法启动 {}（node={}）：{e}",
                config.pi_cli.display(),
                config.node.display()
            ))
        })?;
        if let Err(e) = job.assign_process(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PiError::Spawn(format!("分配 Job Object 失败：{e}")));
        }

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return Err(PiError::Internal("spawn 后没有 stdout 管道".to_owned()));
        };
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return Err(PiError::Internal("spawn 后没有 stdin 管道".to_owned()));
        };
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            return Err(PiError::Internal("spawn 后没有 stderr 管道".to_owned()));
        };

        let command_queue_capacity = if config.command_queue_capacity == 0 {
            DEFAULT_COMMAND_QUEUE_CAPACITY
        } else {
            config.command_queue_capacity
        };
        let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMessage>(command_queue_capacity.max(1));

        let generation = state.generation.wrapping_add(1);
        state.generation = generation;
        state.phase = SessionState::Running;
        state.pid = Some(child.id());
        state.writer_tx = Some(writer_tx);
        state.job = Some(job);
        state.exit = None;
        drop(state);

        let inner_reader = Arc::clone(inner);
        thread::Builder::new()
            .name(format!("just-pi-reader-{generation}"))
            .spawn(move || reader_loop(inner_reader, stdout))
            .map_err(|e| PiError::Internal(format!("创建 reader 线程失败：{e}")))?;

        let inner_writer = Arc::clone(inner);
        thread::Builder::new()
            .name(format!("just-pi-writer-{generation}"))
            .spawn(move || writer_loop(stdin, writer_rx, inner_writer))
            .map_err(|e| PiError::Internal(format!("创建 writer 线程失败：{e}")))?;

        let inner_stderr = Arc::clone(inner);
        thread::Builder::new()
            .name(format!("just-pi-stderr-{generation}"))
            .spawn(move || stderr_loop(inner_stderr, stderr))
            .map_err(|e| PiError::Internal(format!("创建 stderr 线程失败：{e}")))?;

        let inner_wait = Arc::clone(inner);
        thread::Builder::new()
            .name(format!("just-pi-wait-{generation}"))
            .spawn(move || {
                let exit = match child.wait() {
                    Ok(status) => ProcessExit { code: status.code(), success: status.success() },
                    Err(_) => ProcessExit { code: None, success: false },
                };
                inner_wait.on_process_exit(generation, exit);
            })
            .map_err(|e| PiError::Internal(format!("创建 wait 线程失败：{e}")))?;

        Ok(())
    }

    /// 关闭子进程并等待；超时用 TerminateJobObject 强杀整棵进程树。
    ///
    /// 顺序：把 writer 通道关掉（writer 线程 drop stdin -> 子进程收到 EOF 并有序退出）
    /// -> 等 timeout -> 仍未退出则 TerminateJobObject（Windows）。
    pub fn shutdown(&self, timeout: Duration) -> Result<ShutdownReport, PiError> {
        let inner = &self.inner;
        let start = Instant::now();
        let mut state = lock(&inner.state);
        if state.phase != SessionState::Running {
            return Ok(ShutdownReport {
                exit: state.exit.clone(),
                forced: false,
                already_stopped: true,
                elapsed: start.elapsed(),
            });
        }

        state.phase = SessionState::Stopping;
        if let Some(tx) = state.writer_tx.take() {
            let _ = tx.try_send(WriterMessage::Close);
            drop(tx);
        }

        let deadline = start + timeout;
        while state.phase == SessionState::Stopping {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let wait = deadline.duration_since(now);
            state = match inner.state_cv.wait_timeout(state, wait) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }

        if state.phase == SessionState::Stopped {
            let exit = state.exit.clone();
            drop(state);
            return Ok(ShutdownReport {
                exit,
                forced: false,
                already_stopped: false,
                elapsed: start.elapsed(),
            });
        }

        // 等待超时：强杀整棵进程树。
        if let Some(job) = state.job.as_ref() {
            job.terminate(137);
        }
        #[cfg(not(windows))]
        if let Some(pid) = state.pid {
            force_kill_fallback(pid);
        }

        let kill_deadline = Instant::now() + Duration::from_secs(5);
        while state.phase == SessionState::Stopping {
            let now = Instant::now();
            if now >= kill_deadline {
                break;
            }
            state = match inner.state_cv.wait_timeout(state, kill_deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }

        if state.phase == SessionState::Stopped {
            let exit = state.exit.clone();
            drop(state);
            return Ok(ShutdownReport {
                exit,
                forced: true,
                already_stopped: false,
                elapsed: start.elapsed(),
            });
        }
        Err(PiError::ShutdownTimeout { timeout_ms: timeout_ms(timeout) })
    }

    /// 关闭并有足够时间等子进程退出：等价 shutdown(DEFAULT_SHUTDOWN_TIMEOUT)。
    pub fn close(&self) -> Result<ShutdownReport, PiError> {
        self.shutdown(DEFAULT_SHUTDOWN_TIMEOUT)
    }

    /// 空闲挂起：就是有序关闭；之后 ensure_started() 可重开同一会话文件。
    pub fn suspend(&self, timeout: Duration) -> Result<ShutdownReport, PiError> {
        self.shutdown(timeout)
    }

    /// 关闭（若在运行）再按同一配置重开。用于异常退出后重开同一会话文件。
    pub fn restart(&self, timeout: Duration) -> Result<(), PiError> {
        if matches!(self.state(), SessionState::Running | SessionState::Stopping) {
            self.shutdown(timeout)?;
        }
        self.ensure_started()
    }

    /// 发送任意命令 JSON（对象，含 type）。自动分配唯一 id 并返回 RequestHandle。
    ///
    /// 会覆盖调用方给的 id 字段；保证“所有请求带唯一 id”。未启动会自动 ensure_started。
    pub fn request(&self, mut command: Value) -> Result<RequestHandle, PiError> {
        let Some(object) = command.as_object_mut() else {
            return Err(PiError::InvalidArgument("命令必须是 JSON 对象".to_owned()));
        };
        let Some(command_type) = object.get("type").and_then(Value::as_str).map(str::to_owned) else {
            return Err(PiError::InvalidArgument("命令缺少 type 字符串".to_owned()));
        };
        if command_type.is_empty() {
            return Err(PiError::InvalidArgument("命令 type 不能为空".to_owned()));
        }

        self.ensure_started()?;
        let id = format!("just-pi-{}", self.inner.next_request_id.fetch_add(1, Ordering::SeqCst) + 1);
        object.insert("id".to_owned(), Value::String(id.clone()));
        let mut text =
            serde_json::to_string(&command).map_err(|e| PiError::Protocol(format!("序列化命令失败：{e}")))?;
        text.push('\n');

        let (tx, rx) = mpsc::sync_channel::<Result<PiResponse, PiError>>(1);
        let send_result = {
            let state = lock(&self.inner.state);
            if state.phase != SessionState::Running {
                return Err(PiError::Closed);
            }
            let generation = state.generation;
            lock(&self.inner.pending).insert(id.clone(), PendingEntry { generation, tx });
            match state.writer_tx.as_ref() {
                Some(writer) => writer.try_send(WriterMessage::Line(text)),
                None => Err(TrySendError::Disconnected(WriterMessage::Close)),
            }
        };
        match send_result {
            Ok(()) => Ok(RequestHandle { id, rx }),
            Err(TrySendError::Full(_)) => {
                lock(&self.inner.pending).remove(&id);
                Err(PiError::QueueFull)
            }
            Err(TrySendError::Disconnected(_)) => {
                lock(&self.inner.pending).remove(&id);
                Err(PiError::Closed)
            }
        }
    }
}

impl PiSession {
    /// prompt：发送用户提示。response 的 data.disposition 为 started / queued / handled。
    pub fn prompt(&self, message: impl Into<String>) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({"type": "prompt", "message": message}))
    }

    /// 带图片（ImageContent 形 JSON）的 prompt。
    pub fn prompt_with_images(
        &self,
        message: impl Into<String>,
        images: &[Value],
    ) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({
            "type": "prompt",
            "message": message,
            "images": Value::Array(images.to_vec())
        }))
    }

    /// 流式输出期间排队 prompt：streamingBehavior = steer 或 followUp。
    pub fn prompt_streaming(
        &self,
        message: impl Into<String>,
        behavior: StreamingBehavior,
    ) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({
            "type": "prompt",
            "message": message,
            "streamingBehavior": behavior.as_str()
        }))
    }

    /// steer：运行中插话（当前 assistant turn 的工具调用执行完后送达）。
    pub fn steer(&self, message: impl Into<String>) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({"type": "steer", "message": message}))
    }

    /// 带图片的 steer。
    pub fn steer_with_images(
        &self,
        message: impl Into<String>,
        images: &[Value],
    ) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({
            "type": "steer",
            "message": message,
            "images": Value::Array(images.to_vec())
        }))
    }

    /// follow_up：等 agent 完全停下后再送达的后续消息。
    pub fn follow_up(&self, message: impl Into<String>) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({"type": "follow_up", "message": message}))
    }

    /// 带图片的 follow_up。
    pub fn follow_up_with_images(
        &self,
        message: impl Into<String>,
        images: &[Value],
    ) -> Result<RequestHandle, PiError> {
        let message: String = message.into();
        self.request(json!({
            "type": "follow_up",
            "message": message,
            "images": Value::Array(images.to_vec())
        }))
    }

    /// abort：中止当前操作并等会话变空闲后响应。
    pub fn abort(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "abort"}))
    }

    /// set_model：切换模型（provider + modelId）。
    pub fn set_model(&self, provider: &str, model_id: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_model", "provider": provider, "modelId": model_id}))
    }

    /// set_thinking_level：off / minimal / low / medium / high / xhigh / max。
    pub fn set_thinking_level(&self, level: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_thinking_level", "level": level}))
    }

    /// get_state：返回 model / thinkingLevel / isStreaming / sessionFile 等。
    pub fn get_state(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_state"}))
    }

    /// get_messages：返回 messages 数组。
    pub fn get_messages(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_messages"}))
    }

    /// get_session_stats：token 用量、成本与上下文占用。
    pub fn get_session_stats(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_session_stats"}))
    }

    /// get_entries：按 append 顺序返回 session entries（可带 since 游标）。
    pub fn get_entries(&self, since: Option<&str>) -> Result<RequestHandle, PiError> {
        let mut command = json!({"type": "get_entries"});
        if let Some(since) = since {
            command["since"] = Value::String(since.to_owned());
        }
        self.request(command)
    }

    /// get_tree：会话的树形结构。
    pub fn get_tree(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_tree"}))
    }

    /// new_session：开始一个全新 session（可被扩展的 session_before_switch 取消）。
    pub fn new_session(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "new_session"}))
    }

    /// new_session 并记录 parentSession 路径。
    pub fn new_session_with_parent(&self, parent_session: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "new_session", "parentSession": parent_session}))
    }

    /// fork：从指定 entry 的用户消息创建分支。
    pub fn fork(&self, entry_id: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "fork", "entryId": entry_id}))
    }

    /// clone：复制当前活动分支到一个新会话。
    pub fn clone_session(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "clone"}))
    }

    /// clone 命令的别名（clone_session 的同义方法）。
    #[allow(clippy::should_implement_trait)]
    pub fn clone(&self) -> Result<RequestHandle, PiError> {
        self.clone_session()
    }

    /// clear_queue：清空待处理的 steering / followUp 队列。
    pub fn clear_queue(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "clear_queue"}))
    }

    /// cycle_model。
    pub fn cycle_model(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "cycle_model"}))
    }

    /// get_available_models。
    pub fn get_available_models(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_available_models"}))
    }

    /// cycle_thinking_level。
    pub fn cycle_thinking_level(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "cycle_thinking_level"}))
    }

    /// get_available_thinking_levels。
    pub fn get_available_thinking_levels(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_available_thinking_levels"}))
    }

    /// set_steering_mode：all 或 one-at-a-time。
    pub fn set_steering_mode(&self, mode: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_steering_mode", "mode": mode}))
    }

    /// set_follow_up_mode：all 或 one-at-a-time。
    pub fn set_follow_up_mode(&self, mode: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_follow_up_mode", "mode": mode}))
    }

    /// compact：手动压缩，可带 customInstructions。
    pub fn compact(&self, custom_instructions: Option<&str>) -> Result<RequestHandle, PiError> {
        let mut command = json!({"type": "compact"});
        if let Some(text) = custom_instructions {
            command["customInstructions"] = Value::String(text.to_owned());
        }
        self.request(command)
    }

    /// set_auto_compaction。
    pub fn set_auto_compaction(&self, enabled: bool) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_auto_compaction", "enabled": enabled}))
    }

    /// set_auto_retry。
    pub fn set_auto_retry(&self, enabled: bool) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_auto_retry", "enabled": enabled}))
    }

    /// abort_retry：中止正在等待的自动重试。
    pub fn abort_retry(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "abort_retry"}))
    }

    /// bash：执行命令并把输出加入会话上下文（输出流式事件带同一 id）。
    pub fn bash(&self, command: &str, exclude_from_context: bool) -> Result<RequestHandle, PiError> {
        self.request(json!({
            "type": "bash",
            "command": command,
            "excludeFromContext": exclude_from_context
        }))
    }

    /// abort_bash。
    pub fn abort_bash(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "abort_bash"}))
    }

    /// export_html。
    pub fn export_html(&self, output_path: Option<&str>) -> Result<RequestHandle, PiError> {
        let mut command = json!({"type": "export_html"});
        if let Some(path) = output_path {
            command["outputPath"] = Value::String(path.to_owned());
        }
        self.request(command)
    }

    /// switch_session：加载另一个会话文件。
    pub fn switch_session(&self, session_path: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "switch_session", "sessionPath": session_path}))
    }

    /// get_fork_messages：可 fork 的用户消息列表。
    pub fn get_fork_messages(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_fork_messages"}))
    }

    /// get_last_assistant_text。
    pub fn get_last_assistant_text(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_last_assistant_text"}))
    }

    /// set_session_name。
    pub fn set_session_name(&self, name: &str) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "set_session_name", "name": name}))
    }

    /// get_commands：可用的扩展 / 模板 / skill 命令。
    pub fn get_commands(&self) -> Result<RequestHandle, PiError> {
        self.request(json!({"type": "get_commands"}))
    }
}

impl Drop for PiSession {
    fn drop(&mut self) {
        // best effort：尽力有序关闭，避免测试或上层忘记 close 时残留子进程。
        let _ = self.shutdown(Duration::from_millis(500));
    }
}

// ---------------------------------------------------------------------------
// 后台线程
// ---------------------------------------------------------------------------

fn writer_loop(mut stdin: ChildStdin, rx: Receiver<WriterMessage>, _inner: Arc<Inner>) {
    use std::io::Write;
    while let Ok(message) = rx.recv() {
        match message {
            WriterMessage::Line(text) => {
                if stdin.write_all(text.as_bytes()).is_err() {
                    break;
                }
                if stdin.flush().is_err() {
                    break;
                }
            }
            WriterMessage::Close => break,
        }
    }
    // drop ChildrenStdin -> 子进程 stdin EOF。
    drop(stdin);
}

fn stderr_loop(inner: Arc<Inner>, mut stderr: std::process::ChildStderr) {
    let mut buf = [0u8; 8192];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => inner.stderr.push(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn reader_loop(inner: Arc<Inner>, mut stdout: ChildStdout) {
    let mut decoder = JsonlDecoder::new(inner.config.max_line_bytes);
    let mut buf = [0u8; 64 * 1024];
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let items = decoder.push(&buf[..n]);
                if !items.is_empty() {
                    inner.handle_decoded_batch(items);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let tail = decoder.finish();
    if !tail.is_empty() {
        inner.handle_decoded_batch(tail);
    }
}

impl Inner {
    fn emit(&self, event: PiEvent) {
        // 有界队列满时阻塞 reader 线程 = 对 pi stdout 的背压（不阻塞 UI 线程）。
        let _ = self.event_tx.send(event);
    }

    fn handle_decoded_batch(&self, items: Vec<DecodedLine>) {
        let mut events = Vec::new();
        for item in items {
            match item {
                DecodedLine::Line(line) => events.extend(self.handle_line(&line)),
                DecodedLine::TooLong(err) => events.push(PiEvent {
                    kind: PiEventKind::MalformedRecord {
                        error: format!("JSONL 记录超过 {} 字节上限，已丢弃", err.limit),
                        line: String::new(),
                    },
                    raw: Value::Null,
                }),
            }
        }
        for event in coalesce_text_deltas(events) {
            self.emit(event);
        }
    }

    fn handle_line(&self, line: &[u8]) -> Vec<PiEvent> {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            return Vec::new();
        }
        let text = match std::str::from_utf8(line) {
            Ok(text) => text,
            Err(error) => {
                return vec![PiEvent {
                    kind: PiEventKind::MalformedRecord {
                        error: format!("stdout 记录不是合法 UTF-8：{error}"),
                        line: String::from_utf8_lossy(line).into_owned(),
                    },
                    raw: Value::Null,
                }];
            }
        };
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                return vec![PiEvent {
                    kind: PiEventKind::MalformedRecord {
                        error: format!("stdout 记录不是合法 JSON：{error}"),
                        line: text.to_owned(),
                    },
                    raw: Value::Null,
                }];
            }
        };
        if !value.is_object() {
            return vec![PiEvent {
                kind: PiEventKind::MalformedRecord {
                    error: "stdout 记录不是 JSON 对象".to_owned(),
                    line: text.to_owned(),
                },
                raw: Value::Null,
            }];
        }

        if value.get("type").and_then(Value::as_str) == Some("response") {
            if let Some(response) = PiResponse::from_value(&value) {
                if let Some(id) = response.id.clone() {
                    let pending = lock(&self.pending).remove(&id);
                    if let Some(entry) = pending {
                        let _ = entry.tx.send(Ok(response));
                        return Vec::new();
                    }
                }
                let raw = response.raw.clone();
                return vec![PiEvent { kind: PiEventKind::UnmatchedResponse(response), raw }];
            }
        }

        let event = PiEvent::from_value(value);
        if let PiEventKind::Interaction(request) = &event.kind {
            if request.expects_response() {
                let state = lock(&self.state);
                if state.phase == SessionState::Running {
                    let generation = state.generation;
                    lock(&self.interactions).push(InteractionEntry { generation, request: request.clone() });
                }
            }
        }
        vec![event]
    }

    fn on_process_exit(&self, generation: u64, exit: ProcessExit) {
        let (job, stale_pending) = {
            let mut state = lock(&self.state);
            if state.generation != generation {
                return;
            }
            if !matches!(state.phase, SessionState::Running | SessionState::Stopping) {
                return;
            }
            state.phase = SessionState::Stopped;
            state.exit = Some(exit.clone());
            state.pid = None;
            state.writer_tx = None;
            let job = state.job.take();

            // 全程持有 state 锁：新的 ensure_started 必须等本 generation 的清理
            // 做完才能进入下一 generation；再按 generation 过滤，旧 exit 永不
            // 触碰属于新 generation 的请求与 interaction。
            let stale_pending = {
                let mut pending = lock(&self.pending);
                let ids: Vec<String> = pending
                    .iter()
                    .filter(|(_, entry)| entry.generation == generation)
                    .map(|(id, _)| id.clone())
                    .collect();
                ids.into_iter().filter_map(|id| pending.remove(&id)).collect::<Vec<_>>()
            };
            {
                let mut interactions = lock(&self.interactions);
                interactions.retain(|entry| entry.generation != generation);
            }
            (job, stale_pending)
        };
        // 关掉 Job 句柄：KILL_ON_JOB_CLOSE 会横扫该 job 可能留下的任何后代。
        drop(job);
        self.state_cv.notify_all();

        for entry in stale_pending {
            let _ = entry.tx.send(Err(PiError::ProcessExited(exit.clone())));
        }
        // 阻塞 send：ProcessExited 是结构化的退出通知，不能像普通事件那样被丢掉。
        let _ = self.event_tx.send(PiEvent { kind: PiEventKind::ProcessExited(exit), raw: Value::Null });
    }
}

/// 合帧：一次 read 里相邻的同 contentIndex 文本 / 思考 delta 合并成一个事件，
/// 并更新 raw 里的 delta 字段。这样大段流式输出不会产生海量小事件，队列压力更小。
fn coalesce_text_deltas(events: Vec<PiEvent>) -> Vec<PiEvent> {
    let mut out: Vec<PiEvent> = Vec::with_capacity(events.len());
    for event in events {
        if let Some(last) = out.last_mut() {
            let merged: Option<String> = match (&mut last.kind, &event.kind) {
                (
                    PiEventKind::MessageDelta(MessageDelta::Text { content_index: a, delta: ad }),
                    PiEventKind::MessageDelta(MessageDelta::Text { content_index: b, delta: bd }),
                ) if a == b => {
                    ad.push_str(bd);
                    Some(ad.clone())
                }
                (
                    PiEventKind::MessageDelta(MessageDelta::Thinking { content_index: a, delta: ad }),
                    PiEventKind::MessageDelta(MessageDelta::Thinking { content_index: b, delta: bd }),
                ) if a == b => {
                    ad.push_str(bd);
                    Some(ad.clone())
                }
                _ => None,
            };
            if let Some(full) = merged {
                if let Some(slot) = last.raw.pointer_mut("/assistantMessageEvent/delta") {
                    *slot = Value::String(full);
                }
                continue;
            }
        }
        out.push(event);
    }
    out
}

#[cfg(not(windows))]
fn force_kill_fallback(pid: u32) {
    let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
}

#[cfg(test)]
mod review_regression_tests {
    use super::*;

    fn confirm_request(id: &str) -> InteractionRequest {
        InteractionRequest::from_value(&serde_json::json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "confirm",
            "title": "t",
            "message": "m"
        }))
        .unwrap()
    }

    #[test]
    fn process_exit_clears_only_entries_of_its_own_generation() {
        let session = PiSession::new(PiConfig::new("node", "fake-pi.js"));
        {
            let mut state = lock(&session.inner.state);
            state.phase = SessionState::Running;
            state.generation = 2;
        }
        let (tx_old, rx_old) = mpsc::sync_channel(1);
        let (tx_new, rx_new) = mpsc::sync_channel(1);
        {
            let mut pending = lock(&session.inner.pending);
            pending.insert("old".to_owned(), PendingEntry { generation: 1, tx: tx_old });
            pending.insert("new".to_owned(), PendingEntry { generation: 2, tx: tx_new });
        }
        {
            let mut interactions = lock(&session.inner.interactions);
            interactions.push(InteractionEntry { generation: 1, request: confirm_request("old-i") });
            interactions.push(InteractionEntry { generation: 2, request: confirm_request("new-i") });
        }

        session.inner.on_process_exit(2, ProcessExit { code: Some(1), success: false });

        assert_eq!(session.state(), SessionState::Stopped);
        let pending = lock(&session.inner.pending);
        assert!(pending.contains_key("old"), "其他 generation 的 pending 不能被旧 exit 清掉");
        assert!(!pending.contains_key("new"), "本 generation 的 pending 应被清掉");
        drop(pending);
        assert!(matches!(rx_new.try_recv(), Ok(Err(PiError::ProcessExited(_)))));
        assert!(rx_old.try_recv().is_err());
        let ids: Vec<String> =
            lock(&session.inner.interactions).iter().map(|e| e.request.id.clone()).collect();
        assert_eq!(ids, vec!["old-i".to_owned()], "只清本 generation 的 interaction");
    }

    #[test]
    fn stale_process_exit_of_old_generation_does_not_touch_new_generation() {
        let session = PiSession::new(PiConfig::new("node", "fake-pi.js"));
        {
            let mut state = lock(&session.inner.state);
            state.phase = SessionState::Running;
            state.generation = 2;
        }
        let (tx_new, rx_new) = mpsc::sync_channel(1);
        lock(&session.inner.pending).insert("new".to_owned(), PendingEntry { generation: 2, tx: tx_new });
        lock(&session.inner.interactions)
            .push(InteractionEntry { generation: 2, request: confirm_request("new-i") });

        session.inner.on_process_exit(1, ProcessExit { code: Some(1), success: false });

        assert_eq!(session.state(), SessionState::Running);
        assert!(lock(&session.inner.pending).contains_key("new"));
        assert_eq!(lock(&session.inner.interactions).len(), 1);
        assert!(rx_new.try_recv().is_err());
    }
}
