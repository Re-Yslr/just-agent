//! 把 pi RPC 的 stdout 记录归一成上层可稳定 match 的 KernelEvent。
//!
//! 归一不丢弃原记录：每个 KernelEvent 的 raw 字段都保留完整的 serde_json::Value，
//! 包括本 crate 还不认识的字段。未知事件类型也以 Unknown 交给上层。

use serde_json::Value;

use crate::interaction::InteractionRequest;
use crate::protocol::KernelResponse;

/// 一条已归一的 pi 事件（或 just-pi 自身的进程级事件）。
#[derive(Debug, Clone, PartialEq)]
pub struct KernelEvent {
    /// 归一后的类型，上层按它 match。
    pub kind: KernelEventKind,
    /// 原始 JSON 记录；未知字段原样保留。just-pi 自己合成的事件此处为 Null。
    pub raw: Value,
}

impl KernelEvent {
    /// 从原始 JSON 记录构造归一事件。未知 type 归为 KernelEventKind::Unknown。
    pub fn from_value(raw: Value) -> Self {
        let kind = classify(&raw);
        Self { kind, raw }
    }

    /// 原始记录的 type 字段（缺失时为空串）。
    pub fn event_type(&self) -> &str {
        self.raw.get("type").and_then(Value::as_str).unwrap_or("")
    }

    /// 只有 agent_settled 才是回合终态。agent_end 不是：它之后还可能有重试、
    /// 溢出恢复、压缩、steering 或 follow-up。
    pub fn is_run_terminal(&self) -> bool {
        matches!(self.kind, KernelEventKind::RunState(RunState::AgentSettled { .. }))
    }
}

/// KernelEvent 的归一类别。
#[derive(Debug, Clone, PartialEq)]
pub enum KernelEventKind {
    /// message_update 里的文本 / 思考 / 工具调用参数增量。
    MessageDelta(MessageDelta),
    /// message_start 的完整 message。
    MessageStart { message: Value },
    /// message_end 的权威最终 message。
    MessageEnd { message: Value },
    /// tool_execution_start。
    ToolStart { tool_call_id: String, tool_name: String, args: Value },
    /// tool_execution_update（partialResult 是工具给出的最新部分结果）。
    ToolUpdate { tool_call_id: String, tool_name: String, args: Value, partial_result: Value },
    /// tool_execution_end。
    ToolEnd {
        tool_call_id: String,
        tool_name: String,
        result: Value,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    /// agent / turn 的运行状态事件。收到 AgentSettled 才是真结束。
    RunState(RunState),
    /// 扩展错误、provider 流错误等。
    Error(ErrorEvent),
    /// 自动重试与摘要重试。
    AutoRetry(AutoRetryEvent),
    /// 压缩开始 / 结束。
    Compaction(CompactionEvent),
    /// 队列变化（steering / followUp 的完整当前队列）。
    QueueUpdate(QueueUpdate),
    /// 扩展 UI 请求（含需要应答的 dialog 与 fire-and-forget 的 notify 等）。
    Interaction(InteractionRequest),
    /// session_info_changed。
    SessionInfoChanged { name: Option<String> },
    /// thinking_level_changed。
    ThinkingLevelChanged { level: String },
    /// entry_appended。
    EntryAppended { entry: Value },
    /// RPC-only 的 bash_execution_update（id 对应发起 bash 的请求 id）。
    BashExecutionUpdate { id: Option<String>, delta: String },
    /// pi 子进程退出（just-pi 合成的结构化事件）。
    ProcessExited(ProcessExit),
    /// stdout 上一行无法解析成 JSON（just-pi 合成，line 为原文的 lossy 文本）。
    MalformedRecord { error: String, line: String },
    /// 没有匹配到 pending 请求 id 的 response（或缺失 id 的 parse response）。
    UnmatchedResponse(KernelResponse),
    /// 未知事件类型：raw 完整保留，供前向兼容。
    Unknown { event_type: String },
}

/// message_update 的细分。content_index 对应 assistant message 的 content block。
#[derive(Debug, Clone, PartialEq)]
pub enum MessageDelta {
    Text { content_index: u64, delta: String },
    Thinking { content_index: u64, delta: String },
    TextStart { content_index: u64 },
    TextEnd { content_index: u64, content: String },
    ThinkingStart { content_index: u64 },
    ThinkingEnd { content_index: u64, content: String },
    ToolCallStart { content_index: u64, id: String, tool_name: String },
    ToolCallDelta { content_index: u64, delta: String },
    ToolCallEnd { content_index: u64, tool_call: Value },
    Done { reason: Option<String> },
    ProviderError { reason: Option<String>, error: Option<String> },
    Other { event_type: String },
}

/// agent / turn 生命周期状态。
#[derive(Debug, Clone, PartialEq)]
pub enum RunState {
    /// agent_start：一次低层 agent 运行开始。
    AgentStart,
    /// agent_end：一次低层运行结束。will_retry 为 true 时还会重试；它永远不是终态。
    AgentEnd {
        will_retry: bool,
    },
    /// agent_settled：Pi 不会再自动继续。这是唯一的回合终态。
    AgentSettled {
        aborted: bool,
    },
    TurnStart,
    TurnEnd {
        message: Value,
        tool_results: Value,
    },
}

impl RunState {
    /// 只有 AgentSettled 返回 true（见 KernelEvent::is_run_terminal）。
    pub fn is_terminal(&self) -> bool {
        matches!(self, RunState::AgentSettled { .. })
    }
}

/// 错误类事件的归一。
#[derive(Debug, Clone, PartialEq)]
pub enum ErrorEvent {
    Extension { extension_path: String, event: String, error: String },
    Provider { reason: Option<String>, error: Option<String> },
    Other { message: String },
}

/// 自动重试 / 摘要重试事件。
#[derive(Debug, Clone, PartialEq)]
pub enum AutoRetryEvent {
    Start { attempt: u32, max_attempts: u32, delay_ms: u64, error_message: String },
    End { success: bool, attempt: Option<u32>, final_error: Option<String> },
    SummarizationScheduled { attempt: u32, max_attempts: u32, delay_ms: u64, error_message: String },
    SummarizationAttemptStart { source: String, reason: Option<String> },
    SummarizationFinished,
}

/// 压缩事件。
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionEvent {
    Start {
        reason: String,
    },
    End {
        reason: String,
        result: Option<Value>,
        aborted: bool,
        will_retry: bool,
        error_message: Option<String>,
    },
}

/// queue_update 的完整当前队列（元素形态保持 Value 以兼容未来）。
#[derive(Debug, Clone, PartialEq)]
pub struct QueueUpdate {
    pub steering: Vec<Value>,
    pub follow_up: Vec<Value>,
}

/// pi 子进程的退出结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessExit {
    /// 退出码（Windows 上通常总有；被信号终止时为 None）。
    pub code: Option<i32>,
    /// 退出码为 0 时 true。
    pub success: bool,
}

