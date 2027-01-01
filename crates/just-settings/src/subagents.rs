//! 子代理设置：启用开关、默认模型/思考强度与派生限制。

use just_contracts::{ServiceError, ServiceResult, ThinkingLevel};

use crate::keys;
use crate::service::SettingsService;

/// 子代理最大嵌套深度上限（0–3）。
pub const MAX_SUBAGENT_DEPTH: u8 = 3;
/// 子代理最大并发上限（1–32）。
pub const MAX_SUBAGENT_CONCURRENT: u8 = 32;

impl SettingsService {
    /// 是否允许派生新子代理；默认 `true`。关闭只阻止新派生，已有子代理继续运行/可查看。
    pub fn subagents_enabled(&self) -> ServiceResult<bool> {
        Ok(self.read_json::<bool>(keys::KEY_SUBAGENTS_ENABLED, "启用子代理")?.unwrap_or(true))
    }

    /// 设置是否启用子代理。
    pub fn set_subagents_enabled(&self, enabled: bool) -> ServiceResult<bool> {
        self.write_json(keys::KEY_SUBAGENTS_ENABLED, &enabled, "启用子代理")?;
        Ok(enabled)
    }

    /// 子代理默认模型；`None` 表示继承父会话当前模型。
    pub fn subagent_default_model(&self) -> ServiceResult<Option<String>> {
        self.default_model_setting(keys::KEY_SUBAGENT_DEFAULT_MODEL, "子代理默认模型")
    }

    /// 设置子代理默认模型；`None` 清除（继承父会话）。校验规则与全局默认模型一致。
    pub fn set_subagent_default_model(&self, model_id: Option<&str>) -> ServiceResult<Option<String>> {
        self.set_default_model_setting(keys::KEY_SUBAGENT_DEFAULT_MODEL, "子代理默认模型", model_id)
    }

    /// 子代理默认思考强度；`None` 表示继承父会话当前档位。
    pub fn subagent_default_thinking(&self) -> ServiceResult<Option<String>> {
        let Some(level) =
            self.read_json::<String>(keys::KEY_SUBAGENTS_DEFAULT_THINKING, "子代理默认思考强度")?
        else {
            return Ok(None);
        };
        validate_thinking(&level)?;
        Ok(Some(level))
    }

    /// 设置子代理默认思考强度；`None` 清除（继承父会话）。
    pub fn set_subagent_default_thinking(&self, level: Option<&str>) -> ServiceResult<Option<String>> {
        let Some(level) = level else {
            self.remove_setting(keys::KEY_SUBAGENTS_DEFAULT_THINKING)?;
            return Ok(None);
        };
        let level = level.trim();
        validate_thinking(level)?;
        self.write_json(keys::KEY_SUBAGENTS_DEFAULT_THINKING, &level, "子代理默认思考强度")?;
        Ok(Some(level.to_owned()))
    }

    /// 最大嵌套深度（0–3，默认 1）；0 表示禁止派生。
    pub fn subagents_max_depth(&self) -> ServiceResult<u8> {
        let depth = self.read_json::<u8>(keys::KEY_SUBAGENTS_MAX_DEPTH, "子代理最大嵌套深度")?.unwrap_or(1);
        if depth > MAX_SUBAGENT_DEPTH {
            return Err(ServiceError::invalid_input(format!(
                "设置项「子代理最大嵌套深度」超出范围：{depth}（允许 0–{MAX_SUBAGENT_DEPTH}）"
            )));
        }
        Ok(depth)
    }

    /// 设置最大嵌套深度（0–3）。
    pub fn set_subagents_max_depth(&self, depth: u8) -> ServiceResult<u8> {
        if depth > MAX_SUBAGENT_DEPTH {
            return Err(ServiceError::invalid_input(format!(
                "最大嵌套深度必须在 0–{MAX_SUBAGENT_DEPTH} 之间（当前 {depth}）"
            )));
        }
        self.write_json(keys::KEY_SUBAGENTS_MAX_DEPTH, &depth, "子代理最大嵌套深度")?;
        Ok(depth)
    }

    /// 同树最大并发子代理数（默认 8，允许 1–32）。
    pub fn subagents_max_concurrent(&self) -> ServiceResult<u8> {
        let value =
            self.read_json::<u8>(keys::KEY_SUBAGENTS_MAX_CONCURRENT, "最大并发子代理数")?.unwrap_or(8);
        if !(1..=MAX_SUBAGENT_CONCURRENT).contains(&value) {
            return Err(ServiceError::invalid_input(format!(
                "设置项「最大并发子代理数」超出范围：{value}（允许 1–{MAX_SUBAGENT_CONCURRENT}）"
            )));
        }
        Ok(value)
    }

