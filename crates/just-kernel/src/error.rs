//! 内核错误类型。

use std::fmt;
use std::time::Duration;

use crate::event::ProcessExit;

/// just-kernel 的统一错误类型（文本可直接展示给用户）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelError {
    /// 启动外部能力（例如 PowerShell 7）失败。
    Spawn(String),
    /// 会话当前没有可用的运行状态。
    NotRunning,
    /// 会话正在关闭或已经关闭，当前不接受新命令。
    Closed,
    /// 有界命令队列已满。
    QueueFull,
    /// 等待某个请求超时。
    Timeout { request_id: String, waited_ms: u64 },
    /// 后台任务已退出。
    ProcessExited(ProcessExit),
    /// 命令执行返回失败。
    CommandFailed { command: String, error: String },
    /// 协议层错误。
    Protocol(String),
    /// 调用方传入的参数不合法。
    InvalidArgument(String),
    /// 底层 IO 错误。
    Io(String),
    /// 关闭时等待线程退出的总时限已耗尽。
    ShutdownTimeout { timeout_ms: u64 },
    /// 内部线程或锁失败。
    Internal(String),
    /// 用户取消。
    Cancelled,
    /// 模型服务返回的不可重试错误。
    Provider(String),
    /// 网络传输失败（可重试）。
    Transport(String),
    /// 上游暂时性错误（429/5xx/流内 overloaded），可重试。
    Retryable(String),
    /// 非 2xx 的 HTTP 响应。
    Http { status: u32, message: String },
    /// 内核/提供商配置错误。
    Config(String),
}

impl KernelError {
    /// 是否适合自动重试。
    pub fn is_retryable(&self) -> bool {
        matches!(self, KernelError::Transport(_) | KernelError::Retryable(_))
    }
}

impl fmt::Display for KernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KernelError::Spawn(m) => write!(f, "启动执行组件失败：{m}"),
            KernelError::NotRunning => write!(f, "会话当前没有运行中的内核"),
            KernelError::Closed => write!(f, "会话已关闭，不再接受命令"),
            KernelError::QueueFull => write!(f, "命令队列已满"),
            KernelError::Timeout { request_id, waited_ms } => {
                write!(f, "等待请求 {request_id} 超时（{waited_ms} ms）")
            }
            KernelError::ProcessExited(exit) => write!(f, "后台任务已退出：{exit}"),
            KernelError::CommandFailed { command, error } => write!(f, "命令 {command} 失败：{error}"),
            KernelError::Protocol(m) => write!(f, "内核协议错误：{m}"),
            KernelError::InvalidArgument(m) => write!(f, "参数不合法：{m}"),
            KernelError::Io(m) => write!(f, "IO 错误：{m}"),
            KernelError::ShutdownTimeout { timeout_ms } => write!(f, "关闭内核超时（{timeout_ms} ms）"),
            KernelError::Internal(m) => write!(f, "内部错误：{m}"),
            KernelError::Cancelled => write!(f, "已取消"),
            KernelError::Provider(m) => write!(f, "模型调用失败：{m}"),
            KernelError::Transport(m) => write!(f, "网络连接失败：{m}"),
            KernelError::Retryable(m) => write!(f, "模型服务暂时不可用：{m}"),
            KernelError::Http { status, message } => write!(f, "模型服务返回 HTTP {status}：{message}"),
            KernelError::Config(m) => write!(f, "配置错误：{m}"),
        }
    }
}

impl std::error::Error for KernelError {}

impl From<std::io::Error> for KernelError {
    fn from(value: std::io::Error) -> Self {
        KernelError::Io(value.to_string())
    }
}

/// 供等待超时换算使用的毫秒数。
pub(crate) fn timeout_ms(timeout: Duration) -> u64 {
    u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
}
