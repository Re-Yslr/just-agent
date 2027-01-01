use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use just_contracts::{
    CredentialRef, InputModality, PI_DEFAULT_PROMPT_PRESET_ID, PermissionPreset, PromptMode, ServiceError,
    ThinkingLevel,
};
use just_settings::SettingsService;
use just_settings_ui::{
    AppearanceMode, ArchivedConversationAction, ArchivedConversationItem, BUILTIN_SLOTS, ConfigSubpage,
    ConfirmAction, CredentialChoice, Density, FontSize, GeneralPreferences, Language, ModelDraft,
    NOTIFICATION_VOLUME_MAX, NOTIFICATION_VOLUME_STEP, NotificationEventKind, NotificationSound,
    NotificationTiming, NotificationUiPreferences, PersonalizationPreferences, PromptDraft, ProviderDraft,
    SETTINGS_VIEW_ID, SIGNATURE_MAX_CHARS, SendModeUi, SettingsAboutInfo, SettingsPage, SettingsSection,
    SettingsUiPreferences, StartupBehavior, builtin_slot, extension_effective_section, group_search_results,
    permission_preset_behavior_zh, runtime_environment_info, search_settings, slot_section, slots,
    unavailable_feature, unique_copy_name,
};
use just_store::SqliteStore;
use just_ui::theme::ThemeMode;

fn memory_service() -> SettingsService {
    SettingsService::new(SqliteStore::open(":memory:").expect("open in-memory store"))
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|character| {
        let code = character as u32;
        (0x4E00..=0x9FFF).contains(&code) || (0x3400..=0x4DBF).contains(&code)
    })
}

fn assert_chinese(label: &str, text: &str) {
    assert!(has_cjk(text), "{label} should contain Chinese text: {text}");
}

fn add_provider(page: &mut SettingsPage, name: &str, url: &str) -> just_contracts::ProviderProfile {
    page.start_add_provider();
    {
        let draft = &mut page.provider_editor_mut().expect("provider editor").draft;
        draft.name = name.to_owned();
        draft.base_url = url.to_owned();
    }
    page.save_provider().expect("save provider")
}

fn add_model(
    page: &mut SettingsPage,
    provider_id: &str,
    name: &str,
    model_id: &str,
) -> just_contracts::ModelSpec {
    assert!(page.start_add_model(provider_id));
    {
        let draft = &mut page.model_editor_mut().expect("model editor").draft;
        draft.name = name.to_owned();
        draft.model_id = model_id.to_owned();
        draft.context_window = "128000".to_owned();
        draft.max_output_tokens = "16000".to_owned();
    }
    page.save_model().expect("save model")
}

#[test]
fn smoke_page_loads_all_sections_and_fixed_view_id() {
    let service = memory_service();
    let workspace = service.store().create_workspace("D:/work/demo", "演示工作区", true).expect("workspace");
    let mut page = SettingsPage::new(service.clone())
        .with_theme(ThemeMode::Light)
        .with_preferences(SettingsUiPreferences::default())
        .with_about(SettingsAboutInfo::default());
    assert_eq!(page.view_id(), SETTINGS_VIEW_ID);
    assert_eq!(page.view_id(), "just-settings-page");
    assert_eq!(page.theme_mode(), ThemeMode::Light);
    assert_eq!(page.active_section(), SettingsSection::General);
    assert_eq!(page.workspaces().len(), 1);
    assert_eq!(page.workspaces()[0].id, workspace.id);
    assert!(page.presets().iter().any(|preset| preset.id == PI_DEFAULT_PROMPT_PRESET_ID));
    assert_eq!(page.selected_prompt_id(), Some(PI_DEFAULT_PROMPT_PRESET_ID));
    assert_eq!(page.default_permission(), PermissionPreset::FullAccess);
    assert!(page.load_error().is_none());

    let sections_seen = Arc::new(Mutex::new(Vec::new()));
    let captured = sections_seen.clone();
    page = page.with_on_section_changed(Arc::new(move |section| {
        captured.lock().unwrap().push(section);
    }));
    for section in SettingsSection::ALL {
        page.set_active_section(section);
        assert_eq!(page.active_section(), section);
    }
    page.set_active_section(SettingsSection::About);
    let seen = sections_seen.lock().unwrap().clone();
    assert_eq!(seen.first().copied(), Some(SettingsSection::Appearance));
    assert_eq!(seen.last().copied(), Some(SettingsSection::About));
    assert_eq!(seen.len(), SettingsSection::ALL.len() - 1, "same section should not fire callback");

    // 全套表单/编辑态 smoke：打开后取消，不写入服务。
    page.set_active_section(SettingsSection::ModelsProviders);
    page.start_add_provider();
    assert!(page.provider_editor().is_some());
    page.cancel_provider_editor();
    assert!(page.provider_editor().is_none());
    let provider = add_provider(&mut page, "模型服务", "https://api.example.com/v1");
    assert!(page.start_add_model(&provider.id));
    assert!(page.model_editor().is_some());
    page.cancel_model_editor();
    page.set_active_section(SettingsSection::PromptPresets);
    page.start_new_prompt();
    assert!(page.prompt_editor().is_some());
    page.cancel_prompt_editor();
    assert!(page.prompt_editor().is_none());
}

#[test]
fn search_matches_across_sections_groups_and_navigates_with_highlight() {
    let service = memory_service();
    let workspace = service.store().create_workspace("D:/work/demo", "演示工作区", true).expect("workspace");
    let mut page = SettingsPage::new(service.clone());
    let provider = add_provider(&mut page, "Acme Relay", "https://api.acme.example/v1");
    let _model = add_model(&mut page, &provider.id, "Acme Chat", "acme-chat");
    let _workspace = workspace;

    let callback_sections = Arc::new(Mutex::new(Vec::new()));
    let captured = callback_sections.clone();
    page = page.with_on_section_changed(Arc::new(move |section| {
        captured.lock().unwrap().push(section);
    }));

    // 纯函数：空查询无结果；关键词跨分类；分组顺序遵循分类顺序。
    let index = page.search_index();
    assert!(search_settings(&index, "   ").is_empty());
    assert!(search_settings(&index, "完全不存在的关键词xyz").is_empty());
    let results = search_settings(&index, "权限");
    assert!(!results.is_empty());
    assert!(results.iter().any(|result| {
        result.item.section == SettingsSection::Config
            && result.item.config_subpage == Some(ConfigSubpage::Permissions)
    }));
    let grouped = group_search_results(&results);
    let group_sections: Vec<SettingsSection> = grouped.iter().map(|(section, _)| *section).collect();
    let mut sorted = group_sections.clone();
    sorted.sort_by_key(|section| section.index());
    assert_eq!(group_sections, sorted, "groups must follow fixed section order");
    assert!(grouped.iter().all(|(_, entries)| !entries.is_empty()));

    page.set_search_query("API Key");
    let api_results = page.search_results();
    assert!(api_results.iter().any(|result| result.item.id == "models.add-provider"));
    let api_grouped = page.grouped_search_results();
    assert!(api_grouped.iter().any(|(section, _)| *section == SettingsSection::Config));

    page.set_search_query("Acme");
    let acme_results = page.search_results();
    assert!(acme_results.iter().any(|result| result.item.id == format!("models.provider.{}", provider.id)));
    assert!(acme_results.iter().any(|result| {
        result.item.section == SettingsSection::Config
            && result.item.config_subpage == Some(ConfigSubpage::ModelsProviders)
    }));

    page.set_search_query("电脑操作");
    let slot_results = page.search_results();
    assert!(slot_results.iter().any(|result| {
        result.item.id == slots::COMPUTER_USE && result.item.section == SettingsSection::ComputerUse
    }));

    let target = acme_results
        .iter()
        .find(|result| result.item.id == format!("models.provider.{}", provider.id))
        .expect("provider search result")
        .clone();
    page.navigate_to_search_result(&target);
    assert_eq!(page.active_section(), SettingsSection::Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::ModelsProviders);
    assert_eq!(page.highlighted_anchor(), Some(format!("models.provider.{}", provider.id).as_str()));
    assert!(page.search_query().is_empty());
    assert!(page.search_results().is_empty());
    assert_eq!(callback_sections.lock().unwrap().last().copied(), Some(SettingsSection::Config));

    // 中文空态/搜索词不产生结果。
    page.set_search_query("no-such-setting-zzz");
    assert!(page.search_results().is_empty());
    assert!(page.grouped_search_results().is_empty());
}

#[test]
fn general_and_appearance_defaults_callbacks_and_errors() {
    let defaults = SettingsUiPreferences::default();
    assert_eq!(defaults.general.language, Language::SimplifiedChinese);
    assert_eq!(defaults.general.startup, StartupBehavior::RestoreLastSession);
    assert_eq!(defaults.general.density, Density::Comfortable);
    assert_eq!(defaults.appearance.mode, AppearanceMode::Dark);
    assert_eq!(defaults.appearance.font_size, FontSize::Medium);
    assert!(!defaults.appearance.reduce_motion);
    assert_eq!(AppearanceMode::FollowSystem.resolve(ThemeMode::Light), ThemeMode::Light);
    assert_eq!(AppearanceMode::FollowSystem.resolve(ThemeMode::Dark), ThemeMode::Dark);
    assert_eq!(FontSize::Large.base_px(), 16.0);

    let seen = Arc::new(Mutex::new(Vec::<SettingsUiPreferences>::new()));
    let captured = seen.clone();
    let mut page = SettingsPage::new(memory_service())
        .with_preferences(SettingsUiPreferences::default())
        .with_on_preferences_changed(Arc::new(move |next| {
            captured.lock().unwrap().push(next.clone());
            Ok(())
        }));
    page.set_startup_behavior(StartupBehavior::NewConversation).unwrap();
    assert_eq!(page.preferences().general.startup, StartupBehavior::NewConversation);
    assert_eq!(page.toast().map(|toast| toast.message.as_str()), Some("已保存偏好设置"));
    page.set_density(Density::Compact).unwrap();
    page.set_appearance_mode(AppearanceMode::FollowSystem).unwrap();
    page.set_font_size(FontSize::Large).unwrap();
    page.set_reduce_motion(true).unwrap();
    assert_eq!(page.preferences().appearance.mode, AppearanceMode::FollowSystem);
    assert_eq!(page.preferences().appearance.font_size, FontSize::Large);
    assert!(page.preferences().appearance.reduce_motion);
    assert_eq!(seen.lock().unwrap().len(), 5);

    let should_fail = Arc::new(AtomicBool::new(true));
    let fail_flag = should_fail.clone();
    let mut failing_page =
        SettingsPage::new(memory_service()).with_on_preferences_changed(Arc::new(move |_next| {
            if fail_flag.load(Ordering::SeqCst) {
                Err(ServiceError::unavailable("模拟偏好保存失败"))
            } else {
                Ok(())
            }
        }));
    let error = failing_page.set_density(Density::Spacious).unwrap_err();
    assert!(error.message().contains("模拟偏好保存失败"));
    assert_eq!(failing_page.preferences().general.density, Density::Comfortable);
    assert_eq!(failing_page.section_error(), Some("模拟偏好保存失败"));
    should_fail.store(false, Ordering::SeqCst);
    failing_page.retry_preferences().unwrap();
    assert!(failing_page.section_error().is_none());
    assert!(failing_page.toast().is_some());
}

