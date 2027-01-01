mod common;

use common::{add_model, add_provider, workspace, TestEnv};
use just_contracts::{ModelSpec, PermissionPreset, PromptPreset, ProviderProfile, Workspace};
use just_settings::{PromptPresetInput, SettingsService};

/// 设置行快照：(key, value, value_schema_version)，按 key 排序，用于证明失败删除完全不改动设置。
fn settings_rows(service: &SettingsService) -> Vec<(String, String, u32)> {
    let mut rows: Vec<(String, String, u32)> = service
        .store()
        .list_app_settings()
        .unwrap()
        .into_iter()
        .map(|setting| {
            let versioned = service.store().get_app_setting_versioned(&setting.key).unwrap().unwrap();
            (setting.key, setting.value, versioned.schema_version)
        })
        .collect();
    rows.sort();
    rows
}

struct Fixture {
    env: TestEnv,
    ws: Workspace,
    provider: ProviderProfile,
    m1: ModelSpec,
    m2: ModelSpec,
    preset: PromptPreset,
}

fn fixture() -> Fixture {
    let env = TestEnv::new();
    let service = &env.service;
    let ws = workspace(service, "delete-atomic");
    let provider = add_provider(service, "删除测试提供商", true);
    let m1 = add_model(service, &provider.id, "Alpha", "alpha", true);
    let m2 = add_model(service, &provider.id, "Beta", "beta", true);
    let preset = service.create_prompt_preset(PromptPresetInput::append("删除测试预设", "规则")).unwrap();
    service.set_global_model_allowlist(Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
    service.set_workspace_model_allowlist(&ws.id, Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
    service.set_global_default_model(Some(&m1.id)).unwrap();
    service.set_provider_default_model(&provider.id, Some(&m1.id)).unwrap();
    // 重新读取以包含 default_model 与 updated_at 的最终值。
    let provider = service.get_provider(&provider.id).unwrap();
    service.set_global_default_prompt_preset(Some(&preset.id)).unwrap();
    service.set_workspace_default_prompt_preset(&ws.id, Some(&preset.id)).unwrap();
    service.set_default_permission_preset(PermissionPreset::WorkspaceWrite).unwrap();
    Fixture { env, ws, provider, m1, m2, preset }
}

#[derive(Debug, Clone, Copy)]
enum Corruption {
    GlobalAllowlistJson,
    WorkspaceAllowlistJson,
    GlobalDefaultModelVersion,
    WorkspaceAllowlistVersion,
    GlobalDefaultPromptJson,
    WorkspaceDefaultPromptJson,
    WorkspaceDefaultPromptVersion,
    DefaultPermissionJson,
    DefaultPermissionVersion,
    GlobalAllowlistEmptyId,
    GlobalDefaultModelEmpty,
    WorkspaceDefaultPromptEmpty,
}

impl Corruption {
    fn needle(self) -> &'static str {
        match self {
            Self::GlobalAllowlistJson
            | Self::WorkspaceAllowlistJson
            | Self::GlobalDefaultPromptJson
            | Self::WorkspaceDefaultPromptJson
            | Self::DefaultPermissionJson => "无法解析",
            Self::GlobalDefaultModelVersion => "schema_version=9",
            Self::WorkspaceAllowlistVersion => "schema_version=9",
            Self::WorkspaceDefaultPromptVersion => "schema_version=7",
            Self::DefaultPermissionVersion => "schema_version=9",
            Self::GlobalAllowlistEmptyId => "空的模型 ID",
            Self::GlobalDefaultModelEmpty | Self::WorkspaceDefaultPromptEmpty => "ID 为空",
        }
    }
}

fn apply_corruption(service: &SettingsService, corruption: Corruption) {
    let ws_id = service.store().list_workspaces().unwrap()[0].id.clone();
    let workspace_allowlist_key = format!("settings.models.workspace_allowlist.{ws_id}");
    let workspace_prompt_key = format!("settings.prompts.workspace_default.{ws_id}");
    match corruption {
        Corruption::GlobalAllowlistJson => {
            service.store().set_app_setting("settings.models.global_allowlist", "123").unwrap();
        }
        Corruption::WorkspaceAllowlistJson => {
            service.store().set_app_setting(&workspace_allowlist_key, "{\"bad\":true}").unwrap();
        }
        Corruption::GlobalDefaultModelVersion => {
            service
                .store()
                .set_app_setting_versioned("settings.models.global_default", "\"model-x\"", 9)
                .unwrap();
        }
        Corruption::WorkspaceAllowlistVersion => {
            service.store().set_app_setting_versioned(&workspace_allowlist_key, "[]", 9).unwrap();
        }
        Corruption::GlobalDefaultPromptJson => {
            service.store().set_app_setting("settings.prompts.global_default", "123").unwrap();
        }
        Corruption::WorkspaceDefaultPromptJson => {
            service.store().set_app_setting(&workspace_prompt_key, "{\"bad\":true}").unwrap();
        }
        Corruption::WorkspaceDefaultPromptVersion => {
            service.store().set_app_setting_versioned(&workspace_prompt_key, "\"preset-x\"", 7).unwrap();
        }
        Corruption::DefaultPermissionJson => {
            service.store().set_app_setting("settings.permissions.default", "\"root\"").unwrap();
        }
        Corruption::DefaultPermissionVersion => {
            service
                .store()
                .set_app_setting_versioned("settings.permissions.default", "\"full_access\"", 9)
                .unwrap();
        }
        Corruption::GlobalAllowlistEmptyId => {
            service.store().set_app_setting("settings.models.global_allowlist", "[\"  \"]").unwrap();
        }
        Corruption::GlobalDefaultModelEmpty => {
            service.store().set_app_setting("settings.models.global_default", "\"  \"").unwrap();
        }
        Corruption::WorkspaceDefaultPromptEmpty => {
            service.store().set_app_setting(&workspace_prompt_key, "\"\"").unwrap();
        }
    }
}

fn assert_provider_delete_blocked(corruption: Corruption) {
    let fx = fixture();
    let service = &fx.env.service;
    apply_corruption(service, corruption);
    let before = settings_rows(service);
    let error = service.delete_provider(&fx.provider.id).unwrap_err();
    assert_eq!(error.code(), "invalid_input", "{corruption:?}: {error}");
    assert!(
        error.message().contains(corruption.needle()),
        "{corruption:?} 期望包含 {:?}，实际：{}",
        corruption.needle(),
        error.message()
    );
    assert_eq!(settings_rows(service), before, "{corruption:?}: 失败删除不得改动任何设置");
    assert_eq!(service.get_provider(&fx.provider.id).unwrap(), fx.provider, "{corruption:?}");
    assert_eq!(service.get_model(&fx.m1.id).unwrap(), fx.m1, "{corruption:?}");
    assert_eq!(service.get_model(&fx.m2.id).unwrap(), fx.m2, "{corruption:?}");
    assert_eq!(
        service.get_provider(&fx.provider.id).unwrap().default_model.as_deref(),
        Some(fx.m1.id.as_str()),
        "{corruption:?}"
    );
    assert_eq!(service.list_models_by_provider(&fx.provider.id).unwrap().len(), 2, "{corruption:?}");
}

fn assert_model_delete_blocked(corruption: Corruption) {
    let fx = fixture();
    let service = &fx.env.service;
    apply_corruption(service, corruption);
    let before = settings_rows(service);
    let error = service.delete_model(&fx.m1.id).unwrap_err();
    assert_eq!(error.code(), "invalid_input", "{corruption:?}: {error}");
    assert!(
        error.message().contains(corruption.needle()),
        "{corruption:?} 期望包含 {:?}，实际：{}",
        corruption.needle(),
        error.message()
    );
    assert_eq!(settings_rows(service), before, "{corruption:?}: 失败删除不得改动任何设置");
    assert_eq!(service.get_model(&fx.m1.id).unwrap(), fx.m1, "{corruption:?}");
    assert_eq!(service.get_model(&fx.m2.id).unwrap(), fx.m2, "{corruption:?}");
    assert_eq!(service.get_provider(&fx.provider.id).unwrap(), fx.provider, "{corruption:?}");
    assert_eq!(
        service.get_provider(&fx.provider.id).unwrap().default_model.as_deref(),
        Some(fx.m1.id.as_str()),
        "{corruption:?}"
    );
}

fn assert_preset_delete_blocked(corruption: Corruption) {
    let fx = fixture();
    let service = &fx.env.service;
    apply_corruption(service, corruption);
    let before = settings_rows(service);
    let error = service.delete_prompt_preset(&fx.preset.id).unwrap_err();
    assert_eq!(error.code(), "invalid_input", "{corruption:?}: {error}");
    assert!(
        error.message().contains(corruption.needle()),
        "{corruption:?} 期望包含 {:?}，实际：{}",
        corruption.needle(),
        error.message()
    );
    assert_eq!(settings_rows(service), before, "{corruption:?}: 失败删除不得改动任何设置");
    assert_eq!(service.get_prompt_preset(&fx.preset.id).unwrap(), fx.preset, "{corruption:?}");
    assert_eq!(service.list_prompt_presets().unwrap().len(), 2, "{corruption:?}");
}

#[test]
fn corrupt_settings_block_provider_delete_and_keep_entities_and_settings() {
    for corruption in [
        Corruption::GlobalAllowlistJson,
        Corruption::WorkspaceAllowlistJson,
        Corruption::GlobalDefaultModelVersion,
        Corruption::WorkspaceAllowlistVersion,
        Corruption::GlobalDefaultPromptJson,
        Corruption::WorkspaceDefaultPromptJson,
        Corruption::WorkspaceDefaultPromptVersion,
        Corruption::DefaultPermissionJson,
        Corruption::DefaultPermissionVersion,
        Corruption::GlobalAllowlistEmptyId,
        Corruption::GlobalDefaultModelEmpty,
        Corruption::WorkspaceDefaultPromptEmpty,
    ] {
        assert_provider_delete_blocked(corruption);
    }
}

#[test]
fn corrupt_settings_block_model_delete_and_keep_entities_and_settings() {
    for corruption in [
        Corruption::GlobalAllowlistJson,
        Corruption::WorkspaceAllowlistJson,
        Corruption::GlobalDefaultModelVersion,
        Corruption::WorkspaceAllowlistVersion,
        Corruption::DefaultPermissionJson,
        Corruption::DefaultPermissionVersion,
        Corruption::GlobalAllowlistEmptyId,
        Corruption::GlobalDefaultModelEmpty,
    ] {
        assert_model_delete_blocked(corruption);
    }
}

#[test]
fn corrupt_settings_block_preset_delete_and_keep_entities_and_settings() {
    for corruption in [
        Corruption::GlobalDefaultPromptJson,
        Corruption::WorkspaceDefaultPromptJson,
        Corruption::WorkspaceDefaultPromptVersion,
        Corruption::DefaultPermissionJson,
        Corruption::DefaultPermissionVersion,
        Corruption::GlobalAllowlistJson,
        Corruption::GlobalDefaultModelVersion,
        Corruption::WorkspaceDefaultPromptEmpty,
    ] {
        assert_preset_delete_blocked(corruption);
    }
}

#[test]
fn preset_delete_preflight_failure_keeps_defaults_references_intact() {
    let fx = fixture();
    let service = &fx.env.service;
    apply_corruption(service, Corruption::DefaultPermissionJson);
    let before = settings_rows(service);
    assert_eq!(service.delete_prompt_preset(&fx.preset.id).unwrap_err().code(), "invalid_input");
    assert_eq!(settings_rows(service), before);
    assert_eq!(service.get_prompt_preset(&fx.preset.id).unwrap(), fx.preset);
    // 原始行仍然分别引用该预设（未被半清理）。
    let global_prompt = service.store().get_app_setting("settings.prompts.global_default").unwrap();
    assert_eq!(global_prompt.value, format!("\"{}\"", fx.preset.id));
    let workspace_prompt =
        service.store().get_app_setting(&format!("settings.prompts.workspace_default.{}", fx.ws.id)).unwrap();
    assert_eq!(workspace_prompt.value, format!("\"{}\"", fx.preset.id));
}

#[test]
fn partial_cleanup_or_completed_cleanup_retries_converge() {
    // 场景 A：设置只被清理了一部分（实体仍在），重复调用删除会继续清理并成功。
    let fx = fixture();
    let service = &fx.env.service;
    // 模拟部分完成：全局默认已清、全局 allowlist 只移除了 m2，工作区 allowlist 尚未处理。
    service.store().delete_app_setting("settings.models.global_default").unwrap();
    service
        .store()
        .set_app_setting("settings.models.global_allowlist", &format!("[\"{}\"]", fx.m1.id))
        .unwrap();
    service.delete_provider(&fx.provider.id).unwrap();
    assert_eq!(service.get_provider(&fx.provider.id).unwrap_err().code(), "not_found");
    assert_eq!(service.get_model(&fx.m1.id).unwrap_err().code(), "not_found");
    assert_eq!(service.get_model(&fx.m2.id).unwrap_err().code(), "not_found");
    assert_eq!(service.global_default_model().unwrap(), None);
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
    assert_eq!(service.workspace_model_allowlist(&fx.ws.id).unwrap(), Some(vec![]));
    // 提示词默认与默认权限不相关，保持原样。
    assert_eq!(service.global_default_prompt_preset().unwrap(), Some(fx.preset.id.clone()));
    assert_eq!(service.workspace_default_prompt_preset(&fx.ws.id).unwrap(), Some(fx.preset.id.clone()));
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::WorkspaceWrite);
    // 已完全删除后的重复调用返回 NotFound，且设置保持已清理状态。
    let rows_after = settings_rows(service);
    assert_eq!(service.delete_provider(&fx.provider.id).unwrap_err().code(), "not_found");
    assert_eq!(settings_rows(service), rows_after);

    // 场景 B：清理已完成但实体尚未删除（例如上次在最后一步前中断），重试只需完成实体删除。
    let fx = fixture();
    let service = &fx.env.service;
    service.store().delete_app_setting("settings.models.global_default").unwrap();
    service
        .store()
        .set_app_setting("settings.models.global_allowlist", &format!("[\"{}\"]", fx.m2.id))
        .unwrap();
    service
        .store()
        .set_app_setting(
            &format!("settings.models.workspace_allowlist.{}", fx.ws.id),
            &format!("[\"{}\"]", fx.m2.id),
        )
        .unwrap();
    service.delete_model(&fx.m1.id).unwrap();
    assert_eq!(service.get_model(&fx.m1.id).unwrap_err().code(), "not_found");
    assert_eq!(service.get_model(&fx.m2.id).unwrap().id, fx.m2.id);
    assert_eq!(service.get_provider(&fx.provider.id).unwrap().default_model, None);
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![fx.m2.id.clone()]));
    assert_eq!(service.workspace_model_allowlist(&fx.ws.id).unwrap(), Some(vec![fx.m2.id.clone()]));
    let rows_after = settings_rows(service);
    assert_eq!(service.delete_model(&fx.m1.id).unwrap_err().code(), "not_found");
    assert_eq!(settings_rows(service), rows_after);

    // 场景 C：没有任何设置引用的模型可以直接删除，设置行不变。
    let fx = fixture();
    let service = &fx.env.service;
    let m3 = add_model(service, &fx.provider.id, "Gamma", "gamma", true);
    let before = settings_rows(service);
    service.delete_model(&m3.id).unwrap();
    assert_eq!(service.get_model(&m3.id).unwrap_err().code(), "not_found");
    assert_eq!(settings_rows(service), before);
    // 其余引用与实体保持不变。
    assert_eq!(service.get_model(&fx.m1.id).unwrap(), fx.m1);
    assert_eq!(service.global_default_model().unwrap(), Some(fx.m1.id.clone()));
}
