//! 错误类型。

use std::fmt;
use std::time::Duration;

use crate::event::ProcessExit;

/// just-pi 的统一错误类型。所有错误都携带足以定位问题上下文的文本，不包含 stdout 协议内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PiError {
    /// 无法启动子进程（找不到 node、pi CLI，或 CreateProcess 失败）。
    Spawn(String),
    /// 会话当前没有运行中的 pi 进程，也没有可重开的配置。
    NotRunning,
    /// 会话正在关闭或已经关闭，当前不接受新命令。
    Closed,
    /// 有界命令队列已满（调用方应立即重试或暂缓再发）。
    QueueFull,
    /// 等待某个请求的 response 超时；请求 id 用于诊断。
    Timeout { request_id: String, waited_ms: u64 },
    /// 子进程已退出；pending 请求和事件流都会收到这一结构化结果。
    ProcessExited(ProcessExit),
    /// pi 返回 success:false 的 response。
    CommandFailed { command: String, error: String },
    /// 协议层错误（例如无法解析的 response 形状）。
    Protocol(String),
    /// 调用方传入的参数不合法。
    InvalidArgument(String),
    /// 底层 IO 错误。
    Io(String),
    /// 关闭时等待子进程退出的总时限已耗尽。
    ShutdownTimeout { timeout_ms: u64 },
    /// 内部线程或锁失败。
    Internal(String),
}

impl fmt::Display for PiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PiError::Spawn(m) => write!(f, "启动 pi 子进程失败：{m}"),
            PiError::NotRunning => write!(f, "pi 会话没有运行中的进程"),
            PiError::Closed => write!(f, "pi 会话已关闭，不再接受命令"),
            PiError::QueueFull => write!(f, "pi 命令队列已满"),
            PiError::Timeout { request_id, waited_ms } => {
                write!(f, "等待请求 {request_id} 的 response 超时（{waited_ms} ms）")
            }
            PiError::ProcessExited(exit) => write!(f, "pi 子进程已退出：{exit}"),
            PiError::CommandFailed { command, error } => {
                write!(f, "pi 命令 {command} 失败：{error}")
            }
            PiError::Protocol(m) => write!(f, "pi RPC 协议错误：{m}"),
            PiError::InvalidArgument(m) => write!(f, "参数不合法：{m}"),
            PiError::Io(m) => write!(f, "IO 错误：{m}"),
            PiError::ShutdownTimeout { timeout_ms } => {
                write!(f, "关闭 pi 子进程超时（{timeout_ms} ms）")
            }
            PiError::Internal(m) => write!(f, "内部错误：{m}"),
        }
    }
}

impl std::error::Error for PiError {}

impl From<std::io::Error> for PiError {
    fn from(value: std::io::Error) -> Self {
        PiError::Io(value.to_string())
    }
}

/// 供 RequestHandle::wait 使用的毫秒换算，避免各处重复写 as_millis。
pub(crate) fn timeout_ms(timeout: Duration) -> u64 {
    u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
}