#[test]
fn provider_form_validates_empty_url_duplicates_and_never_stores_secret() {
    let mut page = SettingsPage::new(memory_service());
    page.start_add_provider();
    let error = page.save_provider().unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(
        page.form_error().unwrap_or("").contains("不能为空"),
        "empty name error: {:?}",
        page.form_error()
    );
    assert!(page.providers().is_empty());

    {
        let draft = &mut page.provider_editor_mut().unwrap().draft;
        draft.name = "Acme".to_owned();
        draft.base_url = "ftp://api.example.com/v1".to_owned();
    }
    page.save_provider().unwrap_err();
    let url_error = page.form_error().unwrap_or("").to_owned();
    assert!(url_error.contains("http://") || url_error.contains("https://"), "url error: {url_error}");
    assert!(has_cjk(&url_error));
    assert!(page.providers().is_empty());

    let sentinel = "sk-live-super-secret-123";
    {
        let draft = &mut page.provider_editor_mut().unwrap().draft;
        draft.base_url = "https://api.example.com/v1".to_owned();
        draft.credential_kind = CredentialChoice::Environment;
        draft.credential_name = sentinel.to_owned();
    }
    page.save_provider().unwrap_err();
    let secret_error = page.form_error().unwrap_or("").to_owned();
    assert!(
        !secret_error.contains(sentinel),
        "validation error must not echo typed secret-like input: {secret_error}"
    );
    assert!(page.providers().is_empty());

    {
        let draft = &mut page.provider_editor_mut().unwrap().draft;
        draft.credential_kind = CredentialChoice::Environment;
        draft.credential_name = "OPENAI_API_KEY".to_owned();
    }
    let saved = page.save_provider().expect("save provider");
    assert_eq!(saved.name, "Acme");
    assert_eq!(saved.base_url, "https://api.example.com/v1");
    assert_eq!(saved.api_key_ref, Some(CredentialRef::environment("OPENAI_API_KEY")));
    assert!(page.provider_editor().is_none());
    assert!(page.form_error().is_none());
    assert!(page.toast().unwrap().message.contains("已保存提供商"));
    let all_search = format!("{:?}", page.search_index());
    assert!(!all_search.contains(sentinel), "secret-like input must not leak into rendered/search state");

    // 名称重复（忽略大小写）。
    page.start_add_provider();
    {
        let draft = &mut page.provider_editor_mut().unwrap().draft;
        draft.name = "acme".to_owned();
        draft.base_url = "https://api2.example.com/v1".to_owned();
    }
    page.save_provider().unwrap_err();
    assert!(page.form_error().unwrap().contains("已存在"));
    assert_eq!(page.providers().len(), 1);
}

#[test]
fn provider_modal_probes_models_and_creates_selected_and_manual_models_inline() {
    let mut page =
        SettingsPage::new(memory_service()).with_on_provider_models(Arc::new(|base_url, _api, api_key| {
            assert_eq!(base_url, "https://api.example.com/v1");
            assert_eq!(api_key, "sk-test-secret");
            Ok(vec!["model-a".to_owned(), "model-b".to_owned()])
        }));
    page.start_add_provider();
    {
        let editor = page.provider_editor_mut().unwrap();
        editor.draft.name = "Acme".to_owned();
        editor.draft.base_url = "https://api.example.com/v1".to_owned();
        editor.api_key = "sk-test-secret".to_owned();
    }
    let fetched = page.fetch_provider_models().expect("fetch models");
    assert_eq!(fetched, vec!["model-a".to_owned(), "model-b".to_owned()]);
    {
        let editor = page.provider_editor().unwrap();
        assert_eq!(editor.probe_ok, Some(true));
        assert_eq!(editor.fetched_models.len(), 2);
        assert!(editor.probe_message.as_deref().unwrap_or("").contains("已获取 2 个模型"));
    }
    {
        let editor = page.provider_editor_mut().unwrap();
        editor.selected_models.push("model-a".to_owned());
        editor.model_id = "model-b, model-c".to_owned();
    }
    let saved = page.save_provider().expect("save provider with models");
    assert_eq!(saved.name, "Acme");
    assert!(page.provider_editor().is_none());
    let mut model_ids: Vec<String> = page
        .models()
        .iter()
        .filter(|model| model.provider_id == saved.id)
        .map(|model| model.model_id.clone())
        .collect();
    model_ids.sort();
    assert_eq!(model_ids, vec!["model-a".to_owned(), "model-b".to_owned(), "model-c".to_owned()]);
    assert!(page.toast().unwrap().message.contains("新增 3 个模型"));
    let search_dump = format!("{:?}", page.search_index());
    assert!(!search_dump.contains("sk-test-secret"));

    page.start_edit_provider(&saved.id);
    let editor = page.provider_editor().unwrap();
    assert!(editor.api_key.is_empty(), "temporary key must not be rehydrated on edit");
    assert!(editor.selected_models.is_empty());
}

#[test]
fn model_form_validates_empty_capacity_duplicates_and_saves_capabilities() {
    let mut page = SettingsPage::new(memory_service());
    let provider = add_provider(&mut page, "Acme", "https://api.example.com/v1");
    assert!(page.start_add_model(&provider.id));
    page.save_model().unwrap_err();
    let empty_error = page.form_error().unwrap_or("").to_owned();
    assert!(empty_error.contains("不能为空"), "empty model error: {empty_error}");

    {
        let draft = &mut page.model_editor_mut().unwrap().draft;
        draft.name = "Acme Chat".to_owned();
        draft.model_id = "acme-chat".to_owned();
        draft.context_window = "abc".to_owned();
        draft.max_output_tokens = "16000".to_owned();
    }
    page.save_model().unwrap_err();
    let context_error = page.form_error().unwrap_or("").to_owned();
    assert!(
        context_error.contains("上下文窗口") && context_error.contains("整数"),
        "context error: {context_error}"
    );

    {
        let draft = &mut page.model_editor_mut().unwrap().draft;
        draft.context_window = "1000".to_owned();
        draft.max_output_tokens = "2000".to_owned();
    }
    page.save_model().unwrap_err();
    let max_error = page.form_error().unwrap_or("").to_owned();
    assert!(has_cjk(&max_error) && (max_error.contains("最大输出") || max_error.contains("上下文")));

    {
        let draft = &mut page.model_editor_mut().unwrap().draft;
        draft.context_window = "128000".to_owned();
        draft.max_output_tokens = "16000".to_owned();
        draft.toggle_input(InputModality::Image);
        draft.toggle_reasoning(ThinkingLevel::High);
        draft.toggle_reasoning(ThinkingLevel::Medium);
    }
    let model = page.save_model().expect("save model");
    assert_eq!(model.model_id, "acme-chat");
    assert_eq!(model.context_window, 128000);
    assert_eq!(model.max_output_tokens, 16000);
    assert!(model.input.contains(&InputModality::Text));
    assert!(model.input.contains(&InputModality::Image));
    assert!(model.reasoning_levels.contains(&ThinkingLevel::Medium));
    assert!(model.reasoning_levels.contains(&ThinkingLevel::High));
    assert!(page.form_error().is_none());

    // 重复上游模型 ID。
    assert!(page.start_add_model(&provider.id));
    {
        let draft = &mut page.model_editor_mut().unwrap().draft;
        draft.name = "另一个显示名".to_owned();
        draft.model_id = "ACME-CHAT".to_owned();
        draft.context_window = "128000".to_owned();
        draft.max_output_tokens = "16000".to_owned();
    }
    page.save_model().unwrap_err();
    assert!(page.form_error().unwrap().contains("模型 ID 已存在"));
    assert_eq!(page.models().len(), 1);

    // 编辑模型改名并设置默认。
    assert!(page.start_edit_model(&model.id));
    page.model_editor_mut().unwrap().draft.name = "Acme Chat v2".to_owned();
    let updated = page.save_model().expect("update model");
    assert_eq!(updated.name, "Acme Chat v2");
    assert_eq!(updated.id, model.id);
    page.set_global_default_model(Some(&model.id)).unwrap();
    assert_eq!(page.global_default_model(), Some(model.id.as_str()));
    check_global_allowlist_and_defaults(&mut page, &provider.id, &model.id);
}

fn check_global_allowlist_and_defaults(page: &mut SettingsPage, provider_id: &str, model_id: &str) {
    page.set_provider_default_model(provider_id, Some(model_id)).unwrap();
    assert_eq!(page.providers()[0].default_model.as_deref(), Some(model_id));
    assert_eq!(page.global_allowlist(), None);
    page.set_global_allowlist_mode(true).unwrap();
    assert_eq!(page.global_allowlist(), Some(std::slice::from_ref(&model_id.to_owned())));
    page.toggle_global_allowed_model(model_id).unwrap();
    assert_eq!(page.global_allowlist(), Some(&[][..]));
    page.toggle_global_allowed_model(model_id).unwrap();
    assert_eq!(page.global_allowlist().map(|ids| ids.len()), Some(1));
    page.set_global_allowlist_mode(false).unwrap();
    assert_eq!(page.global_allowlist(), None);
}

