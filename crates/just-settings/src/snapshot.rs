//! 删除实体前的设置快照、预检与幂等清理计划。
//!
//! 删除流程（provider / model / prompt preset 共用）：
//! 1. 预读并校验本服务管理的全部 app_settings（默认模型、全局/工作区 allowlist、
//!    全局/工作区提示词默认、默认权限）；任何 JSON 损坏、schema_version 不符或 ID 校验失败
//!    都在这里返回可读中文错误，此时没有写入任何数据，实体与设置保持原样。
//! 2. 根据快照计算需要变更/删除的设置键与完整的新值（只包含真正变化的键）。
//! 3. 先把设置清理到新值（每次写入/删除都是幂等的绝对赋值，可在部分完成后重试）；
//!    清理写入失败时实体尚未删除，重复调用会重新预检并继续完成清理。
//! 4. 最后调用 store 删除实体（store 内部单事务；级联模型、对话引用由 store 负责）。
//!
//! 本模块不修改 just-store，也不使用跨表事务：清理先于实体删除，使“预检失败/清理失败”
//! 都不会出现实体已删而引用残留的状态；最坏情况是设置已清理而实体仍在，重复调用即可收敛。

use std::collections::{BTreeMap, HashSet};

use just_contracts::{Id, PermissionPreset, ServiceError, ServiceResult};
use serde::Serialize;

use crate::keys::{self, SETTINGS_SCHEMA_VERSION};
use crate::service::SettingsService;

/// 本服务在 app_settings 中管理的全部设置（删除前一次性预读并校验）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedSettings {
    global_default_model: Option<Id>,
    title_default_model: Option<Id>,
    timeline_summary_default_model: Option<Id>,
    subagent_default_model: Option<Id>,
    global_model_allowlist: Option<Vec<Id>>,
    /// key（settings.models.workspace_allowlist.<id>）→ 模型 id 列表。
    workspace_model_allowlists: BTreeMap<String, Vec<Id>>,
    global_default_prompt: Option<Id>,
    /// key（settings.prompts.workspace_default.<id>）→ 预设 id。
    workspace_default_prompts: BTreeMap<String, Id>,
    /// 删除流程不修改默认权限，但同样预读校验：损坏或版本不符时阻止任何删除。
    _default_permission: PermissionPreset,
}

/// 已经计算好的设置清理动作。所有动作都是绝对赋值/幂等删除，不含读-改-写。
#[derive(Debug, Default)]
pub(crate) struct SettingsCleanup {
    set_values: Vec<(String, String)>,
    remove_keys: Vec<String>,
}

impl SettingsCleanup {
    fn set_json<T: Serialize>(&mut self, key: &str, value: &T, label: &str) -> ServiceResult<()> {
        let json = serde_json::to_string(value)
            .map_err(|error| ServiceError::internal(format!("序列化设置项「{label}」失败：{error}")))?;
        self.set_values.push((key.to_owned(), json));
        Ok(())
    }

    fn remove_key(&mut self, key: &str) {
        if !self.remove_keys.iter().any(|existing| existing == key) {
            self.remove_keys.push(key.to_owned());
        }
    }
}

impl ManagedSettings {
    /// 计算删除一组模型 id 后需要更新的设置：全局默认模型、全局模型允许列表、所有工作区模型允许列表。
    pub(crate) fn cleanup_for_removed_models(&self, removed: &HashSet<Id>) -> ServiceResult<SettingsCleanup> {
        let mut cleanup = SettingsCleanup::default();
        if let Some(default_id) = &self.global_default_model {
            if removed.contains(default_id) {
                cleanup.remove_key(keys::KEY_GLOBAL_DEFAULT_MODEL);
            }
        }
        if let Some(default_id) = &self.title_default_model {
            if removed.contains(default_id) {
                cleanup.remove_key(keys::KEY_TITLE_DEFAULT_MODEL);
            }
        }
        if let Some(default_id) = &self.timeline_summary_default_model {
            if removed.contains(default_id) {
                cleanup.remove_key(keys::KEY_TIMELINE_SUMMARY_DEFAULT_MODEL);
            }
        }
        if let Some(default_id) = &self.subagent_default_model {
            if removed.contains(default_id) {
                cleanup.remove_key(keys::KEY_SUBAGENT_DEFAULT_MODEL);
            }
        }
        if let Some(list) = &self.global_model_allowlist {
            let filtered: Vec<Id> = list.iter().filter(|id| !removed.contains(*id)).cloned().collect();
            if filtered != *list {
                cleanup.set_json(keys::KEY_GLOBAL_MODEL_ALLOWLIST, &filtered, "全局模型允许列表")?;
            }
        }
        for (key, list) in &self.workspace_model_allowlists {
            let filtered: Vec<Id> = list.iter().filter(|id| !removed.contains(*id)).cloned().collect();
            if filtered != *list {
                cleanup.set_json(key, &filtered, "工作区模型允许列表")?;
            }
        }
        Ok(cleanup)
    }