impl std::fmt::Display for ProcessExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "code={code} success={}", self.success),
            None => write!(f, "code=None success={}", self.success),
        }
    }
}

fn str_field(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn opt_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn value_text(value: Option<&Value>) -> Option<String> {
    value.map(|v| match v.as_str() {
        Some(s) => s.to_owned(),
        None => v.to_string(),
    })
}

fn values_array(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

fn classify(raw: &Value) -> KernelEventKind {
    let event_type = raw.get("type").and_then(Value::as_str).unwrap_or("");
    match event_type {
        "agent_start" => KernelEventKind::RunState(RunState::AgentStart),
        "agent_end" => {
            KernelEventKind::RunState(RunState::AgentEnd { will_retry: bool_field(raw, "willRetry") })
        }
        "agent_settled" => {
            KernelEventKind::RunState(RunState::AgentSettled { aborted: bool_field(raw, "aborted") })
        }
        "turn_start" => KernelEventKind::RunState(RunState::TurnStart),
        "turn_end" => KernelEventKind::RunState(RunState::TurnEnd {
            message: raw.get("message").cloned().unwrap_or(Value::Null),
            tool_results: raw.get("toolResults").cloned().unwrap_or(Value::Null),
        }),
        "message_start" => {
            KernelEventKind::MessageStart { message: raw.get("message").cloned().unwrap_or(Value::Null) }
        }
        "message_end" => {
            KernelEventKind::MessageEnd { message: raw.get("message").cloned().unwrap_or(Value::Null) }
        }
        "message_update" => KernelEventKind::MessageDelta(classify_message_update(raw)),
        "tool_execution_start" => KernelEventKind::ToolStart {
            tool_call_id: str_field(raw, "toolCallId"),
            tool_name: str_field(raw, "toolName"),
            args: raw.get("args").cloned().unwrap_or(Value::Null),
        },
        "tool_execution_update" => KernelEventKind::ToolUpdate {
            tool_call_id: str_field(raw, "toolCallId"),
            tool_name: str_field(raw, "toolName"),
            args: raw.get("args").cloned().unwrap_or(Value::Null),
            partial_result: raw.get("partialResult").cloned().unwrap_or(Value::Null),
        },
        "tool_execution_end" => KernelEventKind::ToolEnd {
            tool_call_id: str_field(raw, "toolCallId"),
            tool_name: str_field(raw, "toolName"),
            result: raw.get("result").cloned().unwrap_or(Value::Null),
            is_error: bool_field(raw, "isError"),
            duration_ms: opt_u64(raw, "durationMs"),
        },
        "queue_update" => KernelEventKind::QueueUpdate(QueueUpdate {
            steering: values_array(raw.get("steering")),
            follow_up: values_array(raw.get("followUp")),
        }),
        "compaction_start" => {
            KernelEventKind::Compaction(CompactionEvent::Start { reason: str_field(raw, "reason") })
        }
        "compaction_end" => KernelEventKind::Compaction(CompactionEvent::End {
            reason: str_field(raw, "reason"),
            result: raw.get("result").cloned(),
            aborted: bool_field(raw, "aborted"),
            will_retry: bool_field(raw, "willRetry"),
            error_message: opt_str(raw, "errorMessage"),
        }),
        "auto_retry_start" => KernelEventKind::AutoRetry(AutoRetryEvent::Start {
            attempt: u64_field(raw, "attempt") as u32,
            max_attempts: u64_field(raw, "maxAttempts") as u32,
            delay_ms: u64_field(raw, "delayMs"),
            error_message: str_field(raw, "errorMessage"),
        }),
        "auto_retry_end" => KernelEventKind::AutoRetry(AutoRetryEvent::End {
            success: bool_field(raw, "success"),
            attempt: opt_u64(raw, "attempt").map(|v| v as u32),
            final_error: opt_str(raw, "finalError"),
        }),
        "summarization_retry_scheduled" => {
            KernelEventKind::AutoRetry(AutoRetryEvent::SummarizationScheduled {
                attempt: u64_field(raw, "attempt") as u32,
                max_attempts: u64_field(raw, "maxAttempts") as u32,
                delay_ms: u64_field(raw, "delayMs"),
                error_message: str_field(raw, "errorMessage"),
            })
        }
        "summarization_retry_attempt_start" => {
            KernelEventKind::AutoRetry(AutoRetryEvent::SummarizationAttemptStart {
                source: str_field(raw, "source"),
                reason: opt_str(raw, "reason"),
            })
        }
        "summarization_retry_finished" => KernelEventKind::AutoRetry(AutoRetryEvent::SummarizationFinished),
        "session_info_changed" => KernelEventKind::SessionInfoChanged { name: opt_str(raw, "name") },
        "thinking_level_changed" => KernelEventKind::ThinkingLevelChanged { level: str_field(raw, "level") },
        "entry_appended" => {
            KernelEventKind::EntryAppended { entry: raw.get("entry").cloned().unwrap_or(Value::Null) }
        }
        "bash_execution_update" => {
            KernelEventKind::BashExecutionUpdate { id: opt_str(raw, "id"), delta: str_field(raw, "delta") }
        }
        "extension_error" => KernelEventKind::Error(ErrorEvent::Extension {
            extension_path: str_field(raw, "extensionPath"),
            event: str_field(raw, "event"),
            error: str_field(raw, "error"),
        }),
        "extension_ui_request" => match InteractionRequest::from_value(raw) {
            Some(request) => KernelEventKind::Interaction(request),
            None => KernelEventKind::Unknown { event_type: event_type.to_owned() },
        },
        "error" => KernelEventKind::Error(ErrorEvent::Other { message: str_field(raw, "error") }),
        _ => KernelEventKind::Unknown { event_type: event_type.to_owned() },
    }
}

fn classify_message_update(raw: &Value) -> MessageDelta {
    let nested = raw.get("assistantMessageEvent").unwrap_or(&Value::Null);
    let event_type = nested.get("type").and_then(Value::as_str).unwrap_or("");
    let content_index = u64_field(nested, "contentIndex");
    match event_type {
        "text_delta" => MessageDelta::Text { content_index, delta: str_field(nested, "delta") },
        "thinking_delta" => MessageDelta::Thinking { content_index, delta: str_field(nested, "delta") },
        "text_start" => MessageDelta::TextStart { content_index },
        "text_end" => MessageDelta::TextEnd { content_index, content: str_field(nested, "content") },
        "thinking_start" => MessageDelta::ThinkingStart { content_index },
        "thinking_end" => MessageDelta::ThinkingEnd { content_index, content: str_field(nested, "content") },
        "toolcall_start" => MessageDelta::ToolCallStart {
            content_index,
            id: str_field(nested, "id"),
            tool_name: str_field(nested, "toolName"),
        },
        "toolcall_delta" => MessageDelta::ToolCallDelta { content_index, delta: str_field(nested, "delta") },
        "toolcall_end" => MessageDelta::ToolCallEnd {
            content_index,
            tool_call: nested.get("toolCall").cloned().unwrap_or(Value::Null),
        },
        "done" => MessageDelta::Done { reason: opt_str(nested, "reason") },
        "error" => MessageDelta::ProviderError {
            reason: opt_str(nested, "reason"),
            error: value_text(nested.get("error")),
        },
        other => MessageDelta::Other { event_type: other.to_owned() },
    }
}