#[test]
fn provider_and_model_deletion_use_confirmation_modal() {
    let mut page = SettingsPage::new(memory_service());
    let provider = add_provider(&mut page, "Acme", "https://api.example.com/v1");
    let model = add_model(&mut page, &provider.id, "Acme Chat", "acme-chat");
    page.request_delete_model(&model.id);
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::DeleteModel { .. })));
    page.cancel_confirmation();
    assert!(page.pending_confirmation().is_none());
    assert_eq!(page.models().len(), 1);

    page.request_delete_model(&model.id);
    page.confirm_pending().unwrap();
    assert!(page.models().is_empty());
    assert!(page.pending_confirmation().is_none());
    assert!(page.toast().unwrap().message.contains("已删除模型"));

    let second_model = add_model(&mut page, &provider.id, "Acme Chat 2", "acme-chat-2");
    page.set_global_default_model(Some(&second_model.id)).unwrap();
    page.request_delete_provider(&provider.id);
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::DeleteProvider { .. })));
    page.confirm_pending().unwrap();
    assert!(page.providers().is_empty());
    assert!(page.models().is_empty());
    assert_eq!(page.global_default_model(), None);
    assert!(page.toast().unwrap().message.contains("已删除提供商"));
    assert_chinese("delete toast", &page.toast().unwrap().message);
}

#[test]
fn prompt_presets_pi_default_readonly_copy_replace_scope_and_delete() {
    let service = memory_service();
    let workspace = service.store().create_workspace("D:/work/demo", "演示工作区", true).expect("workspace");
    let mut page = SettingsPage::new(service.clone());
    assert!(page.presets().iter().any(|preset| preset.id == PI_DEFAULT_PROMPT_PRESET_ID));
    assert_eq!(page.selected_prompt_id(), Some(PI_DEFAULT_PROMPT_PRESET_ID));
    let builtin = page.presets().iter().find(|preset| preset.id == PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert_eq!(builtin.name, "Just 默认");
    assert!(!builtin.name.contains("Pi"));
    let pi_preview = page.selected_prompt_preview().expect("pi preview");
    assert_eq!(pi_preview.char_count, 0);
    assert!(pi_preview.warning_zh.is_none());
    assert!(pi_preview.summary_zh.contains("Just 默认"));
    assert!(!pi_preview.summary_zh.contains("Pi"));

    let prompt_search: Vec<_> = page
        .search_index()
        .into_iter()
        .filter(|item| {
            item.section == SettingsSection::Config
                && item.config_subpage == Some(ConfigSubpage::AgentPresets)
        })
        .collect();
    let list_item =
        prompt_search.iter().find(|item| item.id == "prompts.list").expect("prompts.list search item");
    assert!(list_item.description.contains("Just 默认"));
    assert!(!list_item.description.contains("Pi 默认"));
    assert!(list_item.keywords.iter().any(|keyword| keyword == "Just 默认"));
    assert!(!list_item.keywords.iter().any(|keyword| keyword == "Pi 默认"));
    let mode_item =
        prompt_search.iter().find(|item| item.id == "prompts.mode").expect("prompts.mode search item");
    assert!(mode_item.description.contains("Just 默认"));
    assert!(!mode_item.description.contains("Pi 默认"));
    for item in &prompt_search {
        assert!(!item.title.contains("Pi 默认"), "old brand in search title: {}", item.title);
        assert!(
            !item.description.contains("Pi 默认"),
            "old brand in search description: {}",
            item.description
        );
        assert!(
            !item.description.contains("pi 自带"),
            "old brand in search description: {}",
            item.description
        );
    }

    assert!(!page.start_edit_prompt(PI_DEFAULT_PROMPT_PRESET_ID));
    assert!(page.section_error().unwrap_or("").contains("只读"));
    let edit_error = page.section_error().unwrap_or("").to_owned();
    assert!(edit_error.contains("Just 默认"));
    assert!(!edit_error.contains("Pi 默认"));
    page.request_delete_prompt(PI_DEFAULT_PROMPT_PRESET_ID);
    assert!(page.pending_confirmation().is_none());
    assert!(page.section_error().unwrap_or("").contains("只读"));
    let delete_error = page.section_error().unwrap_or("").to_owned();
    assert!(delete_error.contains("Just 默认"));
    assert!(!delete_error.contains("Pi 默认"));

    page.start_new_prompt();
    page.save_prompt().unwrap_err();
    assert!(page.form_error().unwrap_or("").contains("请输入预设名称"));
    {
        let draft = &mut page.prompt_editor_mut().unwrap().draft;
        draft.name = "团队规则".to_owned();
        draft.description = "团队编码约定".to_owned();
        draft.text = "先读测试再改代码。".to_owned();
        draft.mode = PromptMode::Append;
    }
    let preset = page.save_prompt().expect("create prompt");
    assert_eq!(preset.name, "团队规则");
    assert_eq!(page.selected_prompt_id(), Some(preset.id.as_str()));
    assert_eq!(page.presets().len(), 2);
    assert!(page.toast().unwrap().message.contains("已保存提示词预设"));
    let append_preview = page.selected_prompt_preview().expect("preview");
    assert!(append_preview.warning_zh.is_none());
    assert_eq!(append_preview.char_count, "先读测试再改代码。".chars().count());

    assert!(page.start_edit_prompt(&preset.id));
    page.prompt_editor_mut().unwrap().draft.mode = PromptMode::Replace;
    let replaced = page.save_prompt().expect("update prompt");
    assert_eq!(replaced.mode, PromptMode::Replace);
    let replace_preview = page.selected_prompt_preview().expect("replace preview");
    assert!(replace_preview.overrides_pi_default);
    assert!(
        replace_preview.warning_zh.as_deref().unwrap_or("").contains("替换")
            || replace_preview.warning_zh.as_deref().unwrap_or("").contains("覆盖")
    );

    assert!(page.start_copy_prompt(&preset.id));
    let copy_draft = page.prompt_editor().unwrap().draft.clone();
    assert_ne!(copy_draft.name, preset.name);
    assert!(copy_draft.name.contains("副本"));
    assert_eq!(copy_draft.text, replaced.text);
    assert!(page.prompt_editor().unwrap().is_copy);
    page.prompt_editor_mut().unwrap().draft.name = preset.name.clone();
    page.save_prompt().unwrap_err();
    assert!(page.form_error().unwrap_or("").contains("已存在"));
    page.prompt_editor_mut().unwrap().draft.name = "团队规则 副本".to_owned();
    let copy = page.save_prompt().expect("save copy");
    assert_eq!(copy.name, "团队规则 副本");
    assert_eq!(page.presets().len(), 3);
    assert_eq!(unique_copy_name("团队规则", &["团队规则", "团队规则 副本"]), "团队规则 副本 2");

    page.set_global_default_prompt(Some(&copy.id)).unwrap();
    assert_eq!(page.global_default_prompt(), Some(copy.id.as_str()));
    page.set_global_default_prompt(None).unwrap();
    assert!(page.toast().unwrap().message.contains("回退 Just 默认"));
    assert!(!page.toast().unwrap().message.contains("Pi 默认"));
    page.set_global_default_prompt(Some(&copy.id)).unwrap();
    page.set_workspace_default_prompt(&workspace.id, Some(&preset.id)).unwrap();
    assert_eq!(page.workspace_default_prompt(&workspace.id), Some(preset.id.as_str()));
    page.set_workspace_default_prompt(&workspace.id, None).unwrap();
    assert_eq!(page.workspace_default_prompt(&workspace.id), None);

    page.request_delete_prompt(&copy.id);
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::DeletePrompt { .. })));
    page.confirm_pending().unwrap();
    assert!(!page.presets().iter().any(|item| item.id == copy.id));
    assert_eq!(page.global_default_prompt(), None);
    assert_eq!(page.presets().len(), 2);
    assert!(page.toast().unwrap().message.contains("已删除提示词预设"));
}

#[test]
fn permissions_select_service_full_access_confirm_and_workspace_allowlists() {
    let service = memory_service();
    let workspace = service.store().create_workspace("D:/work/demo", "演示工作区", true).expect("workspace");
    let mut page = SettingsPage::new(service.clone());
    let provider = add_provider(&mut page, "Acme", "https://api.example.com/v1");
    let model_a = add_model(&mut page, &provider.id, "Acme A", "acme-a");
    let model_b = add_model(&mut page, &provider.id, "Acme B", "acme-b");
    assert_eq!(page.default_permission(), PermissionPreset::FullAccess);
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::FullAccess);

    // 直接调用服务切换（权限选择调用服务）。
    let saved = page.select_permission_preset(PermissionPreset::ReadOnly).unwrap();
    assert_eq!(saved, PermissionPreset::ReadOnly);
    assert_eq!(page.default_permission(), PermissionPreset::ReadOnly);
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::ReadOnly);

    // 切到完全访问必须确认，确认前不写服务。
    page.request_permission_preset(PermissionPreset::FullAccess);
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::SelectFullAccess)));
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::ReadOnly);
    page.cancel_confirmation();
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::ReadOnly);
    page.request_permission_preset(PermissionPreset::FullAccess);
    page.confirm_pending().unwrap();
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::FullAccess);
    assert!(page.pending_confirmation().is_none());

    page.request_permission_preset(PermissionPreset::WorkspaceWrite);
    assert!(page.pending_confirmation().is_none());
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::WorkspaceWrite);

    // 工作区允许列表：继承 -> 自定义 -> 收窄 -> 空 -> 继承。
    assert_eq!(page.workspace_allowlist(&workspace.id), None);
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id).len(), 2);
    page.set_workspace_allowlist_custom(&workspace.id).unwrap();
    let custom = page.workspace_allowlist(&workspace.id).expect("custom list").to_vec();
    assert!(custom.contains(&model_a.id));
    assert!(custom.contains(&model_b.id));
    page.toggle_workspace_allowed_model(&workspace.id, &model_a.id).unwrap();
    assert_eq!(page.workspace_allowlist(&workspace.id), Some(&[model_b.id.clone()][..]));
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id), vec![model_b.id.clone()]);
    page.toggle_workspace_allowed_model(&workspace.id, &model_b.id).unwrap();
    assert!(page.workspace_allowlist(&workspace.id).unwrap().is_empty());
    page.toggle_workspace_allowed_model(&workspace.id, &model_a.id).unwrap();
    assert_eq!(page.workspace_allowlist(&workspace.id), Some(&[model_a.id.clone()][..]));
    page.set_workspace_allowlist_inherit(&workspace.id).unwrap();
    assert_eq!(page.workspace_allowlist(&workspace.id), None);

    // 全局允许列表收窄；工作区继承时只能看到全局允许的模型。
    page.set_global_allowlist_mode(true).unwrap();
    page.toggle_global_allowed_model(&model_a.id).unwrap();
    assert_eq!(page.global_allowlist(), Some(&[model_b.id.clone()][..]));
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id), vec![model_b.id.clone()]);
    page.set_workspace_allowlist_custom(&workspace.id).unwrap();
    assert_eq!(page.workspace_allowlist(&workspace.id), Some(&[model_b.id.clone()][..]));
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id), vec![model_b.id.clone()]);
    // 继承模式误调 toggle 应失败并内联中文错误。
    page.set_workspace_allowlist_inherit(&workspace.id).unwrap();
    let err = page.toggle_workspace_allowed_model(&workspace.id, &model_b.id).unwrap_err();
    assert!(err.message().contains("继承"));
    assert!(page.section_error().unwrap_or("").contains("继承"));
    assert_chinese("permission behavior", permission_preset_behavior_zh(PermissionPreset::FullAccess));
}