    /// 计算删除一个提示词预设后需要清理的设置：引用该预设的全局/工作区默认预设键。
    pub(crate) fn cleanup_for_removed_prompt(&self, removed: &Id) -> ServiceResult<SettingsCleanup> {
        let mut cleanup = SettingsCleanup::default();
        if self.global_default_prompt.as_ref() == Some(removed) {
            cleanup.remove_key(keys::KEY_GLOBAL_DEFAULT_PROMPT);
        }
        for (key, preset_id) in &self.workspace_default_prompts {
            if preset_id == removed {
                cleanup.remove_key(key);
            }
        }
        Ok(cleanup)
    }
}

fn validate_stored_id(value: &str, label: &str) -> ServiceResult<()> {
    if value.trim().is_empty() {
        return Err(ServiceError::invalid_input(format!(
            "设置项「{label}」的 ID 为空，无法安全删除；请先在设置中修正或清除该项"
        )));
    }
    if value.trim() != value {
        return Err(ServiceError::invalid_input(format!(
            "设置项「{label}」的 ID「{value}」带有首尾空白，无法安全删除；请先在设置中修正或清除该项"
        )));
    }
    Ok(())
}

fn validate_stored_allowlist(ids: &[Id], label: &str) -> ServiceResult<()> {
    for id in ids {
        if id.trim().is_empty() {
            return Err(ServiceError::invalid_input(format!(
                "设置项「{label}」包含空的模型 ID，无法安全删除；请先在设置中修正或重新保存该允许列表"
            )));
        }
        if id.trim() != id {
            return Err(ServiceError::invalid_input(format!(
                "设置项「{label}」包含带首尾空白的模型 ID「{id}」，无法安全删除；请先在设置中修正或重新保存该允许列表"
            )));
        }
    }
    Ok(())
}

