//! Judge 节点结构化结果的解析与校验。
//!
//! 模型必须输出 JSON 对象 `{"verdict":"yes"|"no","reason":"..."}`。
//! 解析失败、字段缺失、verdict 非法、reason 为空都返回显式错误；绝不默认“否”。

use just_contracts::ServiceError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 判断结果的值：yes 或 no。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JudgeVerdictValue {
    Yes,
    No,
}

impl JudgeVerdictValue {
    /// 解析 yes/no（忽略首尾空白与大小写）。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "yes" => Some(Self::Yes),
            "no" => Some(Self::No),
            _ => None,
        }
    }

    /// 稳定字符串 yes/no。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
        }
    }

    /// 中文显示。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Yes => "是",
            Self::No => "否",
        }
    }
}

/// 结构化的判断结果：verdict + reason。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeVerdict {
    pub verdict: JudgeVerdictValue,
    pub reason: String,
}

impl JudgeVerdict {
    /// 构造结果。
    pub fn new(verdict: JudgeVerdictValue, reason: impl Into<String>) -> Self {
        Self { verdict, reason: reason.into() }
    }

    /// 从 JSON 值校验并解析；无效结果返回 `ServiceError::InvalidInput`（中文原因，绝不默认 No）。
    pub fn from_json_value(value: &Value) -> Result<Self, ServiceError> {
        let Some(object) = value.as_object() else {
            return Err(ServiceError::invalid_input("判断结果必须是 JSON 对象"));
        };
        let Some(verdict_value) = object.get("verdict") else {
            return Err(ServiceError::invalid_input("判断结果缺少 verdict 字段"));
        };
        let Some(verdict_text) = verdict_value.as_str() else {
            return Err(ServiceError::invalid_input(format!(
                "判断结果的 verdict 必须是 yes 或 no，实际为 {verdict_value}"
            )));
        };
        let Some(verdict) = JudgeVerdictValue::parse(verdict_text) else {
            return Err(ServiceError::invalid_input(format!(
                "判断结果的 verdict 必须是 yes 或 no，实际为 {verdict_text}"
            )));
        };
        let Some(reason_value) = object.get("reason") else {
            return Err(ServiceError::invalid_input("判断结果缺少 reason 字段"));
        };
        let Some(reason_text) = reason_value.as_str() else {
            return Err(ServiceError::invalid_input(format!(
                "判断结果的 reason 必须是字符串，实际为 {reason_value}"
            )));
        };
        if reason_text.trim().is_empty() {
            return Err(ServiceError::invalid_input("判断结果的 reason 不能为空"));
        }
        Ok(Self { verdict, reason: reason_text.to_string() })
    }
}

/// 解析模型输出的原始文本：必须是严格 JSON 对象 `{verdict, reason}`。
///
/// 无效结果返回 `just_contracts::ServiceError`（`InvalidInput` + 中文原因，绝不默认 No）。
pub fn parse_judge_result(raw: &str) -> Result<JudgeVerdict, ServiceError> {
    let value: Value = serde_json::from_str(raw.trim())
        .map_err(|error| ServiceError::invalid_input(format!("判断结果不是合法 JSON：{error}")))?;
    JudgeVerdict::from_json_value(&value)
}