#[test]
fn extension_slots_about_and_chinese_copy_are_complete() {
    assert_eq!(BUILTIN_SLOTS.len(), 6);
    let ids: Vec<&str> = BUILTIN_SLOTS.iter().map(|slot| slot.id).collect();
    assert_eq!(
        ids,
        vec![
            slots::COMPUTER_USE,
            slots::MCP_SERVERS,
            slots::SKILL_MCP,
            slots::PLUGINS,
            slots::WORKFLOW_DEFAULTS,
            slots::HOOKS_EXTENSIONS
        ]
    );
    assert_eq!(slot_section(slots::COMPUTER_USE), Some(SettingsSection::ComputerUse));
    assert_eq!(slot_section(slots::MCP_SERVERS), Some(SettingsSection::McpServers));
    assert_eq!(slot_section(slots::SKILL_MCP), Some(SettingsSection::Extensions));
    assert_eq!(slot_section(slots::PLUGINS), Some(SettingsSection::Extensions));
    assert_eq!(slot_section(slots::WORKFLOW_DEFAULTS), Some(SettingsSection::Config));
    assert_eq!(slot_section(slots::HOOKS_EXTENSIONS), Some(SettingsSection::Hooks));
    assert!(builtin_slot(slots::COMPUTER_USE).is_some());
    assert!(builtin_slot("unknown.slot").is_none());
    for slot in BUILTIN_SLOTS {
        assert_chinese("slot title", slot.title);
        assert_chinese("slot description", slot.description);
        assert!(!slot.icon.name().is_empty());
    }

    let page = SettingsPage::new(memory_service());
    let index = page.search_index();
    for slot_id in [slots::COMPUTER_USE, slots::SKILL_MCP] {
        assert!(index.iter().any(|item| item.id == slot_id), "missing slot search item {slot_id}");
    }
    assert!(!index.iter().any(|item| item.id == slots::MCP_SERVERS));
    assert!(
        !index.iter().any(|item| item.id == slots::PLUGINS),
        "plugin placeholder removed from the skills & plugins page"
    );
    assert!(index.iter().any(|item| item.id == "workflow.defaults"));
    for item in &index {
        assert!(!item.title.trim().is_empty());
        assert_chinese("search title", &item.title);
        assert_chinese("search description", &item.description);
        assert!(!item.keywords.is_empty());
    }

    let about = SettingsAboutInfo::default();
    assert_eq!(about.app_name, "Just Agent");
    assert!(!about.version.is_empty());
    assert_chinese("about build", &about.build);
    assert_chinese("about license", &about.license);
    assert_chinese("about license context", "许可证：Apache-2.0");
    for section in SettingsSection::ALL {
        assert_chinese("section label", section.label_zh());
        assert_chinese("section description", section.description_zh());
        assert!(!section.id().is_empty());
        assert!(!section.icon().name().is_empty());
    }
    for startup in StartupBehavior::ALL {
        assert_chinese("startup label", startup.label_zh());
        assert_chinese("startup description", startup.description_zh());
    }
    for density in Density::ALL {
        assert_chinese("density label", density.label_zh());
        assert_chinese("density description", density.description_zh());
    }
    for mode in AppearanceMode::ALL {
        assert_chinese("appearance mode", mode.label_zh());
    }
    for size in FontSize::ALL {
        assert_chinese("font size", size.label_zh());
    }
    for kind in CredentialChoice::ALL {
        assert_chinese("credential choice", kind.label_zh());
    }
    for preset in [PermissionPreset::ReadOnly, PermissionPreset::WorkspaceWrite, PermissionPreset::FullAccess]
    {
        assert_chinese("permission behavior", permission_preset_behavior_zh(preset));
    }
    for action in [
        ConfirmAction::DeleteProvider { id: "p".into(), name: "Acme".into() },
        ConfirmAction::DeleteModel { id: "m".into(), name: "Acme Chat".into() },
        ConfirmAction::DeletePrompt { id: "s".into(), name: "团队规则".into() },
        ConfirmAction::SelectFullAccess,
        ConfirmAction::DeleteArchivedConversation { id: "c".into(), title: "旧对话".into() },
    ] {
        assert_chinese("confirm title", action.title_zh());
        assert_chinese("confirm description", &action.description_zh());
        assert_chinese("confirm label", action.confirm_label_zh());
    }

    // 草稿类型无明文 API key 字段；只含引用名。
    let provider_draft = ProviderDraft::default();
    let provider_debug = format!("{provider_draft:?}");
    assert!(!provider_debug.to_lowercase().contains("api_key"));
    let _ = ModelDraft::new();
    let _ = PromptDraft::new();
    let prefs = GeneralPreferences { language: Language::SimplifiedChinese, ..Default::default() };
    assert_chinese("language label", prefs.language.label_zh());
    let _: SettingsUiPreferences = SettingsUiPreferences::new();
    assert_chinese("default permission description", PermissionPreset::default().description_zh());
}
#[test]
fn appearance_mode_applies_resolved_theme_and_system_theme_push() {
    let mut page = SettingsPage::new(memory_service());
    assert_eq!(page.theme_mode(), ThemeMode::Dark);
    assert_eq!(page.system_theme(), ThemeMode::Dark);

    // 无持久化回调时仍更新页面主题，但不要提示“已保存偏好设置”。
    page.set_appearance_mode(AppearanceMode::Light).unwrap();
    assert_eq!(page.preferences().appearance.mode, AppearanceMode::Light);
    assert_eq!(page.theme_mode(), ThemeMode::Light);
    assert!(page.toast().is_none(), "no persistence callback must not claim preferences were saved");

    page.set_appearance_mode(AppearanceMode::Dark).unwrap();
    assert_eq!(page.theme_mode(), ThemeMode::Dark);

    // 跟随系统：使用当前系统主题；宿主推送后立即更新。
    page.set_appearance_mode(AppearanceMode::FollowSystem).unwrap();
    assert_eq!(page.theme_mode(), ThemeMode::Dark);
    assert_eq!(page.update_system_theme(ThemeMode::Light), ThemeMode::Light);
    assert_eq!(page.theme_mode(), ThemeMode::Light);
    assert_eq!(page.system_theme(), ThemeMode::Light);

    // 显式浅/深不随系统主题变化。
    page.set_appearance_mode(AppearanceMode::Light).unwrap();
    assert_eq!(page.update_system_theme(ThemeMode::Dark), ThemeMode::Light);
    assert_eq!(page.theme_mode(), ThemeMode::Light);
    page.set_appearance_mode(AppearanceMode::Dark).unwrap();
    assert_eq!(page.update_system_theme(ThemeMode::Light), ThemeMode::Dark);
    assert_eq!(page.theme_mode(), ThemeMode::Dark);

    // 构造器：跟随系统偏好 + 宿主系统主题 Light -> 实际主题 Light。
    let follow_prefs = SettingsUiPreferences {
        appearance: just_settings_ui::AppearancePreferences {
            mode: AppearanceMode::FollowSystem,
            ..Default::default()
        },
        ..Default::default()
    };
    let follow_page = SettingsPage::new(memory_service())
        .with_preferences(follow_prefs.clone())
        .with_system_theme(ThemeMode::Light);
    assert_eq!(follow_page.theme_mode(), ThemeMode::Light);
    assert_eq!(follow_page.preferences().appearance.mode, AppearanceMode::FollowSystem);
    assert_eq!(
        follow_page.preferences().appearance.mode.resolve(follow_page.system_theme()),
        ThemeMode::Light
    );

    // 偏好回调成功才提示已保存，且主题同步更新。
    let callback_page = SettingsPage::new(memory_service()).with_on_preferences_changed(Arc::new(|_| Ok(())));
    let mut callback_page = callback_page;
    callback_page.set_appearance_mode(AppearanceMode::Light).unwrap();
    assert_eq!(callback_page.theme_mode(), ThemeMode::Light);
    assert_eq!(callback_page.toast().map(|toast| toast.message.as_str()), Some("已保存偏好设置"));
}

