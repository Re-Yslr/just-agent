//! 工作流桥原生客户端：替代 pi 扩展 `just-flow-tools` 的进程内实现。
//!
//! 当会话的运行时 overlay 携带 `JUST_FLOW_BRIDGE_URL` / `JUST_FLOW_TOKEN` /
//! `JUST_FLOW_CONVERSATION_ID` 时，内核在回合开始前向桥拉取 turn-context
//! （隐藏 Loader 上下文、分发工具绑定、overlay MCP），并把 `flow_dispatch_*`
//! 工具调用转发到桥的 `/flow/dispatch`。协议与旧扩展完全一致（protocol=1）。

use serde_json::{Value, json};

/// 从运行时环境变量解析出的工作流桥绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowEnv {
    /// 桥的回环 URL（127.0.0.1）。
    pub url: String,
    /// 能力令牌（只在本进程内使用，不落盘、不进提示词）。
    pub token: String,
    /// 绑定的工作流对话 id。
    pub conversation_id: String,
    /// 单次 IPC 调用超时（毫秒）。
    pub timeout_ms: u32,
}

impl FlowEnv {
    /// 从 overlay 环境变量解析；三个必需变量齐全才返回 Some。
    pub fn from_extra_env(env: &[(String, String)]) -> Option<Self> {
        let get = |key: &str| -> Option<String> {
            env.iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let url = get("JUST_FLOW_BRIDGE_URL")?;
        let token = get("JUST_FLOW_TOKEN")?;
        let conversation_id = get("JUST_FLOW_CONVERSATION_ID")?;
        let timeout_ms = get("JUST_FLOW_TIMEOUT_MS")
            .and_then(|raw| raw.parse::<u32>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(15_000);
        Some(Self { url, token, conversation_id, timeout_ms })
    }
}

/// 一个分发工具绑定（与桥 turn-context 的 dispatch_tools 元素同构）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowDispatchBinding {
    pub tool_name: String,
    pub dispatch_node_id: String,
    pub targets: Vec<String>,
    pub description: String,
}

/// 一次回合的工作流上下文（turn-context 响应的 data）。
#[derive(Debug, Clone, Default)]
pub struct FlowTurnContext {
    pub hidden_context_text: String,
    pub hidden_context_digest: String,
    pub dispatch_tools: Vec<FlowDispatchBinding>,
    /// overlay MCP：(服务器名, pi mcpServers 同构配置)。
    pub mcp_servers: Vec<(String, Value)>,
}

/// 桥返回的结构化错误（保留错误码与逐项明细，供模型在本回合修正）。
#[derive(Debug, Clone)]
pub struct FlowError {
    pub code: String,
    pub message: String,
    pub errors: Vec<Value>,
}

impl std::fmt::Display for FlowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}（{}）", self.message, self.code)
    }
}

fn transport_error(message: String) -> FlowError {
    let entry = json!({"code": "transport", "message": message});
    FlowError { code: "transport".to_owned(), message, errors: vec![entry] }
}

