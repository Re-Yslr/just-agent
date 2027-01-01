//! Hook command 执行：PwshService（严格 pwsh7）与可替换 runner（测试用）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use just_platform_win::{CancellationToken, ExecuteRequest, PwshService, Termination};

use crate::model::{HookEvent, HookHandler};
use crate::protocol::{interpret_result, HookOutput, HookProtocolStatus};

/// 一次 Hook 执行请求。
#[derive(Debug, Clone)]
pub struct HookCommandRequest {
    pub command: String,
    pub stdin: String,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
    pub cancellation: CancellationToken,
}

/// 执行结束方式（与平台层解耦）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookTermination {
    Exited,
    TimedOut,
    Cancelled,
}

/// runner 返回的原始结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommandResult {
    pub termination: HookTermination,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// 可替换的命令 runner（单元测试注入 fake；生产使用 Pwsh7HookRunner）。
pub trait HookCommandRunner: Send + Sync {
    fn run(&self, request: &HookCommandRequest) -> Result<HookCommandResult, String>;
}

/// 严格 PowerShell 7 的 runner。
#[derive(Clone)]
pub struct Pwsh7HookRunner {
    service: Arc<PwshService>,
}

impl Pwsh7HookRunner {
    /// 由已验证的 PwshService 构造。
    pub fn new(service: PwshService) -> Self {
        Self { service: Arc::new(service) }
    }

    /// 尝试自动发现 pwsh7；缺失时返回 None（绝不回退 5.1）。
    pub fn discover() -> Option<Self> {
        PwshService::discover(None).ok().map(Self::new)
    }

    /// 底层服务。
    pub fn service(&self) -> &PwshService {
        &self.service
    }
}

impl HookCommandRunner for Pwsh7HookRunner {
    fn run(&self, request: &HookCommandRequest) -> Result<HookCommandResult, String> {
        let mut execute = ExecuteRequest::new(request.command.clone())
            .with_timeout(request.timeout)
            .with_cancellation(request.cancellation.clone());
        execute.stdin = Some(request.stdin.clone());
        if let Some(cwd) = &request.cwd {
            execute = execute.with_working_directory(cwd.clone());
        }
        let result = self.service.execute(&execute).map_err(|error| error.to_string())?;
        Ok(HookCommandResult {
            termination: match result.termination {
                Termination::Exited => HookTermination::Exited,
                Termination::TimedOut => HookTermination::TimedOut,
                Termination::Cancelled => HookTermination::Cancelled,
            },
            exit_code: result.exit_code,
            stdout: result.stdout.text,
            stderr: result.stderr.text,
        })
    }
}

/// Hook 运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookRunStatus {
    Completed,
    Blocked,
    Failed,
    Stopped,
}

impl HookRunStatus {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// 一次 Hook 的完整执行结果。
#[derive(Debug, Clone, PartialEq)]
pub struct HookExecution {
    pub status: HookRunStatus,
    pub output: HookOutput,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
}

/// 执行单个 handler 并解释协议；不应用 onFailure/async 策略（由运行时应用）。
pub fn execute_handler(
    runner: &dyn HookCommandRunner,
    event: HookEvent,
    handler: &HookHandler,
    stdin: &str,
    cwd: Option<&Path>,
    cancellation: CancellationToken,
) -> HookExecution {
    let started = Instant::now();
    let request = HookCommandRequest {
        command: handler.command.clone(),
        stdin: stdin.to_owned(),
        cwd: cwd.map(Path::to_path_buf),
        timeout: Duration::from_secs(handler.timeout_secs.max(1)),
        cancellation,
    };
    match runner.run(&request) {
        Ok(result) => {
            let interpreted =
                interpret_result(event, result.exit_code, result.termination, &result.stdout, &result.stderr);
            let status = match interpreted.status {
                HookProtocolStatus::Completed => HookRunStatus::Completed,
                HookProtocolStatus::Blocked => HookRunStatus::Blocked,
                HookProtocolStatus::Failed => HookRunStatus::Failed,
            };
            HookExecution {
                status,
                output: interpreted.output,
                reason: interpreted.reason,
                error: interpreted.error,
                exit_code: result.exit_code,
                duration_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                stdout: result.stdout,
                stderr: result.stderr,
            }
        }
        Err(error) => HookExecution {
            status: HookRunStatus::Failed,
            output: HookOutput::default(),
            reason: None,
            error: Some(error),
            exit_code: None,
            duration_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            stdout: String::new(),
            stderr: String::new(),
        },
    }
}

/// 内置异步语义说明（运行时使用）：async handler 不能阻断/改写，只能完成后入通知队列。
pub fn async_can_block(_event: HookEvent) -> bool {
    false
}

/// 内置异步语义说明：async handler 不能改写输入或工具结果。
pub fn async_can_rewrite(_event: HookEvent) -> bool {
    false
}