impl SettingsService {
    /// 完整预读并校验所有由本服务管理的设置；任何损坏/版本不符/校验失败返回中文 `InvalidInput`。
    ///
    /// 只读取，不写入：调用方在它成功之前不得改动实体或设置。
    pub(crate) fn load_managed_settings(&self) -> ServiceResult<ManagedSettings> {
        let global_default_model =
            self.read_optional_stored_id(keys::KEY_GLOBAL_DEFAULT_MODEL, "全局默认模型")?;
        let title_default_model =
            self.read_optional_stored_id(keys::KEY_TITLE_DEFAULT_MODEL, "标题取名默认模型")?;
        let timeline_summary_default_model =
            self.read_optional_stored_id(keys::KEY_TIMELINE_SUMMARY_DEFAULT_MODEL, "时间线总结默认模型")?;
        let subagent_default_model =
            self.read_optional_stored_id(keys::KEY_SUBAGENT_DEFAULT_MODEL, "子代理默认模型")?;
        let global_model_allowlist =
            self.read_optional_stored_allowlist(keys::KEY_GLOBAL_MODEL_ALLOWLIST, "全局模型允许列表")?;
        let global_default_prompt =
            self.read_optional_stored_id(keys::KEY_GLOBAL_DEFAULT_PROMPT, "全局默认提示词预设")?;
        let default_permission = self
            .read_json::<PermissionPreset>(keys::KEY_DEFAULT_PERMISSION, "默认权限预设")?
            .unwrap_or_default();
        let mut workspace_model_allowlists = BTreeMap::new();
        let mut workspace_default_prompts = BTreeMap::new();
        for setting in self.store.list_app_settings()? {
            let key = setting.key;
            if key == keys::KEY_GLOBAL_DEFAULT_MODEL
                || key == keys::KEY_TITLE_DEFAULT_MODEL
                || key == keys::KEY_TIMELINE_SUMMARY_DEFAULT_MODEL
                || key == keys::KEY_SUBAGENT_DEFAULT_MODEL
                || key == keys::KEY_GLOBAL_MODEL_ALLOWLIST
                || key == keys::KEY_GLOBAL_DEFAULT_PROMPT
                || key == keys::KEY_DEFAULT_PERMISSION
            {
                continue;
            }
            if let Some(workspace_id) = key.strip_prefix(keys::KEY_WORKSPACE_MODEL_ALLOWLIST_PREFIX) {
                if workspace_id.trim().is_empty() {
                    return Err(ServiceError::invalid_input(format!(
                        "设置项「{key}」缺少工作区 ID，无法校验；请先在设置中修正或删除该项"
                    )));
                }
                if let Some(list) = self.read_json::<Vec<Id>>(&key, "工作区模型允许列表")? {
                    validate_stored_allowlist(&list, "工作区模型允许列表")?;
                    workspace_model_allowlists.insert(key, list);
                }
            } else if let Some(workspace_id) = key.strip_prefix(keys::KEY_WORKSPACE_DEFAULT_PROMPT_PREFIX) {
                if workspace_id.trim().is_empty() {
                    return Err(ServiceError::invalid_input(format!(
                        "设置项「{key}」缺少工作区 ID，无法校验；请先在设置中修正或删除该项"
                    )));
                }
                if let Some(id) = self.read_json::<Id>(&key, "工作区默认提示词预设")? {
                    validate_stored_id(&id, "工作区默认提示词预设")?;
                    workspace_default_prompts.insert(key, id);
                }
            }
        }
        Ok(ManagedSettings {
            global_default_model,
            title_default_model,
            timeline_summary_default_model,
            subagent_default_model,
            global_model_allowlist,
            workspace_model_allowlists,
            global_default_prompt,
            workspace_default_prompts,
            _default_permission: default_permission,
        })
    }

    /// 按预计算好的清理计划写入设置。动作幂等：重复执行或从部分完成状态重试都能收敛。
    pub(crate) fn apply_settings_cleanup(&self, cleanup: &SettingsCleanup) -> ServiceResult<()> {
        for (key, json) in &cleanup.set_values {
            #[cfg(test)]
            if test_failpoints::take_cleanup_write_failure() {
                return Err(ServiceError::unavailable("模拟的设置清理写入失败（仅测试故障注入）"));
            }
            self.store.set_app_setting_versioned(key, json, SETTINGS_SCHEMA_VERSION)?;
        }
        for key in &cleanup.remove_keys {
            #[cfg(test)]
            if test_failpoints::take_cleanup_write_failure() {
                return Err(ServiceError::unavailable("模拟的设置清理写入失败（仅测试故障注入）"));
            }
            self.remove_setting(key)?;
        }
        Ok(())
    }

    fn read_optional_stored_id(&self, key: &str, label: &str) -> ServiceResult<Option<Id>> {
        match self.read_json::<Id>(key, label)? {
            Some(id) => {
                validate_stored_id(&id, label)?;
                Ok(Some(id))
            }
            None => Ok(None),
        }
    }

    fn read_optional_stored_allowlist(&self, key: &str, label: &str) -> ServiceResult<Option<Vec<Id>>> {
        match self.read_json::<Vec<Id>>(key, label)? {
            Some(list) => {
                validate_stored_allowlist(&list, label)?;
                Ok(Some(list))
            }
            None => Ok(None),
        }
    }
}

/// 仅 `cfg(test)` 的故障注入：在清理写入第 N 次成功之后让下一次写入失败，用于验证“清理失败时实体仍在、重试收敛”。
#[cfg(test)]
pub(crate) mod test_failpoints {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NO_FAILURE: usize = usize::MAX;
    static FAIL_CLEANUP_WRITE_AFTER: AtomicUsize = AtomicUsize::new(NO_FAILURE);