#[test]
fn workspace_allowlist_selectable_ids_only_intersect_global_and_contract_type_is_reused() {
    let service = memory_service();
    let workspace = service.store().create_workspace("D:/work/demo", "演示工作区", true).expect("workspace");
    let mut page = SettingsPage::new(service.clone());
    let provider = add_provider(&mut page, "Acme", "https://api.example.com/v1");
    let model_a = add_model(&mut page, &provider.id, "Acme A", "acme-a");
    let model_b = add_model(&mut page, &provider.id, "Acme B", "acme-b");
    // 直接使用 just-contracts::Workspace，不复制业务类型。
    let workspaces: &[just_contracts::Workspace] = page.workspaces();
    assert_eq!(workspaces[0].id, workspace.id);
    assert_eq!(workspaces[0].display_name, "演示工作区");

    // 工作区自定义中包含 A/B；随后全局收窄到仅 B，工作区可勾选集合必须只返回 B（不能把仅 current 的 A 追加回来）。
    page.set_workspace_allowlist_custom(&workspace.id).unwrap();
    assert_eq!(page.workspace_allowlist(&workspace.id).map(|ids| ids.len()), Some(2));
    page.set_global_allowlist_mode(true).unwrap();
    page.toggle_global_allowed_model(&model_a.id).unwrap();
    assert_eq!(page.global_allowlist(), Some(&[model_b.id.clone()][..]));
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id), vec![model_b.id.clone()]);
    page.set_workspace_allowlist_inherit(&workspace.id).unwrap();
    assert_eq!(page.workspace_selectable_model_ids(&workspace.id), vec![model_b.id.clone()]);
    assert_eq!(page.workspace_allowlist(&workspace.id), None);
    // 保持 model_a 变量用于证明之前确实存在并被收窄。
    assert_ne!(model_a.id, model_b.id);
}

#[test]
fn motion_epoch_advances_only_for_section_search_panel_and_highlight_jumps() {
    let mut page = SettingsPage::new(memory_service());
    let initial = page.motion_epoch();
    page.set_active_section(SettingsSection::ModelsProviders);
    assert_eq!(page.motion_epoch(), initial + 1);
    let after_section = page.motion_epoch();
    page.set_active_section(SettingsSection::ModelsProviders);
    assert_eq!(page.motion_epoch(), after_section, "same section must not replay");

    page.set_search_query("模型");
    assert!(page.motion_epoch() > after_section, "entering search panel should replay");
    let after_search_entry = page.motion_epoch();
    page.set_search_query("模型提供商");
    assert_eq!(page.motion_epoch(), after_search_entry, "typing must not replay");

    page.navigate_to_anchor(SettingsSection::ModelsProviders, "models.default-model");
    let after_anchor = page.motion_epoch();
    assert!(after_anchor > after_search_entry);
    assert_eq!(page.highlighted_anchor(), Some("models.default-model"));
    page.navigate_to_anchor(SettingsSection::ModelsProviders, "models.default-model");
    assert!(page.motion_epoch() > after_anchor, "re-clicking same anchor must replay highlight");

    page.set_search_query("模型");
    let after_reentry = page.motion_epoch();
    page.clear_search();
    assert!(page.motion_epoch() > after_reentry, "leaving search panel should replay");
    page.set_reduce_motion(true).unwrap();
    assert!(page.preferences().appearance.reduce_motion);
    page.set_reduce_motion(false).unwrap();
    assert!(!page.preferences().appearance.reduce_motion);
}

#[test]
fn navigation_sections_order_labels_and_legacy_normalization() {
    use SettingsSection::*;
    assert_eq!(SettingsSection::ALL.len(), 11);
    assert_eq!(
        SettingsSection::ALL,
        [
            General,
            Appearance,
            Config,
            Personalization,
            Environment,
            ComputerUse,
            ArchivedConversations,
            Notifications,
            Extensions,
            Hooks,
            About,
        ]
    );
    let labels: Vec<&str> = SettingsSection::ALL.iter().map(|section| section.label_zh()).collect();
    for required in [
        "常规",
        "外观",
        "配置",
        "个性化",
        "环境",
        "电脑操控",
        "已归档对话",
        "通知",
        "技能与插件",
        "钩子与扩展",
        "关于",
    ] {
        assert!(labels.contains(&required), "missing nav label: {required}");
    }
    for (index, section) in SettingsSection::ALL.iter().enumerate() {
        assert_eq!(section.index(), index, "section order index mismatch for {}", section.label_zh());
        assert!(!section.is_legacy_hidden());
        assert_eq!(section.normalized(), *section);
    }
    for legacy in [ModelsProviders, PromptPresets, Permissions, WorkflowDefaults] {
        assert!(legacy.is_legacy_hidden());
        assert_eq!(legacy.normalized(), Config);
        assert!(legacy.legacy_config_subpage().is_some());
    }
    assert_eq!(Other.normalized(), Extensions);
    assert!(McpServers.is_legacy_hidden());
    assert_eq!(McpServers.normalized(), Extensions);
    assert!(!SettingsSection::ALL.contains(&McpServers));
    assert_eq!(Other.legacy_config_subpage(), None);
    assert!(!SettingsSection::ALL.contains(&ModelsProviders));
    assert!(!SettingsSection::ALL.contains(&Other));
    // Git 集成 / 工作树 / 浏览器使用入口暂时隐藏：旧值归一到「常规」，不再出现在导航。
    for hidden in [Git, Worktrees, BrowserUse] {
        assert!(hidden.is_legacy_hidden());
        assert_eq!(hidden.normalized(), General);
        assert!(!SettingsSection::ALL.contains(&hidden));
    }

    let callbacks = Arc::new(Mutex::new(Vec::<SettingsSection>::new()));
    let captured = callbacks.clone();
    let mut page = SettingsPage::new(memory_service()).with_on_section_changed(Arc::new(move |section| {
        captured.lock().unwrap().push(section);
    }));
    assert_eq!(page.active_section(), General);
    assert_eq!(page.config_subpage(), ConfigSubpage::ModelsProviders);

    page.set_active_section(ModelsProviders);
    assert_eq!(page.active_section(), Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::ModelsProviders);
    page.set_active_section(PromptPresets);
    assert_eq!(page.active_section(), Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::AgentPresets);
    page.set_active_section(Permissions);
    assert_eq!(page.config_subpage(), ConfigSubpage::Permissions);
    page.set_active_section(WorkflowDefaults);
    assert_eq!(page.config_subpage(), ConfigSubpage::WorkflowDefaults);
    page.set_active_section(Other);
    assert_eq!(page.active_section(), Extensions);
    // 配置标签切换：不改变分类、不再触发分类回调；从其它分类切子页会进入配置。
    page.set_active_section(Config);
    page.set_config_subpage(ConfigSubpage::Permissions);
    assert_eq!(page.active_section(), Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::Permissions);
    page.set_config_subpage(ConfigSubpage::Permissions);
    assert_eq!(page.config_subpage(), ConfigSubpage::Permissions);
    page.set_active_section(About);
    page.set_config_subpage(ConfigSubpage::AgentPresets);
    assert_eq!(page.active_section(), Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::AgentPresets);
    assert_eq!(
        callbacks.lock().unwrap().as_slice(),
        &[Config, Extensions, Config, About, Config],
        "legacy variants mapping to the same Config must not spam section callbacks"
    );
}

#[test]
fn search_covers_new_sections_fields_and_config_subpage_navigation() {
    let mut page = SettingsPage::new(memory_service());
    let index = page.search_index();
    for section in SettingsSection::ALL {
        assert!(
            index.iter().any(|item| item.section == section),
            "no search item for section {}",
            section.label_zh()
        );
    }
    for item in &index {
        if item.section == SettingsSection::Config {
            assert!(item.config_subpage.is_some(), "config item {} missing subpage", item.id);
        } else {
            assert!(item.config_subpage.is_none(), "non-config item {} has subpage", item.id);
        }
    }
    for (query, expected_id) in [
        ("发送行为", "general.default-send-mode"),
        ("默认 Agent 预设", "general.default-prompt"),
        ("时间线", "appearance.timeline-default-expanded"),
        ("个性签名", "personalization.signature"),
        ("智能列表", "personalization.smart-list"),
        ("推理滑条", "personalization.reasoning-slider"),
        ("MCP", "settings.slot.skill-mcp"),
        ("已归档", "archived.conversations"),
        ("音量", "notifications.volume"),
        ("提醒时机", "notifications.timing"),
        ("技能", "extensions.overview"),
        ("发现技能", "skills.discover"),
        ("全局启用", "skills.global"),
        ("项目作用域", "skills.project"),
        ("分组管理", "skills.groups"),
        ("测试连接", "mcp.connection"),
        ("Enter", "personalization.enter-for-newline"),
        ("Hooks", "hooks.list"),
        ("信任", "hooks.trust"),
        ("pwsh7", "environment.pwsh7-path"),
        ("工具链", "environment.toolchain"),
        ("TS 扩展", "extensions.list"),
    ] {
        page.set_search_query(query);
        let results = page.search_results();
        assert!(
            results.iter().any(|result| result.item.id == expected_id),
            "query {query} did not find {expected_id}: {:?}",
            results.iter().map(|result| result.item.id.clone()).collect::<Vec<_>>()
        );
    }
    for (query, hidden_id) in
        [("Git", "git.integration"), ("工作树", "worktrees.management"), ("浏览器", "browser-use.settings")]
    {
        page.set_search_query(query);
        assert!(
            !page.search_results().iter().any(|result| result.item.id == hidden_id),
            "hidden section entry {hidden_id} should not be searchable"
        );
    }
    page.set_search_query("全局默认模型");
    let target = page
        .search_results()
        .into_iter()
        .find(|result| result.item.id == "models.default-model")
        .expect("models.default-model result");
    assert_eq!(target.item.section, SettingsSection::Config);
    assert_eq!(target.item.config_subpage, Some(ConfigSubpage::DefaultModels));
    page.navigate_to_search_result(&target);
    assert_eq!(page.active_section(), SettingsSection::Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::DefaultModels);
    assert_eq!(page.highlighted_anchor(), Some("models.default-model"));
    assert!(page.motion_epoch() > 0);

    // 配置子页直达：锚点前缀决定子页。
    page.navigate_to_anchor(SettingsSection::Config, "prompts.defaults");
    assert_eq!(page.config_subpage(), ConfigSubpage::AgentPresets);
    page.navigate_to_anchor(SettingsSection::Config, "permissions.read-only");
    assert_eq!(page.config_subpage(), ConfigSubpage::Permissions);
    page.navigate_to_anchor(SettingsSection::Config, "workflow.defaults");
    assert_eq!(page.config_subpage(), ConfigSubpage::WorkflowDefaults);
    page.navigate_to_anchor(SettingsSection::Config, "models.providers");
    assert_eq!(page.config_subpage(), ConfigSubpage::ModelsProviders);

    // 原「提示词」关键词仍可搜到 Agent 预设相关项。
    page.set_search_query("提示词");
    let preset_results = page.search_results();
    assert!(
        preset_results
            .iter()
            .any(|result| result.item.id == "prompts.list" && result.item.section == SettingsSection::Config)
    );
    assert!(preset_results.iter().any(|result| result.item.id == "general.default-prompt"));
}

