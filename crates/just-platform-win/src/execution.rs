//! PowerShell 7 的受控执行器：捕获 UTF-8 输出、超时、取消与整棵进程树清理。
//!
//! 本模块不判断权限，也不决定是否应执行某条命令；这些属于权限层。调用者拿到
//! 经过 `crate::discover_pwsh7` 验证过的 `Pwsh7Install` 后，才能构造
//! `PwshService` 并通过 `PwshService::execute` 执行脚本文本。

use std::fmt;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::discovery::{DiscoveryOutcome, Pwsh7Install};
use crate::job::JobObject;
use crate::winapi::{resume_process_main_thread, CREATE_SUSPENDED};

/// `ExecuteRequest::max_output_bytes` 的默认值：stdout 与 stderr 各自最多保留 1 MiB。
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// 轮询子进程状态的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// 创建无控制台窗口的子进程（CREATE_NO_WINDOW）。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEMP_SCRIPT_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 可在其它线程调用、用于取消一次执行的令牌。
///
/// 克隆共享同一状态；调用 `CancellationToken::cancel` 后，正在等待的
/// `PwshService::execute` 会立刻进入终止流程并用 Job Object 清理整棵进程树。
#[derive(Debug, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// 创建一个尚未取消的令牌。
    pub fn new() -> Self {
        Self { cancelled: Arc::new(AtomicBool::new(false)) }
    }

    /// 请求取消。可重复调用，可跨线程调用。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// 是否已经请求取消。
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

/// 一次执行的结束方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Termination {
    /// 脚本自己退出；退出码见 `ExecuteResult::exit_code`。
    Exited,
    /// 超过 `ExecuteRequest::timeout`；整个 Job Object 已终止，退出码为 `None`。
    TimedOut,
    /// 由 `CancellationToken` 取消；整个 Job Object 已终止，退出码为 `None`。
    Cancelled,
}

impl fmt::Display for Termination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited => f.write_str("正常退出"),
            Self::TimedOut => f.write_str("超时"),
            Self::Cancelled => f.write_str("已取消"),
        }
    }
}

/// 有界的单个输出流。
///
/// `text` 按 UTF-8 解码（非法字节以 U+FFFD 替代）。当 `truncated` 为真时，
/// `text` 的末尾附有一行完整的中文截断提示，`captured_bytes` 是不含提示的
/// 已保留字节数，`total_bytes` 是进程实际写出的总字节数。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapturedOutput {
    /// 已捕获的 UTF-8 文本；截断时末尾含提示。
    pub text: String,
    /// 已保留的原始输出字节数（不含截断提示）。
    pub captured_bytes: u64,
    /// 该流一共产生的字节数（可能大于 `captured_bytes`）。
    pub total_bytes: u64,
    /// 是否发生了截断。
    pub truncated: bool,
}

impl CapturedOutput {
    /// 没有任何输出时返回 true。
    pub fn is_empty(&self) -> bool {
        self.total_bytes == 0
    }
}

/// `PwshService::execute` 的输入。
///
/// 使用 `ExecuteRequest::new` 获得默认值（无超时、不取消、每流 1 MiB 上限），
/// 再用 `with_*` 链式设置其他字段。
#[derive(Debug, Clone)]
pub struct ExecuteRequest {
    /// 交给 `pwsh -Command` 的脚本文本。
    pub script: String,
    /// 子进程工作目录；`None` 表示继承当前目录。
    pub working_directory: Option<PathBuf>,
    /// 超过该时长仍无结果就终止整棵进程树；`None` 表示不设超时。
    pub timeout: Option<Duration>,
    /// 可供其它线程触发的取消令牌；`None` 表示不可取消。
    pub cancellation: Option<CancellationToken>,
    /// 写入子进程 stdin 的 UTF-8 文本；写入后立即关闭 stdin。
    ///
    /// `None` 表示不提供输入（stdin 为 null）。用于 Hook 等需要读取 JSON 输入的脚本。
    pub stdin: Option<String>,
    /// stdout 与 stderr 各自最多保留的字节数（默认 `DEFAULT_MAX_OUTPUT_BYTES`）。
    pub max_output_bytes: usize,
}