    /// 故障注入是进程内全局状态：触发删模型/删提供商清理的测试必须串行，避免互相消耗注入计数。
    pub(crate) static CLEANUP_FAILPOINT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 在 `after_successes` 次成功写入之后，让下一次清理写入返回错误（一次性）。
    pub(crate) fn arm_cleanup_write_failure(after_successes: usize) {
        FAIL_CLEANUP_WRITE_AFTER.store(after_successes, Ordering::SeqCst);
    }

    /// 每次清理写入前调用；返回 `true` 表示本次应模拟失败并解除注入。
    pub(crate) fn take_cleanup_write_failure() -> bool {
        let remaining = FAIL_CLEANUP_WRITE_AFTER.load(Ordering::SeqCst);
        if remaining == NO_FAILURE {
            return false;
        }
        if remaining == 0 {
            FAIL_CLEANUP_WRITE_AFTER.store(NO_FAILURE, Ordering::SeqCst);
            return true;
        }
        FAIL_CLEANUP_WRITE_AFTER.store(remaining - 1, Ordering::SeqCst);
        false
    }
}

#[cfg(test)]
mod tests {
    use just_store::SqliteStore;

    use crate::provider::{ModelInput, ProviderInput};
    use crate::service::SettingsService;
    use just_contracts::ProviderApi;

    #[test]
    fn cleanup_write_failure_keeps_entities_and_retry_converges() {
        let _failpoint_guard = crate::snapshot::test_failpoints::CLEANUP_FAILPOINT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("delete-failpoint.sqlite");
        let service = SettingsService::new(SqliteStore::open(&db_path).unwrap());
        let ws = service.store().create_workspace("D:/work/failpoint", "故障注入", true).unwrap();
        let provider = service
            .create_provider(ProviderInput::new(
                "故障注入提供商",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .unwrap();
        let m1 = service.create_model(&provider.id, ModelInput::new("Alpha", "alpha", 1000, 100)).unwrap();
        let m2 = service.create_model(&provider.id, ModelInput::new("Beta", "beta", 1000, 100)).unwrap();
        service.set_global_model_allowlist(Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
        service.set_workspace_model_allowlist(&ws.id, Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
        service.set_global_default_model(Some(&m1.id)).unwrap();

        // 第一次设置写入成功（全局 allowlist 过滤），第二次写入失败：实体必须仍在。
        crate::snapshot::test_failpoints::arm_cleanup_write_failure(1);
        let error = service.delete_provider(&provider.id).unwrap_err();
        assert_eq!(error.code(), "unavailable", "{error}");
        assert!(error.message().contains("模拟"), "{error}");
        assert_eq!(service.get_provider(&provider.id).unwrap(), provider);
        assert_eq!(service.get_model(&m1.id).unwrap(), m1);
        assert_eq!(service.get_model(&m2.id).unwrap(), m2);
        // 全局 allowlist 已清理（第一次写入成功），其余设置尚未变化。
        assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
        assert_eq!(
            service.workspace_model_allowlist(&ws.id).unwrap(),
            Some(vec![m1.id.clone(), m2.id.clone()])
        );
        assert_eq!(service.global_default_model().unwrap(), Some(m1.id.clone()));

        // 重复调用：重新预检（设置全部合法）→ 完成剩余清理 → 删除实体。
        service.delete_provider(&provider.id).unwrap();
        assert_eq!(service.get_provider(&provider.id).unwrap_err().code(), "not_found");
        assert_eq!(service.get_model(&m1.id).unwrap_err().code(), "not_found");
        assert_eq!(service.get_model(&m2.id).unwrap_err().code(), "not_found");
        assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
        assert_eq!(service.workspace_model_allowlist(&ws.id).unwrap(), Some(vec![]));
        assert_eq!(service.global_default_model().unwrap(), None);
        // 再次调用遵循既有 NotFound 语义，设置保持已清理状态。
        assert_eq!(service.delete_provider(&provider.id).unwrap_err().code(), "not_found");
        assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
    }
}