    /// 设置同树最大并发子代理数（1–32）。
    pub fn set_subagents_max_concurrent(&self, value: u8) -> ServiceResult<u8> {
        if !(1..=MAX_SUBAGENT_CONCURRENT).contains(&value) {
            return Err(ServiceError::invalid_input(format!(
                "最大并发子代理数必须在 1–{MAX_SUBAGENT_CONCURRENT} 之间（当前 {value}）"
            )));
        }
        self.write_json(keys::KEY_SUBAGENTS_MAX_CONCURRENT, &value, "最大并发子代理数")?;
        Ok(value)
    }
}

fn validate_thinking(level: &str) -> ServiceResult<()> {
    if ThinkingLevel::ALL.iter().any(|candidate| candidate.as_str() == level) {
        Ok(())
    } else {
        Err(ServiceError::invalid_input(format!(
            "未知的思考强度「{level}」；可用：off、minimal、low、medium、high、xhigh、max"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ModelInput, ProviderInput};
    use just_contracts::ProviderApi;
    use just_store::SqliteStore;

    fn service() -> (tempfile::TempDir, SettingsService) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(dir.path().join("settings.sqlite")).unwrap();
        (dir, SettingsService::new(store))
    }

    #[test]
    fn subagent_defaults_and_roundtrip() {
        let (_dir, service) = service();
        assert!(service.subagents_enabled().unwrap());
        assert_eq!(service.subagent_default_model().unwrap(), None);
        assert_eq!(service.subagent_default_thinking().unwrap(), None);
        assert_eq!(service.subagents_max_depth().unwrap(), 1);
        assert_eq!(service.subagents_max_concurrent().unwrap(), 8);

        assert!(!service.set_subagents_enabled(false).unwrap());
        assert!(!service.subagents_enabled().unwrap());
        assert_eq!(service.set_subagent_default_thinking(Some("high")).unwrap(), Some("high".to_owned()));
        assert_eq!(service.subagent_default_thinking().unwrap(), Some("high".to_owned()));
        assert_eq!(service.set_subagents_max_depth(3).unwrap(), 3);
        assert_eq!(service.set_subagents_max_concurrent(16).unwrap(), 16);
        assert_eq!(service.subagents_max_depth().unwrap(), 3);
        assert_eq!(service.subagents_max_concurrent().unwrap(), 16);

        assert_eq!(service.set_subagent_default_thinking(None).unwrap(), None);
        assert_eq!(service.subagent_default_thinking().unwrap(), None);
        assert_eq!(service.set_subagents_max_depth(0).unwrap(), 0);
        assert_eq!(service.subagents_max_depth().unwrap(), 0);
    }

    #[test]
    fn subagent_settings_validate_ranges_and_levels() {
        let (_dir, service) = service();
        for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
            assert!(service.set_subagent_default_thinking(Some(level)).is_ok(), "{level}");
        }
        assert_eq!(service.set_subagent_default_thinking(Some("turbo")).unwrap_err().code(), "invalid_input");
        assert_eq!(service.set_subagents_max_depth(4).unwrap_err().code(), "invalid_input");
        assert_eq!(service.set_subagents_max_concurrent(0).unwrap_err().code(), "invalid_input");
        assert_eq!(service.set_subagents_max_concurrent(33).unwrap_err().code(), "invalid_input");
        assert!(service.set_subagents_max_concurrent(1).is_ok());
        assert!(service.set_subagents_max_concurrent(32).is_ok());
    }

    #[test]
    fn subagent_default_model_validates_allowlist_and_cleans_up_on_delete() {
        let _failpoint_guard = crate::snapshot::test_failpoints::CLEANUP_FAILPOINT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_dir, service) = service();
        let provider = service
            .create_provider(ProviderInput::new(
                "测试提供商",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .unwrap();
        let model = service.create_model(&provider.id, ModelInput::new("Alpha", "alpha", 1000, 100)).unwrap();
        let model2 = service.create_model(&provider.id, ModelInput::new("Beta", "beta", 1000, 100)).unwrap();
        service.set_global_model_allowlist(Some(std::slice::from_ref(&model.id))).unwrap();
        assert_eq!(service.set_subagent_default_model(Some(&model.id)).unwrap(), Some(model.id.clone()));
        assert_eq!(service.subagent_default_model().unwrap(), Some(model.id.clone()));
        let denied = service.set_subagent_default_model(Some(&model2.id)).unwrap_err();
        assert_eq!(denied.code(), "invalid_input", "{denied}");
        assert!(denied.message().contains("允许列表"));

        service.delete_model(&model.id).unwrap();
        assert_eq!(service.subagent_default_model().unwrap(), None);
        assert_eq!(
            service.store().get_app_setting(keys::KEY_SUBAGENT_DEFAULT_MODEL).unwrap_err().code(),
            "not_found"
        );
    }
}
