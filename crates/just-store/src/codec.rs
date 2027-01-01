//! SQLite 列值与 just-contracts 枚举之间的编解码小工具。
//!
//! 所有 JSON 列一律用 {"schema_version":1,"value":...} 信封：没有版本号的
//! JSON 字段视为脏数据并返回可读的 InvalidInput，不静默接受。

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use just_contracts::{
    ConversationOrigin, CredentialRef, InputModality, Scope, ServiceError, ServiceResult, ThinkingLevel,
};

/// 当前 JSON 列信封的 schema 版本。
pub(crate) const JSON_SCHEMA_VERSION: u32 = 1;

pub(crate) fn invalid_data(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())),
    )
}

pub(crate) fn enum_to_db<T: Serialize>(value: &T, field: &str) -> ServiceResult<String> {
    let value = serde_json::to_value(value)
        .map_err(|e| ServiceError::internal(format!("序列化 {field} 失败：{e}")))?;
    value.as_str().map(str::to_owned).ok_or_else(|| ServiceError::internal(format!("{field} 不是字符串枚举")))
}

pub(crate) fn enum_from_db<T: DeserializeOwned>(raw: &str, field: &str) -> rusqlite::Result<T> {
    serde_json::from_value::<T>(Value::String(raw.to_owned()))
        .map_err(|_| invalid_data(format!("{field} 的枚举值无效：{raw:?}")))
}

/// 把 Scope 拆成 (scope_kind, workspace_id) 两列。
pub(crate) fn scope_to_parts(scope: &Scope) -> ServiceResult<(String, Option<String>)> {
    match scope {
        Scope::Global => Ok(("global".to_owned(), None)),
        Scope::Workspace(id) => {
            if id.trim().is_empty() {
                Err(ServiceError::invalid_input("工作区作用域的 workspace_id 不能为空"))
            } else {
                Ok(("workspace".to_owned(), Some(id.clone())))
            }
        }
    }
}

pub(crate) fn scope_from_db(kind: &str, workspace_id: Option<String>) -> rusqlite::Result<Scope> {
    match (kind, workspace_id.clone()) {
        ("global", None) => Ok(Scope::Global),
        ("workspace", Some(id)) if !id.trim().is_empty() => Ok(Scope::Workspace(id)),
        _ => Err(invalid_data(format!(
            "scope_overrides/groups 的 scope 列无效：kind={kind}, workspace_id={workspace_id:?}"
        ))),
    }
}

pub(crate) fn origin_to_parts(
    origin: &ConversationOrigin,
) -> ServiceResult<(String, Option<String>, Option<String>)> {
    match origin {
        ConversationOrigin::Main => Ok(("main".to_owned(), None, None)),
        ConversationOrigin::Subagent => Ok(("subagent".to_owned(), None, None)),
        ConversationOrigin::Side { origin_conversation_id, after_entry_id } => {
            if origin_conversation_id.trim().is_empty() {
                Err(ServiceError::invalid_input("Side 对话的 origin_conversation_id 不能为空"))
            } else {
                Ok(("side".to_owned(), Some(origin_conversation_id.clone()), after_entry_id.clone()))
            }
        }
    }
}

pub(crate) fn origin_from_db(
    kind: &str,
    origin_conversation_id: Option<String>,
    after_entry_id: Option<String>,
) -> rusqlite::Result<ConversationOrigin> {
    match (kind, origin_conversation_id.clone(), after_entry_id.clone()) {
        ("main", None, None) => Ok(ConversationOrigin::Main),
        ("subagent", None, None) => Ok(ConversationOrigin::Subagent),
        ("side", Some(id), after) if !id.trim().is_empty() => {
            Ok(ConversationOrigin::Side { origin_conversation_id: id, after_entry_id: after })
        }
        _ => Err(invalid_data(format!(
            "conversations 的 origin 列无效：kind={kind}, origin_conversation_id={origin_conversation_id:?}, after_entry_id={after_entry_id:?}"
        ))),
    }
}

pub(crate) fn encode_envelope<T: Serialize>(value: &T) -> ServiceResult<String> {
    let envelope = serde_json::json!({
        "schema_version": JSON_SCHEMA_VERSION,
        "value": value,
    });
    serde_json::to_string(&envelope).map_err(|e| ServiceError::internal(format!("序列化 JSON 字段失败：{e}")))
}

pub(crate) fn decode_envelope<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    let envelope: Value =
        serde_json::from_str(raw).map_err(|e| invalid_data(format!("JSON 字段无法解析：{e}")))?;
    let version = envelope.get("schema_version").and_then(Value::as_u64);
    if version != Some(u64::from(JSON_SCHEMA_VERSION)) {
        return Err(invalid_data(format!(
            "JSON 字段缺少受支持的 schema_version（需要 {JSON_SCHEMA_VERSION}）：{raw}"
        )));
    }
    let value = envelope.get("value").cloned().ok_or_else(|| invalid_data("JSON 字段缺少 value"))?;
    serde_json::from_value(value).map_err(|e| invalid_data(format!("JSON 字段 value 无效：{e}")))
}

pub(crate) fn encode_credential_ref(value: &CredentialRef) -> ServiceResult<String> {
    encode_envelope(value)
}

pub(crate) fn decode_credential_ref(raw: &str) -> rusqlite::Result<CredentialRef> {
    decode_envelope(raw)
}

pub(crate) fn encode_modalities(values: &[InputModality]) -> ServiceResult<String> {
    encode_envelope(&values.to_vec())
}

pub(crate) fn decode_modalities(raw: &str) -> rusqlite::Result<Vec<InputModality>> {
    decode_envelope(raw)
}

pub(crate) fn encode_levels(values: &[ThinkingLevel]) -> ServiceResult<String> {
    encode_envelope(&values.to_vec())
}

pub(crate) fn decode_levels(raw: &str) -> rusqlite::Result<Vec<ThinkingLevel>> {
    decode_envelope(raw)
}