impl ExecuteRequest {
    /// 用给定脚本创建请求，其余字段取默认值。
    pub fn new(script: impl Into<String>) -> Self {
        Self { script: script.into(), ..Self::default() }
    }

    /// 设置子进程工作目录。
    pub fn with_working_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.working_directory = Some(directory.into());
        self
    }

    /// 设置超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// 设置取消令牌。
    pub fn with_cancellation(mut self, token: CancellationToken) -> Self {
        self.cancellation = Some(token);
        self
    }

    /// 设置写入子进程 stdin 的文本（写入完成后关闭 stdin）。
    pub fn with_stdin(mut self, input: impl Into<String>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// 设置每个输出流最多保留的字节数。
    pub fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }
}

impl Default for ExecuteRequest {
    fn default() -> Self {
        Self {
            script: String::new(),
            working_directory: None,
            timeout: None,
            cancellation: None,
            stdin: None,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// `PwshService::execute` 的结果。
#[derive(Debug, Clone)]
pub struct ExecuteResult {
    /// 结束方式：正常退出、超时或取消。
    pub termination: Termination,
    /// 进程退出码；仅在 `termination == Termination::Exited` 时为 `Some`。
    pub exit_code: Option<i32>,
    /// 标准输出（有界、UTF-8）。
    pub stdout: CapturedOutput,
    /// 标准错误（有界、UTF-8）。
    pub stderr: CapturedOutput,
    /// 从发出创建请求到结果收集完毕的墙钟耗时。
    pub duration: Duration,
    /// 被执行的 PowerShell 根进程 PID；未启动进程时为 `None`。
    pub process_id: Option<u32>,
}

impl ExecuteResult {
    /// 正常退出且退出码为 0 时为 true；超时、取消或非零退出均为 false。
    pub fn success(&self) -> bool {
        self.termination == Termination::Exited && self.exit_code == Some(0)
    }
}

/// 执行器返回的错误（脚本自身的非零退出码不是错误，而在 `ExecuteResult` 中）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PwshServiceError {
    /// 请求参数非法（例如脚本含 NUL）。
    InvalidRequest(String),
    /// 无法启动 `pwsh.exe`。
    SpawnFailed(String),
    /// 创建或设置 Job Object 失败。
    JobObjectFailed(String),
    /// 等待子进程状态时发生系统错误。
    WaitFailed(String),
    /// 无法创建或写入临时 .ps1 脚本文件。
    TempScriptFailed(String),
    /// 无法恢复以 CREATE_SUSPENDED 启动的子进程。
    ResumeFailed(String),
    /// 内部读取线程失败。
    Internal(String),
}

impl fmt::Display for PwshServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(message) => write!(f, "无效的执行请求：{message}"),
            Self::SpawnFailed(message) => write!(f, "无法启动 pwsh.exe：{message}"),
            Self::JobObjectFailed(message) => write!(f, "Windows Job Object 失败：{message}"),
            Self::WaitFailed(message) => write!(f, "等待 pwsh.exe 时失败：{message}"),
            Self::TempScriptFailed(message) => write!(f, "无法创建临时脚本：{message}"),
            Self::ResumeFailed(message) => write!(f, "无法恢复已挂起的 pwsh 子进程：{message}"),
            Self::Internal(message) => write!(f, "内部错误：{message}"),
        }
    }
}

impl std::error::Error for PwshServiceError {}

/// 持有经过验证的 PowerShell 7 路径的执行器。
///
/// 只能通过 `PwshService::new`（接收 `Pwsh7Install`——其字段私有，只能由
/// `crate::discover_pwsh7` 的成功结果给出）、`PwshService::from_discovery`
/// 或 `PwshService::discover` 构造；不存在用裸 `Path` 构造的入口，因此
/// “只接受已验证路径”由类型保证。
#[derive(Debug, Clone)]
pub struct PwshService {
    install: Pwsh7Install,
}

