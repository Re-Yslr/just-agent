//! pi RPC 的 response 记录与少量命令枚举。

use serde_json::Value;

use crate::error::KernelError;

/// 一条 type=response 的 pi 响应。raw 保留原记录（含未知字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct KernelResponse {
    /// 对应请求的 id（parse 错误的 response 可能没有）。
    pub id: Option<String>,
    /// response 的 command 字段。
    pub command: Option<String>,
    /// 命令是否成功。
    pub success: bool,
    /// 成功时的 data；没有 data 时是 None。
    pub data: Option<Value>,
    /// 失败时的 error 文本。
    pub error: Option<String>,
    /// 原始 JSON 记录。
    pub raw: Value,
}

impl KernelResponse {
    /// 若 value 是 type=response 的记录就解析，否则返回 None。
    pub fn from_value(value: &Value) -> Option<Self> {
        if value.get("type").and_then(Value::as_str) != Some("response") {
            return None;
        }
        Some(Self {
            id: value.get("id").and_then(Value::as_str).map(str::to_owned),
            command: value.get("command").and_then(Value::as_str).map(str::to_owned),
            success: value.get("success").and_then(Value::as_bool).unwrap_or(false),
            data: value.get("data").cloned(),
            error: value.get("error").and_then(Value::as_str).map(str::to_owned),
            raw: value.clone(),
        })
    }

    /// 成功时返回 data（缺省为 Null），失败时转成 KernelError::CommandFailed。
    pub fn into_result(self) -> Result<Value, KernelError> {
        if self.success {
            Ok(self.data.unwrap_or(Value::Null))
        } else {
            Err(KernelError::CommandFailed {
                command: self.command.unwrap_or_else(|| "<unknown>".to_owned()),
                error: self.error.unwrap_or_else(|| "pi 返回 success:false 但没有 error 文本".to_owned()),
            })
        }
    }

    /// 成功时借用 data 的便捷方法（缺省返回 Null 引用）。
    pub fn data_or_null(&self) -> &Value {
        self.data.as_ref().unwrap_or(&Value::Null)
    }
}

/// prompt 在 agent 正在流式输出时的排队行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingBehavior {
    /// 当前 assistant turn 的工具调用跑完后、下一次 LLM 调用前送达。
    Steer,
    /// 等 agent 完全停下再送达。
    FollowUp,
}

impl StreamingBehavior {
    /// 协议里的字段值。
    pub fn as_str(self) -> &'static str {
        match self {
            StreamingBehavior::Steer => "steer",
            StreamingBehavior::FollowUp => "followUp",
        }
    }
}
