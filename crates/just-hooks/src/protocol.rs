//! stdin/stdout 协议与退出码解释。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::HookEvent;
use crate::output::{apply_output_limit, DEFAULT_ADDITIONAL_CONTEXT_TOKENS};

/// Hook stdin 公共字段与事件专属字段。
#[derive(Debug, Clone)]
pub struct HookInvocation {
    pub event: HookEvent,
    pub session_id: String,
    pub transcript_path: String,
    pub cwd: String,
    pub model: Option<String>,
    pub turn_id: Option<String>,
    pub permission_mode: Option<String>,
    pub extra: Map<String, Value>,
}

impl HookInvocation {
    /// 创建只含公共字段的调用。
    pub fn new(
        event: HookEvent,
        session_id: impl Into<String>,
        transcript_path: impl Into<String>,
        cwd: impl Into<String>,
    ) -> Self {
        Self {
            event,
            session_id: session_id.into(),
            transcript_path: transcript_path.into(),
            cwd: cwd.into(),
            model: None,
            turn_id: None,
            permission_mode: None,
            extra: Map::new(),
        }
    }

    /// 序列化为 stdin JSON 对象。
    pub fn to_json(&self) -> Value {
        // 先放事件专属字段，再写公共字段，避免 payload 覆盖 session_id/hook_event_name 等。
        let mut object = self.extra.clone();
        object.insert("session_id".to_owned(), Value::String(self.session_id.clone()));
        object.insert("transcript_path".to_owned(), Value::String(self.transcript_path.clone()));
        object.insert("cwd".to_owned(), Value::String(self.cwd.clone()));
        object.insert("hook_event_name".to_owned(), Value::String(self.event.codex_name().to_owned()));
        if let Some(model) = &self.model {
            object.insert("model".to_owned(), Value::String(model.clone()));
        }
        if let Some(turn_id) = &self.turn_id {
            object.insert("turn_id".to_owned(), Value::String(turn_id.clone()));
        }
        if let Some(permission_mode) = &self.permission_mode {
            object.insert("permission_mode".to_owned(), Value::String(permission_mode.clone()));
        }
        Value::Object(object)
    }
}

/// 构造一个 Hook stdin JSON（便捷函数）。
pub fn build_hook_input(invocation: &HookInvocation) -> Value {
    invocation.to_json()
}

/// PermissionRequest 的 decision.behavior。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionBehavior {
    Allow,
    Deny,
}

/// PermissionRequest hookSpecificOutput.decision。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionBehaviorDecision {
    pub behavior: PermissionBehavior,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default, rename = "updatedInput")]
    pub updated_input: Option<Value>,
}

/// PreToolUse permissionDecision。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionDecision {
    Allow,
    Deny,
    Ask,
}

/// stdout.hookSpecificOutput（未知字段一律解析失败）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookSpecificOutput {
    #[serde(default, rename = "hookEventName")]
    pub hook_event_name: Option<String>,
    #[serde(default, rename = "permissionDecision")]
    pub permission_decision: Option<PermissionDecision>,
    #[serde(default, rename = "permissionDecisionReason")]
    pub permission_decision_reason: Option<String>,
    #[serde(default, rename = "updatedInput")]
    pub updated_input: Option<Value>,
    #[serde(default, rename = "additionalContext")]
    pub additional_context: Option<String>,
    #[serde(default)]
    pub decision: Option<PermissionBehaviorDecision>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HookStdout {
    #[serde(default, rename = "continue")]
    continue_: Option<bool>,
    #[serde(default, rename = "stopReason")]
    stop_reason: Option<String>,
    #[serde(default, rename = "systemMessage")]
    system_message: Option<String>,
    #[serde(default, rename = "suppressOutput")]
    suppress_output: Option<bool>,
    #[serde(default)]
    decision: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default, rename = "hookSpecificOutput")]
    hook_specific_output: Option<HookSpecificOutput>,
}

/// 规范化后的 Hook 输出（协议层）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookOutput {
    #[serde(rename = "continue")]
    pub continue_: Option<bool>,
    pub stop_reason: Option<String>,
    pub system_message: Option<String>,
    pub suppress_output: Option<bool>,
    /// 顶层 `decision:"block"` 或退出码 2 导致的阻断。
    pub block: bool,
    pub block_reason: Option<String>,
    pub permission_decision: Option<PermissionDecision>,
    pub permission_decision_reason: Option<String>,
    pub updated_input: Option<Value>,
    pub additional_context: Option<String>,
    pub permission_behavior: Option<PermissionBehavior>,
    pub permission_message: Option<String>,
}

/// 协议结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookProtocolStatus {
    Completed,
    Blocked,
    Failed,
}

/// 退出码/stdout 解释结果。
#[derive(Debug, Clone, PartialEq)]
pub struct HookProtocolResult {
    pub status: HookProtocolStatus,
    pub output: HookOutput,
    pub reason: Option<String>,
    pub error: Option<String>,
}