impl PwshService {
    /// 用已验证的安装信息创建服务。
    pub fn new(install: Pwsh7Install) -> Self {
        Self { install }
    }

    /// 从一次发现结果创建服务；未找到或无效时把原 `DiscoveryOutcome` 原样返回。
    pub fn from_discovery(outcome: DiscoveryOutcome) -> Result<Self, DiscoveryOutcome> {
        match outcome {
            DiscoveryOutcome::Found(install) => Ok(Self::new(install)),
            other => Err(other),
        }
    }

    /// 发现并返回已就绪的服务；失败时返回结构化结果，不做任何静默降级。
    pub fn discover(override_path: Option<&Path>) -> Result<Self, DiscoveryOutcome> {
        Self::from_discovery(crate::discover_pwsh7(override_path))
    }

    /// 已验证的安装信息（路径、版本、来源）。
    pub fn install(&self) -> &Pwsh7Install {
        &self.install
    }

    /// 已验证的 `pwsh.exe` 路径。
    pub fn path(&self) -> &Path {
        self.install.path()
    }

    /// 执行一段 PowerShell 脚本。
    ///
    /// 用户脚本原样写入 UTF-8 临时 .ps1 文件（不改动用户脚本文本），再通过
    /// `pwsh.exe -NoLogo -NoProfile -NonInteractive -Command <loader>`（loader 只设置
    /// UTF-8 输出编码并 dot-source 该文件）执行；工作目录由请求给出。stdout/stderr 各按 UTF-8 读并各自限制为
    /// `max_output_bytes`（超过即截断并附中文提示）。设置了 `timeout` 或触发了
    /// `cancellation` 时，通过 Job Object 的 `TerminateJobObject` 终结包括子孙脚本在内的
    /// 整棵进程树；正常退出后 Job Object 关闭（KILL_ON_JOB_CLOSE）也会清掉遗留子孙。
    pub fn execute(&self, request: &ExecuteRequest) -> Result<ExecuteResult, PwshServiceError> {
        execute_program(self.install.path(), request)
    }
}

