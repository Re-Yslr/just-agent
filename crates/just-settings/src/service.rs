//! 统一设置服务：包装 [SqliteStore]，在 app_settings 之上保存设置并用 store 保存实体。

use std::fmt;

use just_contracts::{ServiceError, ServiceResult, Workspace};
use just_store::SqliteStore;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::keys::SETTINGS_SCHEMA_VERSION;

/// Just Agent 设置的单一事实源（JA-05）。
///
/// 提供商、模型与提示词预设保存在 `just-store` 的表里；全局默认模型、模型 allowlist、
/// 提示词默认值与默认权限预设保存在 `app_settings`（JSON，`value_schema_version = 1`）。
/// 审批状态机见 [crate::ApprovalBroker]，是不依赖存储的会话级纯逻辑。
///
/// `SettingsService` 可 `Clone` 且线程安全（内部共享同一个 `SqliteStore`）。
///
/// `Debug` 输出故意不包含数据库路径或任何凭据引用，避免把敏感信息写进日志。
#[derive(Clone)]
pub struct SettingsService {
    pub(crate) store: SqliteStore,
}

impl SettingsService {
    /// 在已打开的存储之上创建设置服务。
    pub fn new(store: SqliteStore) -> Self {
        Self { store }
    }

    /// 取得底层只读/读写入口（例如创建对话、读取工作区）；设置规则请优先走本服务方法。
    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    pub(crate) fn read_setting(&self, key: &str, label: &str) -> ServiceResult<Option<String>> {
        let Some(record) = self.store.get_app_setting_versioned(key)? else {
            return Ok(None);
        };
        if record.schema_version != SETTINGS_SCHEMA_VERSION {
            return Err(ServiceError::invalid_input(format!(
                "设置项「{label}」的存储版本不受支持（schema_version={}，需要 {SETTINGS_SCHEMA_VERSION}）；请在设置中重新保存该项",
                record.schema_version
            )));
        }
        Ok(Some(record.setting.value))
    }

    pub(crate) fn read_json<T: DeserializeOwned>(&self, key: &str, label: &str) -> ServiceResult<Option<T>> {
        let Some(raw) = self.read_setting(key, label)? else {
            return Ok(None);
        };
        serde_json::from_str::<T>(&raw).map(Some).map_err(|error| {
            ServiceError::invalid_input(format!(
                "设置项「{label}」的存储内容无法解析：{error}；请在设置中重新保存该项"
            ))
        })
    }

    pub(crate) fn write_json<T: Serialize>(&self, key: &str, value: &T, label: &str) -> ServiceResult<()> {
        let raw = serde_json::to_string(value)
            .map_err(|error| ServiceError::internal(format!("序列化设置项「{label}」失败：{error}")))?;
        self.store.set_app_setting_versioned(key, &raw, SETTINGS_SCHEMA_VERSION)?;
        Ok(())
    }

    pub(crate) fn remove_setting(&self, key: &str) -> ServiceResult<()> {
        match self.store.delete_app_setting(key) {
            Ok(()) => Ok(()),
            Err(ServiceError::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn ensure_workspace(&self, workspace_id: &str) -> ServiceResult<Workspace> {
        let id = trimmed_non_empty("工作区 ID", workspace_id)?;
        self.store.get_workspace(&id)
    }
}

impl fmt::Debug for SettingsService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsService").finish_non_exhaustive()
    }
}

/// 去除首尾空白并要求结果非空；返回规范化后的字符串。
pub(crate) fn trimmed_non_empty(field: &str, value: &str) -> ServiceResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::invalid_input(format!("{field}不能为空")));
    }
    Ok(trimmed.to_owned())
}

/// 按 Unicode 字符数（而不是字节数）限制长度。
pub(crate) fn ensure_max_chars(field: &str, value: &str, max_chars: usize) -> ServiceResult<()> {
    let count = value.chars().count();
    if count > max_chars {
        return Err(ServiceError::invalid_input(format!("{field}过长：{count} 字，最多 {max_chars} 字")));
    }
    Ok(())
}
