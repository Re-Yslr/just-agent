//! JSONL 协议 envelope。
//!
//! 一行一个 JSON 对象（`\n` 结尾），四种消息：
//!
//! - `{"type":"request","id":1,"method":"echo","params":{}}`
//! - `{"type":"response","id":1,"result":{}}` 或 `{"type":"error","id":1,"error":{"code":"...","message":"..."}}`
//! - `{"type":"event","event":"echo.emitted","params":{}}`
//! - `{"type":"notification","method":"log","params":{}}`
//!
//! 为兼容 pi-gpui protocol 1 的写法，解析时也接受没有 `type` 字段的行：
//! `id`+`method` 视为 request，`id`+`result`/`error` 视为 response，
//! `event` 视为 event，只有 `method` 的视为 notification。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// 本 crate 的协议版本。
pub const PROTOCOL_VERSION: u32 = 1;

/// 错误响应体。`code` 是稳定的机器可读字符串。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ErrorPayload {
    /// 便捷构造。
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), data: None }
    }
}

/// 一条协议消息。
#[derive(Debug, Clone, PartialEq)]
pub enum WireMessage {
    /// 请求：期望对方用同 id 的 response/error 回答。
    Request { id: u64, method: String, params: Value },
    /// 成功响应。
    Response { id: u64, result: Value },
    /// 失败响应。
    Error { id: u64, error: ErrorPayload },
    /// 插件主动发出的结构化事件。
    Event { event: String, params: Value },
    /// 无 id 的即发即忘通知。
    Notification { method: String, params: Value },
}

impl WireMessage {
    /// 构造 request。
    pub fn request(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self::Request { id, method: method.into(), params }
    }

    /// 构造成功 response。
    pub fn response(id: u64, result: Value) -> Self {
        Self::Response { id, result }
    }

    /// 构造失败 response。
    pub fn error(id: u64, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error { id, error: ErrorPayload::new(code, message) }
    }

    /// 构造 event。
    pub fn event(event: impl Into<String>, params: Value) -> Self {
        Self::Event { event: event.into(), params }
    }

    /// 构造 notification。
    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self::Notification { method: method.into(), params }
    }

    /// 转成带 `type` 判别字段的 JSON 对象。
    pub fn to_json(&self) -> Value {
        match self {
            Self::Request { id, method, params } => json!({
                "type": "request",
                "id": id,
                "method": method,
                "params": params,
            }),
            Self::Response { id, result } => json!({
                "type": "response",
                "id": id,
                "result": result,
            }),
            Self::Error { id, error } => {
                let mut payload = json!({"code": error.code, "message": error.message});
                if let Some(data) = &error.data {
                    payload["data"] = data.clone();
                }
                json!({"type": "error", "id": id, "error": payload})
            }
            Self::Event { event, params } => json!({
                "type": "event",
                "event": event,
                "params": params,
            }),
            Self::Notification { method, params } => json!({
                "type": "notification",
                "method": method,
                "params": params,
            }),
        }
    }

    /// 序列化成一条 JSONL 行（带结尾 `\n`）。`Value` 一定能序列化。
    pub fn to_line(&self) -> String {
        let mut line = serde_json::to_string(&self.to_json()).unwrap_or_else(|_| "{}".to_string());
        line.push('\n');
        line
    }
}

/// 解析一行 JSON；允许前后空白。
pub fn parse_line(line: &str) -> Result<WireMessage, String> {
    let value: Value = serde_json::from_str(line.trim()).map_err(|err| format!("非法 JSON：{err}"))?;
    parse_value(value)
}

/// 解析一个 JSON 值成 [`WireMessage`]（含对无 `type` pi-gpui 写法的兼容推断）。
pub fn parse_value(value: Value) -> Result<WireMessage, String> {
    let object = value.as_object().ok_or_else(|| "协议消息必须是 JSON 对象".to_string())?;
    let type_name = object.get("type").and_then(Value::as_str);

    match type_name {
        Some("request") => parse_request(object),
        Some("response") => parse_response(object, false),
        Some("error") => parse_response(object, true),
        Some("event") => parse_event(object),
        Some("notification") => parse_notification(object),
        Some(other) => Err(format!("未知的协议消息类型：{other}")),
        None => {
            if object.contains_key("id") && object.contains_key("method") {
                parse_request(object)
            } else if object.contains_key("id")
                && (object.contains_key("result") || object.contains_key("error"))
            {
                parse_response(object, object.contains_key("error") && !object.contains_key("result"))
            } else if object.contains_key("event") {
                parse_event(object)
            } else if object.contains_key("method") {
                parse_notification(object)
            } else {
                Err("无法识别的协议消息：缺少 type/method/id 字段".to_string())
            }
        }
    }
}

fn parse_request(object: &serde_json::Map<String, Value>) -> Result<WireMessage, String> {
    let id = parse_id(object.get("id"))?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| "request 缺少字符串 method".to_string())?
        .to_string();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Ok(WireMessage::Request { id, method, params })
}

fn parse_response(object: &serde_json::Map<String, Value>, force_error: bool) -> Result<WireMessage, String> {
    let id = parse_id(object.get("id"))?;
    if force_error || object.contains_key("error") {
        let error_value = object.get("error").ok_or_else(|| "error 响应缺少 error 字段".to_string())?;
        let error = parse_error_payload(error_value.clone())?;
        return Ok(WireMessage::Error { id, error });
    }
    let result = object.get("result").cloned().unwrap_or(Value::Null);
    Ok(WireMessage::Response { id, result })
}

fn parse_error_payload(value: Value) -> Result<ErrorPayload, String> {
    match value {
        Value::String(message) => Ok(ErrorPayload::new("error", message)),
        Value::Object(ref object) => {
            let code = object.get("code").and_then(Value::as_str).unwrap_or("error").to_string();
            let message =
                object.get("message").and_then(Value::as_str).unwrap_or("插件返回了错误").to_string();
            let data = object.get("data").cloned();
            Ok(ErrorPayload { code, message, data })
        }
        _ => Err("error 字段必须是对象或字符串".to_string()),
    }
}

fn parse_event(object: &serde_json::Map<String, Value>) -> Result<WireMessage, String> {
    let event = object
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(|| "event 消息缺少字符串 event 字段".to_string())?
        .to_string();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Ok(WireMessage::Event { event, params })
}

fn parse_notification(object: &serde_json::Map<String, Value>) -> Result<WireMessage, String> {
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| "notification 缺少字符串 method".to_string())?
        .to_string();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Ok(WireMessage::Notification { method, params })
}

fn parse_id(value: Option<&Value>) -> Result<u64, String> {
    match value {
        Some(Value::Number(number)) => number.as_u64().ok_or_else(|| "id 必须是非负整数".to_string()),
        Some(Value::String(text)) => text.parse::<u64>().map_err(|_| "id 必须是非负整数".to_string()),
        _ => Err("消息缺少数字 id".to_string()),
    }
}