/// 执行任意给定程序（供发现阶段的版本探测复用内部路径）；不用于对外边界。
pub(crate) fn execute_program(
    program: &Path,
    request: &ExecuteRequest,
) -> Result<ExecuteResult, PwshServiceError> {
    if request.script.contains('\0') {
        return Err(PwshServiceError::InvalidRequest("脚本不能包含 NUL 字符".to_owned()));
    }
    if let Some(directory) = &request.working_directory {
        if directory.as_os_str().is_empty() {
            return Err(PwshServiceError::InvalidRequest("工作目录不能为空".to_owned()));
        }
    }

    let started = Instant::now();

    if request.cancellation.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Ok(ExecuteResult {
            termination: Termination::Cancelled,
            exit_code: None,
            stdout: CapturedOutput::default(),
            stderr: CapturedOutput::default(),
            duration: started.elapsed(),
            process_id: None,
        });
    }

    let script_file = match TempScript::new(&request.script) {
        Ok(file) => file,
        Err(error) => return Err(PwshServiceError::TempScriptFailed(error.to_string())),
    };

    let job = JobObject::new().map_err(|error| PwshServiceError::JobObjectFailed(error.to_string()))?;

    let mut command = build_command(program, request, script_file.path());
    let mut child = command
        .spawn()
        .map_err(|error| PwshServiceError::SpawnFailed(format!("{}：{error}", program.display())))?;

    if let Err(error) = job.assign(child.as_raw_handle()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(PwshServiceError::JobObjectFailed(format!("把 pwsh 进程加入 Job Object 失败：{error}")));
    }

    if let Err(error) = resume_process_main_thread(child.id()) {
        let _ = job.terminate(1);
        let _ = child.wait();
        return Err(PwshServiceError::ResumeFailed(error.to_string()));
    }

    let Some(stdout_pipe) = child.stdout.take() else {
        let _ = job.terminate(1);
        let _ = child.wait();
        return Err(PwshServiceError::Internal("子进程缺少 stdout 管道".to_owned()));
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        let _ = job.terminate(1);
        let _ = child.wait();
        return Err(PwshServiceError::Internal("子进程缺少 stderr 管道".to_owned()));
    };

    // stdin 写入放到独立线程：子进程可能同时产生大量 stdout/stderr，同步写 stdin 可能互相阻塞。
    // 写入完成后 drop 管道即关闭 stdin；子进程提前退出时忽略 BrokenPipe（退出码才是协议结果）。
    let stdin_worker = match (&request.stdin, child.stdin.take()) {
        (Some(input), Some(mut pipe)) => {
            let input = input.clone();
            Some(thread::spawn(move || {
                let _ = pipe.write_all(input.as_bytes());
                let _ = pipe.flush();
            }))
        }
        (Some(_), None) => {
            let _ = job.terminate(1);
            let _ = child.wait();
            return Err(PwshServiceError::Internal("子进程缺少 stdin 管道".to_owned()));
        }
        (None, _) => None,
    };

    let max_output_bytes = request.max_output_bytes;
    let stdout_worker = thread::spawn(move || read_capped(stdout_pipe, max_output_bytes));
    let stderr_worker = thread::spawn(move || read_capped(stderr_pipe, max_output_bytes));

    let deadline = request.timeout.and_then(|timeout| started.checked_add(timeout));

    let mut termination = Termination::Exited;
    let mut exit_code = None;
    let mut wait_error = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {}
            Err(error) => {
                wait_error = Some(error);
                break;
            }
        }

        if request.cancellation.as_ref().is_some_and(CancellationToken::is_cancelled) {
            termination = Termination::Cancelled;
            break;
        }

        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            termination = Termination::TimedOut;
            break;
        }

        let sleep_for = deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()).min(POLL_INTERVAL))
            .unwrap_or(POLL_INTERVAL);
        if !sleep_for.is_zero() {
            thread::sleep(sleep_for);
        }
    }

    if let Some(error) = wait_error {
        let _ = job.terminate(1);
        let _ = child.wait();
        drop(job);
        let _ = stdout_worker.join();
        let _ = stderr_worker.join();
        if let Some(worker) = stdin_worker {
            let _ = worker.join();
        }
        return Err(PwshServiceError::WaitFailed(error.to_string()));
    }

    if termination != Termination::Exited {
        if let Err(error) = job.terminate(1) {
            let _ = child.kill();
            let _ = child.wait();
            drop(job);
            let _ = stdout_worker.join();
            let _ = stderr_worker.join();
            if let Some(worker) = stdin_worker {
                let _ = worker.join();
            }
            return Err(PwshServiceError::JobObjectFailed(format!("终止 Job Object 失败：{error}")));
        }
        let _ = child.wait();
    }

    // 关闭 Job 句柄：KILL_ON_JOB_CLOSE 会清掉父进程退出后仍在运行的子孙脚本，
    // 并让继承了 stdout/stderr 的管道句柄关闭，读取线程才能返回。
    drop(job);

    let stdout =
        stdout_worker.join().map_err(|_| PwshServiceError::Internal("stdout 读取线程异常退出".to_owned()))?;
    let stderr =
        stderr_worker.join().map_err(|_| PwshServiceError::Internal("stderr 读取线程异常退出".to_owned()))?;
    if let Some(worker) = stdin_worker {
        worker.join().map_err(|_| PwshServiceError::Internal("stdin 写入线程异常退出".to_owned()))?;
    }

    Ok(ExecuteResult {
        termination,
        exit_code,
        stdout,
        stderr,
        duration: started.elapsed(),
        process_id: Some(child.id()),
    })
}