fn request(env: &FlowEnv, route: &str, payload: Value) -> Result<Value, FlowError> {
    let url = format!("{}{}", env.url.trim_end_matches('/'), route);
    let headers = vec![
        ("x-just-flow-token".to_owned(), env.token.clone()),
        ("x-just-flow-conversation".to_owned(), env.conversation_id.clone()),
    ];
    let mut body = match payload {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    body.insert("protocol".to_owned(), json!(1));
    body.insert("conversation_id".to_owned(), json!(env.conversation_id));
    let body_text = Value::Object(body).to_string();
    let response = just_platform_win::post_json(&url, &headers, &body_text, env.timeout_ms)
        .map_err(|error| transport_error(format!("工作流桥请求失败：{error}")))?;
    let value: Value = serde_json::from_str(&response.body).map_err(|error| {
        transport_error(format!("工作流桥响应不是合法 JSON（HTTP {}）：{error}", response.status))
    })?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let error = value.get("error").cloned().unwrap_or(Value::Null);
        let code = error.get("code").and_then(Value::as_str).unwrap_or("bridge_error").to_owned();
        let message = error.get("message").and_then(Value::as_str).unwrap_or("工作流桥返回失败").to_owned();
        let errors = value
            .get("errors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![json!({"code": code, "message": message})]);
        return Err(FlowError { code, message, errors });
    }
    Ok(value.get("data").cloned().unwrap_or_else(|| json!({})))
}

/// 拉取当前活动回合的工作流上下文（等价旧扩展的 before_agent_start refresh）。
pub fn fetch_turn_context(env: &FlowEnv) -> Result<FlowTurnContext, FlowError> {
    let data = request(env, "/flow/turn-context", json!({"reason": "before_agent_start"}))?;
    let mut context = FlowTurnContext {
        hidden_context_text: data.get("hidden_context_text").and_then(Value::as_str).unwrap_or("").to_owned(),
        hidden_context_digest: data
            .get("hidden_context_digest")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        ..Default::default()
    };
    if let Some(tools) = data.get("dispatch_tools").and_then(Value::as_array) {
        for tool in tools {
            let Some(name) = tool.get("tool_name").and_then(Value::as_str).filter(|name| !name.is_empty())
            else {
                continue;
            };
            context.dispatch_tools.push(FlowDispatchBinding {
                tool_name: name.to_owned(),
                dispatch_node_id: tool
                    .get("dispatch_node_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                targets: tool
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default(),
                description: tool.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
            });
        }
    }
    if let Some(servers) = data.get("mcp_servers").and_then(Value::as_array) {
        for server in servers {
            let Some(name) = server.get("name").and_then(Value::as_str).filter(|name| !name.is_empty())
            else {
                continue;
            };
            let Some(config) = server.get("config").filter(|config| config.is_object()) else {
                continue;
            };
            context.mcp_servers.push((name.to_owned(), config.clone()));
        }
    }
    Ok(context)
}

/// 把一次分发工具调用转发给桥（等价旧扩展的 /flow/dispatch）。
pub fn dispatch(
    env: &FlowEnv,
    tool_name: &str,
    tool_call_id: &str,
    sequence: u64,
    target_name: &str,
    prompt: &str,
) -> Result<Value, FlowError> {
    request(
        env,
        "/flow/dispatch",
        json!({
            "tool_name": tool_name,
            "tool_call_id": tool_call_id,
            "request_id": format!("just-flow-dispatch-{sequence}:{tool_call_id}"),
            "params": {"target_name": target_name, "prompt": prompt},
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_env_requires_all_three_variables_and_parses_timeout() {
        assert!(FlowEnv::from_extra_env(&[]).is_none());
        let partial = vec![
            ("JUST_FLOW_BRIDGE_URL".to_owned(), "http://127.0.0.1:1".to_owned()),
            ("JUST_FLOW_TOKEN".to_owned(), "t".to_owned()),
        ];
        assert!(FlowEnv::from_extra_env(&partial).is_none());
        let full = vec![
            ("JUST_FLOW_BRIDGE_URL".to_owned(), "http://127.0.0.1:1".to_owned()),
            ("JUST_FLOW_TOKEN".to_owned(), "t".to_owned()),
            ("JUST_FLOW_CONVERSATION_ID".to_owned(), "conv-1".to_owned()),
            ("JUST_FLOW_TIMEOUT_MS".to_owned(), "20000".to_owned()),
        ];
        let env = FlowEnv::from_extra_env(&full).unwrap();
        assert_eq!(env.conversation_id, "conv-1");
        assert_eq!(env.timeout_ms, 20000);
        let default_timeout = FlowEnv::from_extra_env(&full[..3]).unwrap();
        assert_eq!(default_timeout.timeout_ms, 15_000);
    }
}