#[test]
fn preferences_defaults_roundtrip_and_new_setters() {
    let defaults = SettingsUiPreferences::default();
    assert_eq!(SendModeUi::default(), SendModeUi::Steer);
    assert_eq!(SendModeUi::ALL, [SendModeUi::Steer, SendModeUi::Queue]);
    assert_eq!(defaults.general.default_send_mode, SendModeUi::Steer, "用户确认默认发送行为为引导");
    assert!(defaults.appearance.timeline_default_expanded, "时间线默认展开");
    let personalization = &defaults.personalization;
    assert_eq!(personalization.signature, "");
    assert!(personalization.enter_for_newline, "默认 Enter 换行 / Shift+Enter 发送");
    assert!(personalization.smart_list_continuation);
    assert!(personalization.fullscreen_composer);
    assert!(personalization.prompt_polish);
    assert!(personalization.smooth_streaming);
    assert!(personalization.codex_reasoning_slider);
    assert!(personalization.model_group_favorites);
    assert_eq!(personalization, &PersonalizationPreferences::default());

    let notifications = &defaults.notifications;
    assert_eq!(notifications, &NotificationUiPreferences::default());
    assert!(notifications.completed.enabled);
    assert_eq!(notifications.completed.sound, NotificationSound::Alert);
    assert!(notifications.failed.enabled);
    assert_eq!(notifications.failed.sound, NotificationSound::Fault);
    assert!(notifications.permission_approval.enabled);
    assert_eq!(notifications.permission_approval.sound, NotificationSound::Bell);
    assert!(notifications.waiting_for_input.enabled);
    assert_eq!(notifications.waiting_for_input.sound, NotificationSound::Bell);
    assert_eq!(notifications.volume, 100.0);
    assert_eq!(notifications.volume, NOTIFICATION_VOLUME_MAX);
    assert!(notifications.system_notifications);
    assert!(notifications.taskbar_badge);
    assert!(notifications.flash_taskbar);
    assert_eq!(notifications.timing, NotificationTiming::Always);
    for kind in NotificationEventKind::ALL {
        assert!(notifications.event(kind).enabled);
        assert_chinese("event label", kind.label_zh());
        assert_chinese("event description", kind.description_zh());
        assert!(!kind.key().is_empty());
    }
    for sound in NotificationSound::ALL {
        assert_chinese("sound label", sound.label_zh());
        assert!(!sound.key().is_empty());
    }
    assert_eq!(
        NotificationSound::ALL.iter().map(|sound| sound.key()).collect::<Vec<_>>(),
        vec!["alert", "bell", "chime", "fault"]
    );
    for timing in NotificationTiming::ALL {
        assert_chinese("timing label", timing.label_zh());
        assert_chinese("timing description", timing.description_zh());
        assert!(!timing.key().is_empty());
    }
    for subpage in ConfigSubpage::ALL {
        assert_chinese("config subpage label", subpage.label_zh());
        assert!(!subpage.id().is_empty());
        assert!(!subpage.icon().name().is_empty());
    }

    // serde JSON 往返。
    let json = serde_json::to_string(&defaults).expect("serialize preferences");
    let back: SettingsUiPreferences = serde_json::from_str(&json).expect("deserialize preferences");
    assert_eq!(back, defaults, "preferences JSON roundtrip must preserve all fields");
    // 旧 JSON（缺少新增字段）回落到默认值。
    let legacy: SettingsUiPreferences = serde_json::from_str(
        r#"{"general":{"language":"simplified_chinese","startup":"restore_last_session","density":"comfortable"},"appearance":{"mode":"dark","font_size":"medium","reduce_motion":false}}"#,
    )
    .expect("legacy JSON deserializes");
    assert_eq!(legacy, defaults);

    let seen = Arc::new(Mutex::new(Vec::<SettingsUiPreferences>::new()));
    let captured = seen.clone();
    let mut page = SettingsPage::new(memory_service()).with_on_preferences_changed(Arc::new(move |next| {
        captured.lock().unwrap().push(next.clone());
        Ok(())
    }));
    page.set_default_send_mode(SendModeUi::Queue).unwrap();
    page.set_timeline_default_expanded(false).unwrap();
    page.set_enter_for_newline(false).unwrap();
    page.set_smart_list_continuation(false).unwrap();
    page.set_fullscreen_composer(false).unwrap();
    page.set_prompt_polish(false).unwrap();
    page.set_smooth_streaming(false).unwrap();
    page.set_codex_reasoning_slider(false).unwrap();
    page.set_model_group_favorites(false).unwrap();
    let current = page.preferences();
    assert_eq!(current.general.default_send_mode, SendModeUi::Queue);
    assert!(!current.appearance.timeline_default_expanded);
    assert!(!current.personalization.enter_for_newline);
    assert!(!current.personalization.smart_list_continuation);
    assert!(!current.personalization.fullscreen_composer);
    assert!(!current.personalization.prompt_polish);
    assert!(!current.personalization.smooth_streaming);
    assert!(!current.personalization.codex_reasoning_slider);
    assert!(!current.personalization.model_group_favorites);
    assert_eq!(seen.lock().unwrap().len(), 9);
    let last = seen.lock().unwrap().last().cloned().expect("callback captured");
    assert_eq!(last.general.default_send_mode, SendModeUi::Queue, "callback must carry new fields");
    assert!(!last.personalization.model_group_favorites);
    // 往返：把当前偏好交给新页面，状态一致。
    let round = current.clone();
    let mut another = SettingsPage::new(memory_service()).with_preferences(round.clone());
    assert_eq!(another.preferences(), &round);
    another.set_personalization(round.personalization.clone()).unwrap();
    assert_eq!(another.preferences().personalization, round.personalization);
}

#[test]
fn personalization_signature_save_callbacks_and_normalization() {
    let prefs_seen = Arc::new(Mutex::new(Vec::<SettingsUiPreferences>::new()));
    let captured = prefs_seen.clone();
    let mut page = SettingsPage::new(memory_service()).with_on_preferences_changed(Arc::new(move |next| {
        captured.lock().unwrap().push(next.clone());
        Ok(())
    }));
    assert_eq!(page.signature_draft(), "");
    page.set_signature_draft("  第一行\n第二行  ");
    assert_eq!(page.signature_draft(), "  第一行\n第二行  ");
    page.save_signature().unwrap();
    assert_eq!(page.preferences().personalization.signature, "第一行第二行");
    assert_eq!(page.signature_draft(), "第一行第二行");
    assert_eq!(page.toast().map(|toast| toast.message.as_str()), Some("已保存个性签名"));
    assert_eq!(prefs_seen.lock().unwrap().len(), 1);
    assert_eq!(prefs_seen.lock().unwrap()[0].personalization.signature, "第一行第二行");

    let long = "签".repeat(SIGNATURE_MAX_CHARS + 20);
    page.set_signature(long).unwrap();
    assert_eq!(page.preferences().personalization.signature.chars().count(), SIGNATURE_MAX_CHARS);
    assert_eq!(prefs_seen.lock().unwrap().len(), 2);

    // 专用签名回调优先：被调用，且不再重复调用偏好回调。
    let sig_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sig_captured = sig_seen.clone();
    let prefs_calls = Arc::new(Mutex::new(0usize));
    let prefs_calls_captured = prefs_calls.clone();
    let mut dedicated = SettingsPage::new(memory_service())
        .with_on_preferences_changed(Arc::new(move |_| {
            *prefs_calls_captured.lock().unwrap() += 1;
            Ok(())
        }))
        .with_on_signature_changed(Arc::new(move |signature| {
            sig_captured.lock().unwrap().push(signature.to_owned());
            Ok(())
        }));
    dedicated.set_signature("  小助手  ").unwrap();
    assert_eq!(sig_seen.lock().unwrap().as_slice(), &["小助手".to_owned()]);
    assert_eq!(*prefs_calls.lock().unwrap(), 0);
    assert_eq!(dedicated.preferences().personalization.signature, "小助手");

    // 失败时保留旧值与草稿，并内联报错。
    let mut failing = SettingsPage::new(memory_service())
        .with_on_signature_changed(Arc::new(|_| Err(ServiceError::unavailable("签名保存失败"))));
    failing.set_signature_draft("新签名");
    let err = failing.save_signature().unwrap_err();
    assert!(err.message().contains("签名保存失败"));
    assert_eq!(failing.preferences().personalization.signature, "");
    assert_eq!(failing.signature_draft(), "新签名");
    assert_eq!(failing.section_error(), Some("签名保存失败"));

    // 无任何回调时只更新页内状态，不声称已保存。
    let mut local = SettingsPage::new(memory_service());
    local.set_signature("本地签名").unwrap();
    assert_eq!(local.preferences().personalization.signature, "本地签名");
    assert!(local.toast().is_none());
}