fn build_command(program: &Path, request: &ExecuteRequest, script_file: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .arg("-NoLogo")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(command_text_for_script_file(script_file))
        .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
        .env("POWERSHELL_UPDATECHECK", "Off")
        .env("NO_COLOR", "1")
        .stdin(if request.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);

    if let Some(directory) = &request.working_directory {
        command.current_dir(directory);
    }
    command
}

/// 一个只做两件事的 loader：设置 UTF-8 输出编码，然后 dot-source 用户脚本文件。
///
/// 用户脚本本身原样写入临时 .ps1 文件，不在其文本前插入任何字节，因此
/// param(...) 块、using namespace 等首行语法与直接 -Command 的语义一致。
fn command_text_for_script_file(script_file: &Path) -> String {
    let path = script_file.to_string_lossy().replace("'", "''");
    format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n$OutputEncoding = [Console]::OutputEncoding\n$LASTEXITCODE = 0\n. '{path}'\nexit $LASTEXITCODE"
    )
}

/// 用户脚本的临时 UTF-8 .ps1 文件；Drop 时删除。
struct TempScript {
    path: PathBuf,
}

impl TempScript {
    fn new(script: &str) -> std::io::Result<Self> {
        for _ in 0..100 {
            let sequence = TEMP_SCRIPT_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("just-platform-win-{}-{sequence}.ps1", std::process::id()));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    if let Err(error) = file.write_all(script.as_bytes()) {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "无法创建唯一的临时 .ps1 文件"))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn read_capped<R: Read>(mut reader: R, limit: usize) -> CapturedOutput {
    let mut bytes: Vec<u8> = Vec::new();
    let mut total: u64 = 0;
    let mut buffer = [0u8; 8192];

    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total = total.saturating_add(read as u64);
                let room = limit.saturating_sub(bytes.len());
                if room > 0 {
                    bytes.extend_from_slice(&buffer[..read.min(room)]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    let truncated = total > bytes.len() as u64;
    let mut text = decode_utf8(&bytes);
    let captured_bytes = text.len() as u64;
    if truncated {
        let omitted = total.saturating_sub(captured_bytes);
        text.push_str(&format!(
            "\n\n[输出已截断：仅保留前 {captured_bytes} 字节，共 {total} 字节，其余 {omitted} 字节已省略]"
        ));
    }

    CapturedOutput { text, captured_bytes, total_bytes: total, truncated }
}

fn decode_utf8(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            // 截断恰好落在多字节字符中间：只保留到最后一个完整字符。
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn capped_output_keeps_prefix_and_adds_notice() {
        let output = read_capped(Cursor::new(vec![b'A'; 100]), 16);
        assert!(output.truncated);
        assert_eq!(output.captured_bytes, 16);
        assert_eq!(output.total_bytes, 100);
        assert!(output.text.starts_with("AAAAAAAAAAAAAAAA"));
        assert!(output.text.contains("输出已截断"));
        assert!(output.text.contains("共 100 字节"));
    }

    #[test]
    fn capped_output_within_limit_is_untouched() {
        let output = read_capped(Cursor::new(b"hello world".to_vec()), 64);
        assert!(!output.truncated);
        assert_eq!(output.text, "hello world");
        assert_eq!(output.captured_bytes, 11);
        assert_eq!(output.total_bytes, 11);
    }

    #[test]
    fn capped_output_does_not_split_a_utf8_character() {
        let mut bytes = "你好".as_bytes().to_vec();
        bytes.extend_from_slice(b"tail");
        let output = read_capped(Cursor::new(bytes), 4);
        assert!(output.truncated);
        assert_eq!(output.text.lines().next().unwrap(), "你");
        assert!(!output.text.contains('\u{FFFD}'));
    }

    #[test]
    fn temp_script_round_trips_exactly_and_is_removed_on_drop() {
        let script = "param([string]$Name)\nWrite-Output '你好，世界'";
        let path = {
            let temp = TempScript::new(script).expect("create temp script");
            let path = temp.path().to_path_buf();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), script);
            path
        };
        assert!(!path.exists());
    }

    #[test]
    fn cancellation_token_is_shared_across_clones() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }
}
