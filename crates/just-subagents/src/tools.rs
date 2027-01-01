//! 5 个子代理模型工具的宿主处理器（契约 §5.1 固定签名）。

use std::fmt;

use serde_json::{Value, json};

use crate::manager::{SubagentManager, SubagentStatus};

/// 子代理工具的调用上下文：发起调用的会话（主会话或子代理会话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentToolContext {
    /// 调用者会话 id（决定可见后代、深度与收件箱）。
    pub conversation_id: String,
}

impl SubagentToolContext {
    /// 构造上下文。
    pub fn new(conversation_id: impl Into<String>) -> Self {
        Self { conversation_id: conversation_id.into() }
    }
}

/// 子代理工具错误（稳定错误码 + 中文可操作消息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentToolError {
    code: &'static str,
    message: String,
}

impl SubagentToolError {
    /// 参数非法。
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self { code: "invalid_input", message: message.into() }
    }

    /// 不允许（深度/开关/祖先约束）。
    pub fn not_allowed(message: impl Into<String>) -> Self {
        Self { code: "not_allowed", message: message.into() }
    }

    /// 找不到目标。
    pub fn not_found(message: impl Into<String>) -> Self {
        Self { code: "not_found", message: message.into() }
    }

    /// 并发/重名等冲突。
    pub fn conflict(message: impl Into<String>) -> Self {
        Self { code: "conflict", message: message.into() }
    }

    /// 内部/传输错误。
    pub fn internal(message: impl Into<String>) -> Self {
        Self { code: "internal", message: message.into() }
    }

    /// 稳定错误码。
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// 中文可操作消息。
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for SubagentToolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}（{}）", self.message, self.code)
    }
}

impl std::error::Error for SubagentToolError {}

fn object_params<'a>(
    name: &str,
    params: &'a Value,
) -> Result<&'a serde_json::Map<String, Value>, SubagentToolError> {
    if params.is_null() {
        return Err(SubagentToolError::invalid_input(format!("{name} 需要 JSON 对象参数")));
    }
    params
        .as_object()
        .ok_or_else(|| SubagentToolError::invalid_input(format!("{name} 的参数必须是 JSON 对象")))
}

fn required_string(
    params: &serde_json::Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<String, SubagentToolError> {
    let value = params
        .get(key)
        .ok_or_else(|| SubagentToolError::invalid_input(format!("{tool} 缺少必填参数 {key}")))?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| SubagentToolError::invalid_input(format!("{tool} 的参数 {key} 必须是字符串")))
}

/// 处理一个子代理模型工具调用。
///
/// 工具名固定为：subagent、list_agents、send_message、wait_agent、interrupt_agent。
/// 参数与返回 JSON 按设计文档 §6.1；错误文本中文、稳定错误码。
pub fn handle_subagent_tool(
    manager: &SubagentManager,
    ctx: &SubagentToolContext,
    name: &str,
    params: &Value,
) -> Result<Value, SubagentToolError> {
    match name {
        "subagent" => {
            let object = object_params(name, params)?;
            let description = required_string(object, "description", name)?;
            let prompt = required_string(object, "prompt", name)?;
            let explicit_name = match object.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(value)) => Some(value.as_str()),
                Some(_) => {
                    return Err(SubagentToolError::invalid_input("subagent 的参数 name 必须是字符串"));
                }
            };
            let result = manager.spawn(&ctx.conversation_id, &description, &prompt, explicit_name)?;
            Ok(json!({ "agent_id": result.agent_id, "name": result.name }))
        }
        "list_agents" => {
            let _ = object_params(name, params)?;
            let list = manager.list_agents(&ctx.conversation_id)?;
            let agents: Vec<Value> = list
                .agents
                .into_iter()
                .map(|entry| {
                    let mut item = json!({
                        "id": entry.id,
                        "name": entry.name,
                        "description": entry.description,
                        "status": entry.status.as_str(),
                        "depth": entry.depth,
                        "parent_id": entry.parent_id,
                    });
                    if let Some(completed) = entry.last_turn_completed {
                        item["last_turn_completed"] = Value::Bool(completed);
                    }
                    item
                })
                .collect();
            Ok(json!({
                "running": list.running,
                "limit": list.limit,
                "agents": agents,
            }))
        }
        "send_message" => {
            let object = object_params(name, params)?;
            let agent = required_string(object, "agent", name)?;
            let message = required_string(object, "message", name)?;
            let result = manager.send(&ctx.conversation_id, &agent, &message)?;
            Ok(json!({ "message_id": result.message_id, "status": result.status }))
        }
        "wait_agent" => {
            let object = object_params(name, params)?;
            let timeout_ms = match object.get("timeout_ms") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let Some(number) = value.as_u64() else {
                        return Err(SubagentToolError::invalid_input(
                            "wait_agent 的 timeout_ms 必须是非负整数",
                        ));
                    };
                    Some(number)
                }
            };
            let result = manager.wait_agent(&ctx.conversation_id, timeout_ms)?;
            let notifications: Vec<Value> = result
                .notifications
                .into_iter()
                .map(|notification| {
                    json!({
                        "agent_id": notification.agent_id,
                        "name": notification.name,
                        "status": notification.status,
                        "result_text": notification.result_text,
                    })
                })
                .collect();
            Ok(json!({ "timedOut": result.timed_out, "notifications": notifications }))
        }
        "interrupt_agent" => {
            let object = object_params(name, params)?;
            let agent = required_string(object, "agent", name)?;
            manager.interrupt(&ctx.conversation_id, &agent)?;
            Ok(json!({ "accepted": true }))
        }
        other => Err(SubagentToolError::invalid_input(format!(
            "未知的子代理工具「{other}」；可用：subagent、list_agents、send_message、wait_agent、interrupt_agent"
        ))),
    }
}

/// 供测试/调用方构造最小通知 JSON（wait_agent 返回形状）。
pub fn notification_json(notification: &crate::manager::SubagentNotification) -> Value {
    json!({
        "agent_id": notification.agent_id,
        "name": notification.name,
        "status": notification.status,
        "result_text": notification.result_text,
    })
}

#[allow(dead_code)]
fn _status_label(status: SubagentStatus) -> &'static str {
    status.label_zh()
}