#[test]
fn notifications_four_events_volume_sound_preview_and_clamp() {
    let previews = Arc::new(Mutex::new(Vec::<(NotificationEventKind, NotificationSound, f32)>::new()));
    let captured = previews.clone();
    let seen = Arc::new(Mutex::new(0usize));
    let seen_captured = seen.clone();
    let mut page = SettingsPage::new(memory_service())
        .with_on_preferences_changed(Arc::new(move |_| {
            *seen_captured.lock().unwrap() += 1;
            Ok(())
        }))
        .with_on_preview_sound(Arc::new(move |event, sound, volume| {
            captured.lock().unwrap().push((event, sound, volume));
        }));
    assert_eq!(page.preferences().notifications.volume, 100.0);
    for kind in NotificationEventKind::ALL {
        page.preview_notification_sound(kind).unwrap();
    }
    assert_eq!(
        previews.lock().unwrap().as_slice(),
        &[
            (NotificationEventKind::Completed, NotificationSound::Alert, 100.0),
            (NotificationEventKind::Failed, NotificationSound::Fault, 100.0),
            (NotificationEventKind::PermissionApproval, NotificationSound::Bell, 100.0),
            (NotificationEventKind::WaitingForInput, NotificationSound::Bell, 100.0),
        ]
    );
    // 改音效与音量后试听参数随之变化。
    page.set_notification_sound(NotificationEventKind::Completed, NotificationSound::Chime).unwrap();
    page.set_notification_volume(65.5).unwrap();
    page.preview_notification_sound(NotificationEventKind::Completed).unwrap();
    assert_eq!(
        previews.lock().unwrap().last().copied(),
        Some((NotificationEventKind::Completed, NotificationSound::Chime, 65.5))
    );
    // 音量夹取与步进。
    page.set_notification_volume(150.0).unwrap();
    assert_eq!(page.preferences().notifications.volume, 100.0);
    page.set_notification_volume(-5.0).unwrap();
    assert_eq!(page.preferences().notifications.volume, 0.0);
    page.set_notification_volume(f32::NAN).unwrap();
    assert_eq!(page.preferences().notifications.volume, 0.0);
    page.set_notification_volume(100.0).unwrap();
    page.adjust_notification_volume(-NOTIFICATION_VOLUME_STEP).unwrap();
    assert_eq!(page.preferences().notifications.volume, 90.0);
    for _ in 0..20 {
        page.adjust_notification_volume(-NOTIFICATION_VOLUME_STEP).unwrap();
    }
    assert_eq!(page.preferences().notifications.volume, 0.0);
    page.adjust_notification_volume(NOTIFICATION_VOLUME_STEP * 0.5).unwrap();
    assert_eq!(page.preferences().notifications.volume, 5.0);

    page.set_notification_enabled(NotificationEventKind::Failed, false).unwrap();
    assert!(!page.preferences().notifications.failed.enabled);
    page.set_notification_sound(NotificationEventKind::Failed, NotificationSound::Alert).unwrap();
    assert_eq!(page.preferences().notifications.failed.sound, NotificationSound::Alert);
    page.set_notification_system_notifications(false).unwrap();
    page.set_notification_taskbar_badge(false).unwrap();
    page.set_notification_flash(false).unwrap();
    page.set_notification_timing(NotificationTiming::BackgroundOnly).unwrap();
    let n = &page.preferences().notifications;
    assert!(!n.system_notifications);
    assert!(!n.taskbar_badge);
    assert!(!n.flash_taskbar);
    assert_eq!(n.timing, NotificationTiming::BackgroundOnly);
    assert!(n.completed.enabled, "四事件开关相互独立");
    assert_eq!(n.completed.sound, NotificationSound::Chime);
    assert_eq!(n.waiting_for_input.sound, NotificationSound::Bell);
    assert!(*seen.lock().unwrap() > 0);

    let next = NotificationUiPreferences {
        volume: 250.0,
        timing: NotificationTiming::OtherAppsOnly,
        ..Default::default()
    };
    page.set_notifications(next).unwrap();
    assert_eq!(page.preferences().notifications.volume, 100.0);
    assert_eq!(page.preferences().notifications.timing, NotificationTiming::OtherAppsOnly);

    // 未注入试听回调：返回中文内联错误，不 panic、不假装播放。
    let mut silent = SettingsPage::new(memory_service());
    let err = silent.preview_notification_sound(NotificationEventKind::Completed).unwrap_err();
    assert!(err.message().contains("试听"));
    assert!(silent.section_error().unwrap_or("").contains("试听"));
}

#[test]
fn archived_conversations_actions_confirmation_and_empty_state() {
    let actions = Arc::new(Mutex::new(Vec::<(ArchivedConversationAction, String)>::new()));
    let captured = actions.clone();
    let items = vec![
        ArchivedConversationItem::new("conv-1", "旧对话一")
            .with_workspace_name("演示工作区")
            .with_archived_at_label("昨天")
            .with_status_label("已归档"),
        ArchivedConversationItem::new("conv-2", "旧对话二"),
    ];
    let mut page = SettingsPage::new(memory_service())
        .with_archived_conversations(items.clone())
        .with_on_archived_action(Arc::new(move |action, item| {
            captured.lock().unwrap().push((action, item.id.clone()));
            Ok(())
        }));
    assert_eq!(page.archived_conversations(), items.as_slice());
    page.request_archived_action(ArchivedConversationAction::Open, "conv-1").unwrap();
    page.request_archived_action(ArchivedConversationAction::Unarchive, "conv-2").unwrap();
    assert_eq!(
        actions.lock().unwrap().as_slice(),
        &[
            (ArchivedConversationAction::Open, "conv-1".to_owned()),
            (ArchivedConversationAction::Unarchive, "conv-2".to_owned()),
        ]
    );
    assert!(page.toast().unwrap().message.contains("取消归档"));

    // 删除必须二次确认：确认前不回调宿主。
    page.request_archived_action(ArchivedConversationAction::Delete, "conv-1").unwrap();
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::DeleteArchivedConversation { .. })));
    assert_eq!(actions.lock().unwrap().len(), 2);
    page.cancel_confirmation();
    assert!(page.pending_confirmation().is_none());
    assert_eq!(actions.lock().unwrap().len(), 2);
    page.request_archived_action(ArchivedConversationAction::Delete, "conv-1").unwrap();
    page.confirm_pending().unwrap();
    assert_eq!(actions.lock().unwrap().len(), 3);
    assert_eq!(actions.lock().unwrap().last().unwrap().0, ArchivedConversationAction::Delete);
    assert!(page.pending_confirmation().is_none());
    assert!(page.toast().unwrap().message.contains("已删除已归档对话"));

    let err = page.request_archived_action(ArchivedConversationAction::Open, "missing").unwrap_err();
    assert!(err.message().contains("找不到"));
    page.set_archived_conversations(vec![]);
    assert!(page.archived_conversations().is_empty());

    // 无回调：返回错误、不弹确认框、不 panic。
    let mut orphan = SettingsPage::new(memory_service())
        .with_archived_conversations(vec![ArchivedConversationItem::new("c", "孤立对话")]);
    let err = orphan.request_archived_action(ArchivedConversationAction::Unarchive, "c").unwrap_err();
    assert!(err.message().contains("尚未接入"));
    assert!(orphan.pending_confirmation().is_none());

    // 宿主删除失败：保留确认框并显示内联错误（可重试）。
    let mut failing = SettingsPage::new(memory_service())
        .with_archived_conversations(vec![ArchivedConversationItem::new("c", "失败对话")])
        .with_on_archived_action(Arc::new(|_, _| Err(ServiceError::unavailable("宿主删除失败"))));
    failing.request_archived_action(ArchivedConversationAction::Delete, "c").unwrap();
    let err = failing.confirm_pending().unwrap_err();
    assert!(err.message().contains("宿主删除失败"));
    assert!(failing.pending_confirmation().is_some());
    assert_eq!(failing.form_error(), Some("宿主删除失败"));

    let mut fresh = SettingsPage::new(memory_service());
    assert!(fresh.archived_conversations().is_empty());
    assert!(fresh.request_archived_action(ArchivedConversationAction::Open, "x").is_err());
}

#[test]
fn archived_select_all_toggles_and_batch_delete_confirms() {
    let actions = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured = actions.clone();
    let items = vec![
        ArchivedConversationItem::new("conv-1", "旧对话一"),
        ArchivedConversationItem::new("conv-2", "旧对话二"),
        ArchivedConversationItem::new("conv-3", "旧对话三"),
    ];
    let mut page = SettingsPage::new(memory_service())
        .with_archived_conversations(items.clone())
        .with_on_archived_action(Arc::new(move |action, item| {
            assert_eq!(action, ArchivedConversationAction::Delete);
            captured.lock().unwrap().push(item.id.clone());
            Ok(())
        }));
    assert_eq!(page.archived_selected_count(), 0);
    assert!(!page.all_archived_selected());
    assert!(page.request_delete_selected_archived().is_err());

    page.set_all_archived_selected(true);
    assert_eq!(page.archived_selected_count(), 3);
    assert!(page.all_archived_selected());
    page.set_all_archived_selected(false);
    assert_eq!(page.archived_selected_count(), 0);

    page.toggle_archived_selected("conv-1");
    assert_eq!(page.archived_selected_count(), 1);
    page.request_delete_selected_archived().unwrap();
    assert!(matches!(page.pending_confirmation(), Some(ConfirmAction::DeleteArchivedConversations { .. })));
    page.confirm_pending().unwrap();
    assert_eq!(actions.lock().unwrap().as_slice(), &["conv-1".to_string()]);
    assert_eq!(page.archived_conversations().len(), 2);
    assert_eq!(page.archived_selected_count(), 0);

    page.set_all_archived_selected(true);
    page.request_delete_selected_archived().unwrap();
    page.confirm_pending().unwrap();
    assert_eq!(
        actions.lock().unwrap().as_slice(),
        &["conv-1".to_string(), "conv-2".to_string(), "conv-3".to_string()]
    );
    assert!(page.archived_conversations().is_empty());
    assert_eq!(page.archived_selected_count(), 0);

    // 列表刷新时移除已不存在的勾选项。
    page.set_archived_conversations(items);
    page.set_all_archived_selected(true);
    page.set_archived_conversations(vec![
        ArchivedConversationItem::new("conv-2", "保留"),
        ArchivedConversationItem::new("conv-4", "新增"),
    ]);
    assert_eq!(page.archived_selected_count(), 1);
    assert!(!page.all_archived_selected());
}

