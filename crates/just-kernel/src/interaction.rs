//! pi RPC 扩展 UI 子协议：extension_ui_request 的归一与应答。
//!
//! dialog 型（select / confirm / input / editor）必须由上层回答，just-pi 会把它们
//! 放进待回答列表并通过 KernelEventKind::Interaction 暴露，绝不吞掉。fire-and-forget
//! 型（notify / setStatus / setWidget / setTitle / set_editor_text）也同样作为
//! Interaction 事件交给上层，但不需要应答。

use serde_json::Value;

/// 一条 extension_ui_request 的归一。
#[derive(Debug, Clone, PartialEq)]
pub struct InteractionRequest {
    /// pi 给出的唯一请求 id（应答时原样回传）。
    pub id: String,
    /// 原始 method 字符串。
    pub method: String,
    /// 按 method 解析出的结构。
    pub kind: InteractionKind,
    /// 原始 JSON 记录。
    pub raw: Value,
}

/// extension_ui_request 的 method 分类。
#[derive(Debug, Clone, PartialEq)]
pub enum InteractionKind {
    Select {
        title: String,
        options: Vec<String>,
        timeout_ms: Option<u64>,
    },
    Confirm {
        title: String,
        message: String,
        timeout_ms: Option<u64>,
    },
    Input {
        title: String,
        placeholder: Option<String>,
        timeout_ms: Option<u64>,
    },
    Editor {
        title: String,
        prefill: Option<String>,
    },
    Notify {
        message: String,
        notify_type: Option<String>,
    },
    SetStatus {
        status_key: String,
        status_text: Option<String>,
    },
    SetWidget {
        widget_key: String,
        widget_lines: Option<Vec<String>>,
        widget_placement: Option<String>,
    },
    SetTitle {
        title: String,
    },
    SetEditorText {
        text: String,
    },
    /// 未来新增的 method：raw 里保留全部信息。
    Other,
}

impl InteractionRequest {
    /// 从 extension_ui_request 的 JSON 记录解析；不是该类型或缺 id 时返回 None。
    pub fn from_value(value: &Value) -> Option<Self> {
        if value.get("type").and_then(Value::as_str) != Some("extension_ui_request") {
            return None;
        }
        let id = value.get("id").and_then(Value::as_str)?.to_owned();
        let method = value.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = kind_from_value(&method, value);
        Some(Self { id, method, kind, raw: value.clone() })
    }

    /// 是否必须向 pi 发送 extension_ui_response（dialog 型）。
    pub fn expects_response(&self) -> bool {
        matches!(
            self.kind,
            InteractionKind::Select { .. }
                | InteractionKind::Confirm { .. }
                | InteractionKind::Input { .. }
                | InteractionKind::Editor { .. }
        )
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| item.as_str().unwrap_or_default().to_owned()).collect())
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn opt_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn kind_from_value(method: &str, value: &Value) -> InteractionKind {
    match method {
        "select" => InteractionKind::Select {
            title: text(value, "title"),
            options: string_list(value.get("options")).unwrap_or_default(),
            timeout_ms: opt_u64(value, "timeout"),
        },
        "confirm" => InteractionKind::Confirm {
            title: text(value, "title"),
            message: text(value, "message"),
            timeout_ms: opt_u64(value, "timeout"),
        },
        "input" => InteractionKind::Input {
            title: text(value, "title"),
            placeholder: opt_text(value, "placeholder"),
            timeout_ms: opt_u64(value, "timeout"),
        },
        "editor" => {
            InteractionKind::Editor { title: text(value, "title"), prefill: opt_text(value, "prefill") }
        }
        "notify" => InteractionKind::Notify {
            message: text(value, "message"),
            notify_type: opt_text(value, "notifyType"),
        },
        "setStatus" => InteractionKind::SetStatus {
            status_key: text(value, "statusKey"),
            status_text: opt_text(value, "statusText"),
        },
        "setWidget" => InteractionKind::SetWidget {
            widget_key: text(value, "widgetKey"),
            widget_lines: string_list(value.get("widgetLines")),
            widget_placement: opt_text(value, "widgetPlacement"),
        },
        "setTitle" => InteractionKind::SetTitle { title: text(value, "title") },
        "set_editor_text" => InteractionKind::SetEditorText { text: text(value, "text") },
        _ => InteractionKind::Other,
    }
}

/// 对 extension_ui_request 的应答。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractionResponse {
    /// select / input / editor 的字符串值。
    Value(String),
    /// confirm 的是/否。
    Confirmed(bool),
    /// 任意 dialog 的取消（扩展收到 undefined / false）。
    Cancelled,
}

impl InteractionResponse {
    /// 生成要写到 stdin 的 extension_ui_response JSON 对象。
    pub fn to_value(&self, id: &str) -> Value {
        match self {
            InteractionResponse::Value(value) => {
                serde_json::json!({"type": "extension_ui_response", "id": id, "value": value})
            }
            InteractionResponse::Confirmed(confirmed) => {
                serde_json::json!({"type": "extension_ui_response", "id": id, "confirmed": confirmed})
            }
            InteractionResponse::Cancelled => {
                serde_json::json!({"type": "extension_ui_response", "id": id, "cancelled": true})
            }
        }
    }
}