/// 解析 exit 0 的 stdout。
pub fn parse_stdout(event: HookEvent, stdout: &str) -> Result<HookOutput, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(HookOutput::default());
    }
    let parsed: HookStdout = match serde_json::from_str(trimmed) {
        Ok(parsed) => parsed,
        Err(error) => {
            if event.allows_plain_text() {
                return Ok(HookOutput {
                    additional_context: Some(stdout.to_owned()),
                    ..HookOutput::default()
                });
            }
            return Err(format!("stdout 不是合法 JSON：{error}"));
        }
    };
    if let Some(specific) = &parsed.hook_specific_output {
        if let Some(name) = &specific.hook_event_name {
            if name != event.codex_name() {
                return Err(format!(
                    "hookSpecificOutput.hookEventName 为 {name}，与当前事件 {} 不一致",
                    event.codex_name()
                ));
            }
        }
    }
    if let Some(decision) = &parsed.decision {
        if decision != "block" {
            return Err(format!("不支持的顶层 decision：{decision}"));
        }
    }
    let specific = parsed.hook_specific_output.unwrap_or_default();
    let block = parsed.decision.as_deref() == Some("block");
    let block_reason = if block {
        Some(parsed.reason.clone().unwrap_or_else(|| "Hook 阻断了该操作".to_owned()))
    } else {
        None
    };
    Ok(HookOutput {
        continue_: parsed.continue_,
        stop_reason: parsed.stop_reason,
        system_message: parsed.system_message,
        suppress_output: parsed.suppress_output,
        block,
        block_reason,
        permission_decision: specific.permission_decision,
        permission_decision_reason: specific.permission_decision_reason,
        updated_input: specific.updated_input,
        additional_context: specific.additional_context,
        permission_behavior: specific.decision.as_ref().map(|decision| decision.behavior),
        permission_message: specific.decision.and_then(|decision| decision.message),
    })
}

/// 解释一次进程执行结果（退出码/超时/取消/stdout/stderr）。
pub fn interpret_result(
    event: HookEvent,
    exit_code: Option<i32>,
    termination: crate::executor::HookTermination,
    stdout: &str,
    stderr: &str,
) -> HookProtocolResult {
    use crate::executor::HookTermination;
    if termination == HookTermination::TimedOut {
        return HookProtocolResult {
            status: HookProtocolStatus::Failed,
            output: HookOutput::default(),
            reason: None,
            error: Some("Hook 执行超时".to_owned()),
        };
    }
    if termination == HookTermination::Cancelled {
        return HookProtocolResult {
            status: HookProtocolStatus::Failed,
            output: HookOutput::default(),
            reason: None,
            error: Some("Hook 执行已取消".to_owned()),
        };
    }
    match exit_code {
        Some(0) => match parse_stdout(event, stdout) {
            Ok(output) => {
                if output.block {
                    let reason =
                        output.block_reason.clone().unwrap_or_else(|| "Hook 阻断了该操作".to_owned());
                    HookProtocolResult {
                        status: HookProtocolStatus::Blocked,
                        output,
                        reason: Some(reason),
                        error: None,
                    }
                } else {
                    HookProtocolResult {
                        status: HookProtocolStatus::Completed,
                        output,
                        reason: None,
                        error: None,
                    }
                }
            }
            Err(error) => HookProtocolResult {
                status: HookProtocolStatus::Failed,
                output: HookOutput::default(),
                reason: None,
                error: Some(error),
            },
        },
        Some(2) => {
            let reason = stderr.trim();
            if event.is_blockable() && !reason.is_empty() {
                HookProtocolResult {
                    status: HookProtocolStatus::Blocked,
                    output: HookOutput {
                        block: true,
                        block_reason: Some(reason.to_owned()),
                        ..HookOutput::default()
                    },
                    reason: Some(reason.to_owned()),
                    error: None,
                }
            } else if !event.is_blockable() {
                HookProtocolResult {
                    status: HookProtocolStatus::Failed,
                    output: HookOutput::default(),
                    reason: None,
                    error: Some(format!("事件 {} 不支持 exit 2 阻断", event.codex_name())),
                }
            } else {
                HookProtocolResult {
                    status: HookProtocolStatus::Failed,
                    output: HookOutput::default(),
                    reason: None,
                    error: Some("Hook 以 exit 2 退出但 stderr 为空，无法作为阻断原因".to_owned()),
                }
            }
        }
        Some(code) => HookProtocolResult {
            status: HookProtocolStatus::Failed,
            output: HookOutput::default(),
            reason: None,
            error: Some(if stderr.trim().is_empty() {
                format!("Hook 退出码 {code}")
            } else {
                format!("Hook 退出码 {code}：{}", stderr.trim())
            }),
        },
        None => HookProtocolResult {
            status: HookProtocolStatus::Failed,
            output: HookOutput::default(),
            reason: None,
            error: Some("Hook 未返回退出码".to_owned()),
        },
    }
}

/// 应用 additionalContext 阈值（默认 2500 tokens），供运行时调用。
pub fn limit_additional_context(text: &str, limit_tokens: usize, session_id: &str) -> String {
    apply_output_limit(text, limit_tokens, session_id).text
}

/// 默认阈值（便于调用方显式使用）。
pub fn default_context_limit() -> usize {
    DEFAULT_ADDITIONAL_CONTEXT_TOKENS
}