#[test]
fn extension_slot_binding_places_views_in_new_sections() {
    assert_eq!(extension_effective_section(slots::SKILL_MCP, None), SettingsSection::Extensions);
    assert_eq!(
        extension_effective_section(slots::SKILL_MCP, Some(SettingsSection::McpServers)),
        SettingsSection::Extensions,
        "legacy MCP binding is merged into Extensions"
    );
    assert_eq!(extension_effective_section(slots::COMPUTER_USE, None), SettingsSection::ComputerUse);
    assert_eq!(extension_effective_section(slots::MCP_SERVERS, None), SettingsSection::Extensions);
    assert_eq!(extension_effective_section(slots::PLUGINS, None), SettingsSection::Extensions);
    assert_eq!(extension_effective_section("custom.plugin", None), SettingsSection::Extensions);
    assert_eq!(
        extension_effective_section("custom.plugin", Some(SettingsSection::McpServers)),
        SettingsSection::Extensions
    );
    assert_eq!(builtin_slot(slots::COMPUTER_USE).unwrap().section, SettingsSection::ComputerUse);
    assert_eq!(builtin_slot(slots::MCP_SERVERS).unwrap().section, SettingsSection::McpServers);
    assert_eq!(builtin_slot(slots::SKILL_MCP).unwrap().section, SettingsSection::Extensions);
    assert_eq!(builtin_slot(slots::PLUGINS).unwrap().section, SettingsSection::Extensions);
    assert_eq!(builtin_slot(slots::WORKFLOW_DEFAULTS).unwrap().section, SettingsSection::Config);
    assert_eq!(builtin_slot(slots::HOOKS_EXTENSIONS).unwrap().section, SettingsSection::Hooks);
    assert_eq!(extension_effective_section(slots::HOOKS_EXTENSIONS, None), SettingsSection::Hooks);

    let mut page = SettingsPage::new(memory_service());
    let index = page.search_index();
    assert!(index.iter().all(|item| item.id != slots::MCP_SERVERS));
    let computer_slot_item =
        index.iter().find(|item| item.id == slots::COMPUTER_USE).expect("computer slot search item");
    assert_eq!(computer_slot_item.section, SettingsSection::ComputerUse);
    for section in SettingsSection::ALL {
        page.set_active_section(section);
        assert_eq!(page.active_section(), section);
    }
}

#[test]
fn unavailable_sections_are_honest_empty_states_and_environment_info_is_real() {
    let placeholder_sections = [
        SettingsSection::Git,
        SettingsSection::Environment,
        SettingsSection::Worktrees,
        SettingsSection::BrowserUse,
    ];
    for section in placeholder_sections {
        let info = unavailable_feature(section).expect("placeholder info");
        assert_eq!(info.section, section);
        assert!(info.summary.contains("尚未接入"), "summary must be honest: {}", info.summary);
        assert!(!info.title.trim().is_empty());
        assert!(!info.icon.name().is_empty());
        assert!((1..=3).contains(&info.capabilities.len()), "capabilities must be 1-3 items");
        for capability in info.capabilities {
            assert_chinese("capability", capability);
            assert!(!capability.trim().is_empty());
        }
    }
    for section in SettingsSection::ALL {
        if placeholder_sections.contains(&section) {
            continue;
        }
        assert!(
            unavailable_feature(section).is_none(),
            "section {} should have a real page or slot, not placeholder",
            section.label_zh()
        );
    }
    let env = runtime_environment_info();
    assert_eq!(env.os, std::env::consts::OS);
    assert_eq!(env.arch, std::env::consts::ARCH);
    assert_eq!(env.family, std::env::consts::FAMILY);
    assert_eq!(env.app_version, env!("CARGO_PKG_VERSION"));
    assert!(!env.os.is_empty() && !env.arch.is_empty());

    let page = SettingsPage::new(memory_service());
    let index = page.search_index();
    let item = index.iter().find(|item| item.id == "environment.overview").expect("placeholder search item");
    assert!(item.description.contains("尚未接入"), "environment.overview should declare 尚未接入");
    assert!(!item.title.trim().is_empty());
    // Git 集成 / 工作树 / 浏览器使用入口已隐藏：不再出现在搜索索引中。
    for id in ["git.integration", "worktrees.management", "browser-use.settings"] {
        assert!(
            !index.iter().any(|item| item.id == id),
            "hidden section entry {id} should not be searchable"
        );
    }
    for section in SettingsSection::ALL {
        assert_chinese("section label", section.label_zh());
        assert_chinese("section description", section.description_zh());
    }
}

#[test]
fn general_compaction_preferences_default_setters_and_search_entries() {
    let mut page = SettingsPage::new(memory_service()).with_preferences(SettingsUiPreferences::default());
    assert!(page.preferences().general.auto_compaction);
    assert_eq!(page.preferences().general.compaction_threshold, 80);
    page.set_auto_compaction(false).expect("disable auto compaction");
    page.set_compaction_threshold(5).expect("clamp low threshold");
    assert!(!page.preferences().general.auto_compaction);
    assert_eq!(page.preferences().general.compaction_threshold, 10);
    page.set_compaction_threshold(99).expect("clamp high threshold");
    assert_eq!(page.preferences().general.compaction_threshold, 95);
    let index = page.search_index();
    for id in ["general.auto-compaction", "general.compaction-threshold"] {
        let item = index.iter().find(|item| item.id == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(item.section, SettingsSection::General);
        assert_chinese("compaction search title", &item.title);
    }
}

#[test]
fn subagent_settings_defaults_setters_search_and_navigation() {
    let mut page = SettingsPage::new(memory_service());
    assert!(page.subagents_enabled());
    assert_eq!(page.subagent_default_model(), None);
    assert_eq!(page.subagent_default_thinking(), None);
    assert_eq!(page.subagents_max_depth(), 1);
    assert_eq!(page.subagents_max_concurrent(), 8);

    let provider = add_provider(&mut page, "子代理模型服务", "https://subagent.example/v1");
    let model = add_model(&mut page, &provider.id, "子代理模型", "subagent-model");
    assert_eq!(page.set_subagent_default_model(Some(&model.id)).expect("set model"), Some(model.id.clone()));
    assert_eq!(page.subagent_default_model(), Some(model.id.as_str()));
    assert!(page.toast().is_some());
    page.set_subagent_default_model(None).expect("inherit model");
    assert_eq!(page.subagent_default_model(), None);

    assert_eq!(
        page.set_subagent_default_thinking(Some("xhigh")).expect("set thinking"),
        Some("xhigh".to_owned())
    );
    assert_eq!(page.subagent_default_thinking(), Some("xhigh"));
    page.set_subagent_default_thinking(None).expect("inherit thinking");
    assert_eq!(page.subagent_default_thinking(), None);
    assert!(page.set_subagent_default_thinking(Some("ultra")).is_err());

    assert_eq!(page.set_subagents_max_depth(0).expect("disable derivation"), 0);
    assert_eq!(page.subagents_max_depth(), 0);
    assert_eq!(page.set_subagents_max_depth(3).expect("three levels"), 3);
    assert_eq!(page.subagents_max_depth(), 3);
    assert!(page.set_subagents_max_depth(4).is_err());
    assert!(page.section_error().is_some());

    assert_eq!(page.set_subagents_max_concurrent(5).expect("concurrent 5"), 5);
    assert_eq!(page.subagents_max_concurrent(), 5);
    assert_eq!(page.set_subagents_max_concurrent(32).expect("concurrent 32"), 32);
    assert!(page.set_subagents_max_concurrent(0).is_err());
    assert!(page.set_subagents_max_concurrent(33).is_err());

    assert!(!page.set_subagents_enabled(false).expect("disable subagents"));
    assert!(!page.subagents_enabled());
    assert!(page.set_subagents_enabled(true).expect("enable subagents"));
    assert!(page.subagents_enabled());

    let index = page.search_index();
    for id in [
        "subagents.enabled",
        "subagents.default-model",
        "subagents.default-thinking",
        "subagents.max-depth",
        "subagents.max-concurrency",
    ] {
        let item = index.iter().find(|item| item.id == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(item.section, SettingsSection::Config);
        assert_eq!(item.config_subpage, Some(ConfigSubpage::Subagent));
        assert_chinese("subagent search title", &item.title);
    }
    assert_eq!(ConfigSubpage::from_anchor("subagents.max-depth"), Some(ConfigSubpage::Subagent));
    page.navigate_to_anchor(SettingsSection::Config, "subagents.max-concurrency");
    assert_eq!(page.active_section(), SettingsSection::Config);
    assert_eq!(page.config_subpage(), ConfigSubpage::Subagent);
    assert_eq!(page.highlighted_anchor(), Some("subagents.max-concurrency"));
    page.set_search_query("子代理 并发");
    assert!(page.search_results().iter().any(|result| result.item.id == "subagents.max-concurrency"));
}

#[test]
fn skills_and_mcp_anchors_are_searchable_and_navigable() {
    let mut page = SettingsPage::new(memory_service());
    let index = page.search_index();
    for (id, title) in [
        ("skills.discover", "发现技能"),
        ("skills.global", "全局启用与分组"),
        ("skills.project", "项目作用域"),
        ("skills.groups", "分组管理"),
        ("mcp.connection", "连接器连接状态与工具"),
    ] {
        let item = index.iter().find(|item| item.id == id).expect("skills/mcp search item");
        assert_eq!(item.section, SettingsSection::Extensions);
        assert_eq!(item.title, title);
        assert!(!item.description.contains("尚未接入"));
        assert!(!item.description.contains("占位"));
        page.navigate_to_anchor(SettingsSection::Extensions, id);
        assert_eq!(page.active_section(), SettingsSection::Extensions);
        assert_eq!(page.highlighted_anchor(), Some(id));
    }
    // 技能与插件的搜索描述不再声称未接入 / 占位。
    let overview = index.iter().find(|item| item.id == "extensions.overview").unwrap();
    assert!(!overview.description.contains("未接入"));
    let slot = index.iter().find(|item| item.id == slots::SKILL_MCP).unwrap();
    assert!(!slot.description.contains("占位"));
}
