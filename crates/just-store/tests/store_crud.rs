#![allow(clippy::cloned_ref_to_slice_refs, clippy::bool_assert_comparison)]

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use just_contracts::*;
use just_store::*;

fn new_store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(dir.path().join("just-store-test.db")).unwrap();
    (dir, store)
}

struct TestClock {
    now: AtomicI64,
}

impl TestClock {
    fn new(ms: i64) -> Self {
        Self { now: AtomicI64::new(ms) }
    }
    fn set(&self, ms: i64) {
        self.now.store(ms, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> Timestamp {
        self.now.load(Ordering::SeqCst)
    }
}

#[test]
fn open_enables_wal_foreign_keys_busy_timeout_and_migrations() {
    let (dir, store) = new_store();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    let migrations = store.list_schema_migrations().unwrap();
    assert_eq!(migrations.len(), 10);
    assert_eq!(migrations[0].version, 1);
    assert_eq!(migrations[0].name, "initial_schema");
    assert_eq!(migrations[1].name, "seed_builtin_prompt_preset");
    assert_eq!(migrations[2].version, 3);
    assert_eq!(migrations[2].name, "workflow_persistence");
    assert_eq!(migrations[3].version, 4);
    assert_eq!(migrations[3].name, "rebrand_builtin_prompt_preset");
    assert_eq!(migrations[4].version, 5);
    assert_eq!(migrations[4].name, "session_platform_metadata");
    assert_eq!(migrations[5].version, 6);
    assert_eq!(migrations[5].name, "goal_rewind_backend");
    assert_eq!(migrations[6].version, 7);
    assert_eq!(migrations[6].name, "thinking_level_max");
    assert_eq!(migrations[7].version, 8);
    assert_eq!(migrations[7].name, "subagents");
    assert_eq!(migrations[8].version, 9);
    assert_eq!(migrations[8].name, "task_timeline");
    assert_eq!(migrations[9].version, 10);
    assert_eq!(migrations[9].name, "mcp_tool_permissions");
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert!(store.foreign_keys_enabled().unwrap());
    assert_eq!(store.busy_timeout_ms().unwrap(), BUSY_TIMEOUT_MS);

    // 重开同一个文件：migration 不重复应用。
    drop(store);
    let reopened = SqliteStore::open(dir.path().join("just-store-test.db")).unwrap();
    assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
}

#[test]
fn reopen_persists_created_entities() {
    let (dir, store) = new_store();
    let ws = store.create_workspace("D:/work/reopen", "重开", true).unwrap();
    let preset = store.create_prompt_preset("我的预设", "说明", "hi", PromptMode::Append).unwrap();
    let provider = store
        .create_provider("本地", "http://127.0.0.1:1/v1", ProviderApi::OpenAiCompletions, None, None, true)
        .unwrap();
    let cap = store.create_capability(CapabilityKind::Skill, "skill-a", "desc", "D:/s", None).unwrap();
    let path = dir.path().join("just-store-test.db");
    drop(store);

    let reopened = SqliteStore::open(path).unwrap();
    assert_eq!(reopened.get_workspace(&ws.id).unwrap(), ws);
    assert_eq!(reopened.get_prompt_preset(&preset.id).unwrap(), preset);
    assert_eq!(reopened.get_provider(&provider.id).unwrap(), provider);
    assert_eq!(reopened.get_capability(&cap.id).unwrap(), cap);
}

#[test]
fn workspace_crud_list_sort_conflict_and_not_found() {
    let clock = Arc::new(TestClock::new(1000));
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open_with_clock(dir.path().join("ws.db"), clock.clone()).unwrap();
    let a = store.create_workspace("D:/a", "Alpha", false).unwrap();
    let b = store.create_workspace("D:/b", "Beta", true).unwrap();
    let c = store.create_workspace("D:/c", "Gamma", false).unwrap();
    assert!(!a.trusted && b.trusted);
    assert!(!a.pinned && a.last_opened_at.is_none());

    clock.set(2000);
    let a2 = store.touch_workspace(&a.id).unwrap();
    assert_eq!(a2.last_opened_at, Some(2000));
    clock.set(3000);
    store.touch_workspace(&c.id).unwrap();
    store.set_workspace_pinned(&b.id, true).unwrap();
    let listed = store.list_workspaces().unwrap();
    assert_eq!(
        listed.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
        vec![b.id.as_str(), c.id.as_str(), a.id.as_str()]
    );

    let mut updated = a.clone();
    updated.display_name = "Alpha2".into();
    updated.trusted = true;
    assert_eq!(store.update_workspace(&updated).unwrap().display_name, "Alpha2");

    assert_eq!(store.create_workspace("D:/a", "Again", false).unwrap_err().code(), "conflict");
    assert_eq!(store.get_workspace("nope").unwrap_err().code(), "not_found");
    assert_eq!(store.delete_workspace("nope").unwrap_err().code(), "not_found");
    store.delete_workspace(&a.id).unwrap();
    assert_eq!(store.get_workspace(&a.id).unwrap_err().code(), "not_found");
}

#[test]
fn prompt_preset_builtin_protection_and_crud() {
    let (_, store) = new_store();
    let all = store.list_prompt_presets().unwrap();
    let builtin = all.iter().find(|p| p.id == PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert!(builtin.is_builtin);
    assert_eq!(builtin.id, "pi-default");
    assert_eq!(builtin.name, "Just 默认");
    assert_eq!(builtin.description, "使用 Just 自带的系统提示词，不做覆写。");
    assert_eq!(builtin.mode, PromptMode::Append);

    let delete_err = store.delete_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap_err();
    assert_eq!(delete_err.code(), "permission_denied");
    assert!(delete_err.message().contains("内置提示词预设不可删除"), "{delete_err}");
    let mut try_edit = builtin.clone();
    try_edit.text = "x".into();
    let update_err = store.update_prompt_preset(&try_edit).unwrap_err();
    assert_eq!(update_err.code(), "permission_denied");
    assert!(update_err.message().contains("内置提示词预设不可修改"), "{update_err}");
    // 内置行被拒绝修改后仍保持 Just 品牌与原始字段。
    let after_reject = store.get_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert_eq!(after_reject, builtin.clone());

    let custom = store.create_prompt_preset("自定义", "d", "text", PromptMode::Replace).unwrap();
    assert!(!custom.is_builtin);
    assert_eq!(store.get_prompt_preset(&custom.id).unwrap(), custom);
    assert_eq!(
        store.create_prompt_preset("自定义", "", "", PromptMode::Append).unwrap_err().code(),
        "conflict"
    );
    let mut edited = custom.clone();
    edited.name = "改名".into();
    edited.text = "new".into();
    let edited = store.update_prompt_preset(&edited).unwrap();
    assert_eq!(edited.name, "改名");
    assert_eq!(edited.created_at, custom.created_at);
    assert!(edited.updated_at >= custom.created_at);
    store.delete_prompt_preset(&edited.id).unwrap();
    assert_eq!(store.get_prompt_preset(&edited.id).unwrap_err().code(), "not_found");
}

#[test]
fn provider_and_model_crud_credential_ref_is_not_plaintext() {
    let (dir, store) = new_store();
    let api_ref = CredentialRef::environment("OPENAI_API_KEY");
    let provider = store
        .create_provider(
            "OpenAI 兼容",
            "http://localhost:8000/v1",
            ProviderApi::OpenAiCompletions,
            Some(api_ref.clone()),
            None,
            true,
        )
        .unwrap();
    assert_eq!(provider.api_key_ref, Some(api_ref));
    assert_eq!(store.get_provider(&provider.id).unwrap(), provider);
    assert_eq!(
        store
            .create_provider("OpenAI 兼容", "x", ProviderApi::OpenAiCompletions, None, None, true)
            .unwrap_err()
            .code(),
        "conflict"
    );

    // 直接看 SQLite 原始 api_key_ref 列：只有引用名，没有 secret 字样。
    let conn = rusqlite::Connection::open(dir.path().join("just-store-test.db")).unwrap();
    let raw: String = conn
        .query_row("SELECT api_key_ref FROM providers WHERE id = ?1", [&provider.id], |r| r.get(0))
        .unwrap();
    assert!(raw.contains("OPENAI_API_KEY"));
    assert!(raw.contains("schema_version"));
    assert!(!raw.contains("sk-"));

    let model = store
        .create_model(
            &provider.id,
            "gpt-test",
            "gpt-test-1",
            128_000,
            4096,
            &[InputModality::Text, InputModality::Image],
            &[ThinkingLevel::Low, ThinkingLevel::High],
            true,
        )
        .unwrap();
    assert_eq!(model.context_window, 128_000);
    assert_eq!(store.get_model(&model.id).unwrap(), model);
    assert_eq!(store.list_models_by_provider(&provider.id).unwrap().len(), 1);
    assert_eq!(store.list_models().unwrap().len(), 1);
    assert_eq!(
        store.create_model(&provider.id, "gpt-test", "other", 100, 10, &[], &[], true).unwrap_err().code(),
        "conflict"
    );
    assert_eq!(
        store.create_model("missing-provider", "x", "x", 1, 1, &[], &[], true).unwrap_err().code(),
        "not_found"
    );

    let set = store.set_provider_default_model(&provider.id, Some(&model.id)).unwrap();
    assert_eq!(set.default_model.as_deref(), Some(model.id.as_str()));
    let mut edited = model.clone();
    edited.name = "renamed".into();
    edited.context_window = 64_000;
    let edited = store.update_model(&edited).unwrap();
    assert_eq!(edited.name, "renamed");
    assert_eq!(edited.created_at, model.created_at);

    store.delete_model(&model.id).unwrap();
    assert_eq!(store.get_model(&model.id).unwrap_err().code(), "not_found");
    assert_eq!(store.get_provider(&provider.id).unwrap().default_model, None);

    store.delete_provider(&provider.id).unwrap();
    assert_eq!(store.get_provider(&provider.id).unwrap_err().code(), "not_found");
}

#[test]
fn conversation_crud_origin_state_and_defaults() {
    let (_, store) = new_store();
    let ws = store.create_workspace("D:/work/conv", "conv", true).unwrap();
    let main = store.new_conversation(Some(&ws.id), "主对话", ConversationOrigin::Main).unwrap();
    assert_eq!(main.permission, PermissionPreset::FullAccess);
    assert!(!main.computer_use);
    assert_eq!(main.status, ConversationStatus::Idle);
    assert!(!main.pinned && !main.archived);
    assert_eq!(main.workspace_id.as_deref(), Some(ws.id.as_str()));

    let side = store
        .new_conversation(
            Some(&ws.id),
            "侧边",
            ConversationOrigin::Side {
                origin_conversation_id: main.id.clone(),
                after_entry_id: Some("e1".into()),
            },
        )
        .unwrap();
    assert!(matches!(side.origin, ConversationOrigin::Side { .. }));
    assert_eq!(store.get_conversation(&side.id).unwrap(), side);

    let t = store.set_conversation_title(&main.id, "新标题").unwrap();
    assert_eq!(t.title, "新标题");
    let p = store.set_conversation_pinned(&main.id, true).unwrap();
    assert!(p.pinned);
    let ar = store.set_conversation_archived(&main.id, true).unwrap();
    assert!(ar.archived);
    let st = store.set_conversation_status(&main.id, ConversationStatus::Running).unwrap();
    assert_eq!(st.status, ConversationStatus::Running);

    let mut upd = store.get_conversation(&main.id).unwrap();
    upd.thinking = Some("high".into());
    let upd = store.update_conversation(&upd).unwrap();
    assert_eq!(upd.thinking.as_deref(), Some("high"));

    assert_eq!(
        store
            .create_conversation(&ConversationMeta { id: "".into(), ..ConversationMeta::default() })
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    assert_eq!(store.get_conversation("missing").unwrap_err().code(), "not_found");
    assert_eq!(store.delete_conversation("missing").unwrap_err().code(), "not_found");

    store.delete_conversation(&main.id).unwrap();
    assert_eq!(store.get_conversation(&main.id).unwrap_err().code(), "not_found");
    assert_eq!(
        store.get_conversation(&side.id).unwrap_err().code(),
        "not_found",
        "侧边对话随 origin 级联删除"
    );
}

#[test]
fn capability_group_members_and_scope_override_db_roundtrip() {
    let (_, store) = new_store();
    let ws1 = store.create_workspace("D:/w1", "W1", true).unwrap();
    let ws2 = store.create_workspace("D:/w2", "W2", true).unwrap();
    let cap = store.create_capability(CapabilityKind::Skill, "前端技能", "d", "D:/skill", Some("1")).unwrap();
    let g = store.create_group("前端", "", Scope::Global).unwrap();
    assert_eq!(
        store.add_group_member(&g.id, &cap.id).unwrap(),
        GroupMember { group_id: g.id.clone(), capability_id: cap.id.clone() }
    );
    assert_eq!(
        store.add_group_member(&g.id, &cap.id).unwrap(),
        GroupMember { group_id: g.id.clone(), capability_id: cap.id.clone() }
    );
    assert_eq!(store.list_group_members(&g.id).unwrap().len(), 1);

    assert_eq!(
        store.resolve_effective(&cap.id, Some(&ws1.id)).unwrap(),
        EffectiveDecision { enabled: false, source: EffectiveSource::Default }
    );
    store.set_group_enabled(&g.id, true).unwrap();
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&ws1.id)).unwrap(),
        EffectiveDecision { enabled: true, source: EffectiveSource::GlobalGroup(g.id.clone()) }
    );
    assert_eq!(store.resolve_effective(&cap.id, None).unwrap().enabled, true);

    // 工作区组只对所属 workspace 生效
    let wg = store.create_group("工作区组", "", Scope::Workspace(ws1.id.clone())).unwrap();
    store.add_group_member(&wg.id, &cap.id).unwrap();
    store.set_group_enabled(&wg.id, true).unwrap();
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&ws1.id)).unwrap().source,
        EffectiveSource::WorkspaceGroup(wg.id.clone())
    );
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&ws2.id)).unwrap().source,
        EffectiveSource::GlobalGroup(g.id.clone())
    );

    // 显式 override 优先；数据库返回的 evaluate_override 一致
    store.set_capability_override(&Scope::Workspace(ws1.id.clone()), &cap.id, Override::Off).unwrap();
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&ws1.id)).unwrap(),
        EffectiveDecision { enabled: false, source: EffectiveSource::WorkspaceExplicit }
    );
    let ev = store.evaluate_override(&cap.id, Some(&ws1.id)).unwrap();
    assert!(ev.groups.iter().any(|gr| gr.group_id == wg.id && !gr.winning));

    // 组 scope 与 override scope 不符 → 可读 InvalidInput
    let mismatch = store
        .set_scope_override(&Scope::Global, OverrideTargetKind::Group, &wg.id, Override::On)
        .unwrap_err();
    assert_eq!(mismatch.code(), "invalid_input");
    assert!(mismatch.message().contains("scope"));

    // 不存在的 target -> NotFound
    assert_eq!(
        store
            .set_scope_override(&Scope::Global, OverrideTargetKind::Capability, "nope", Override::On)
            .unwrap_err()
            .code(),
        "not_found"
    );
    assert_eq!(
        store
            .set_scope_override(&Scope::Global, OverrideTargetKind::Capability, &cap.id, Override::On)
            .unwrap()
            .value,
        Override::On
    );
    assert_eq!(
        store
            .get_scope_override(&Scope::Global, OverrideTargetKind::Capability, &cap.id)
            .unwrap()
            .unwrap()
            .value,
        Override::On
    );

    // 删除 capability 会清掉它在 scope_overrides 的行（多态引用不能靠 FK）
    store.delete_capability(&cap.id).unwrap();
    assert!(store
        .get_scope_override(&Scope::Global, OverrideTargetKind::Capability, &cap.id)
        .unwrap()
        .is_none());
    assert!(store.list_group_members(&g.id).unwrap().is_empty());
}

#[test]
fn task_crud_counts_cycle_and_cascade() {
    let (_, store) = new_store();
    let ws = store.create_workspace("D:/work/task", "task", true).unwrap();
    let conv = store.new_conversation(Some(&ws.id), "t", ConversationOrigin::Main).unwrap();
    let parent = store.create_task(&conv.id, None, "父任务", TaskStatus::InProgress, 1, 3, "", "").unwrap();
    let child =
        store.create_task(&conv.id, Some(&parent.id), "子任务", TaskStatus::Done, 1, 1, "", "").unwrap();
    assert_eq!(store.list_tasks(&conv.id).unwrap().len(), 2);
    assert_eq!(store.get_task(&child.id).unwrap(), child);

    assert_eq!(
        store.create_task(&conv.id, None, "x", TaskStatus::Pending, 2, 1, "", "").unwrap_err().code(),
        "invalid_input"
    );
    assert_eq!(
        store.create_task(&conv.id, None, "x", TaskStatus::Done, 0, 1, "", "").unwrap_err().code(),
        "invalid_input"
    );
    let mut bad = parent.clone();
    bad.parent_id = Some(child.id.clone());
    assert_eq!(store.update_task(&bad).unwrap_err().code(), "invalid_input");

    let mut done = child.clone();
    done.status = TaskStatus::Done;
    done.done = 1;
    done.total = 1;
    assert!(store.update_task(&done).unwrap().is_complete());

    store.delete_task(&parent.id).unwrap();
    assert_eq!(store.get_task(&child.id).unwrap_err().code(), "not_found", "父任务删除时子任务级联清理");
}

#[test]
fn app_settings_roundtrip_schema_version_and_json_validation() {
    let (_, store) = new_store();
    let s = store.set_app_setting("ui.theme", r#"{"mode":"dark"}"#).unwrap();
    assert_eq!(s.key, "ui.theme");
    assert_eq!(store.get_app_setting("ui.theme").unwrap().value, r#"{"mode":"dark"}"#);
    assert_eq!(store.get_app_setting_versioned("ui.theme").unwrap().unwrap().schema_version, 1);
    let v = store.set_app_setting_versioned("ui.font", "16", 2).unwrap();
    assert_eq!(v.updated_at, store.get_app_setting_versioned("ui.font").unwrap().unwrap().setting.updated_at);
    assert_eq!(store.list_app_settings().unwrap().len(), 2);
    assert_eq!(store.set_app_setting("bad", "not json").unwrap_err().code(), "invalid_input");
    assert_eq!(store.get_app_setting("missing").unwrap_err().code(), "not_found");
    store.delete_app_setting("ui.theme").unwrap();
    assert_eq!(store.get_app_setting("ui.theme").unwrap_err().code(), "not_found");
}

#[test]
fn deleting_workspace_cascades_conversations_tasks_groups_and_overrides() {
    let (_, store) = new_store();
    let ws = store.create_workspace("D:/cascade", "cascade", true).unwrap();
    let conv = store.new_conversation(Some(&ws.id), "c", ConversationOrigin::Main).unwrap();
    let t = store.create_task(&conv.id, None, "t", TaskStatus::Pending, 0, 0, "", "").unwrap();
    let cap = store.create_capability(CapabilityKind::Mcp, "mcp-x", "", "", None).unwrap();
    let wg = store.create_group("wg", "", Scope::Workspace(ws.id.clone())).unwrap();
    store.add_group_member(&wg.id, &cap.id).unwrap();
    store.set_group_enabled(&wg.id, true).unwrap();
    store.set_capability_override(&Scope::Workspace(ws.id.clone()), &cap.id, Override::On).unwrap();

    store.delete_workspace(&ws.id).unwrap();
    assert_eq!(store.get_conversation(&conv.id).unwrap_err().code(), "not_found");
    assert_eq!(store.get_task(&t.id).unwrap_err().code(), "not_found");
    assert_eq!(store.get_group(&wg.id).unwrap_err().code(), "not_found");
    assert!(store.list_group_members(&wg.id).unwrap_err().code() == "not_found");
    assert!(store.list_scope_overrides().unwrap().is_empty());
    assert!(store.get_capability(&cap.id).is_ok(), "capability 是全局目录，不随 workspace 删");
}

#[test]
fn update_model_moving_provider_clears_old_default_model() {
    let (_, store) = new_store();
    let p1 = store
        .create_provider("P1", "http://one/v1", ProviderApi::OpenAiCompletions, None, None, true)
        .unwrap();
    let p2 =
        store.create_provider("P2", "http://two/v1", ProviderApi::OpenAiResponses, None, None, true).unwrap();
    let model = store
        .create_model(&p1.id, "m", "m-1", 1000, 100, &[InputModality::Text], &[ThinkingLevel::Low], true)
        .unwrap();
    let p1 = store.set_provider_default_model(&p1.id, Some(&model.id)).unwrap();
    assert_eq!(p1.default_model.as_deref(), Some(model.id.as_str()));

    let mut moved = model.clone();
    moved.provider_id = p2.id.clone();
    let moved = store.update_model(&moved).unwrap();
    assert_eq!(moved.provider_id, p2.id);
    assert_eq!(store.get_model(&model.id).unwrap(), moved);

    let p1_after = store.get_provider(&p1.id).unwrap();
    assert_eq!(p1_after.default_model, None, "旧 provider 的 default_model 必须清空");
    let mut p1_edit = p1_after.clone();
    p1_edit.base_url = "http://one/v2".into();
    let updated_p1 = store.update_provider(&p1_edit).unwrap();
    assert_eq!(updated_p1.base_url, "http://one/v2");

    let p2_after = store.set_provider_default_model(&p2.id, Some(&moved.id)).unwrap();
    assert_eq!(p2_after.default_model.as_deref(), Some(moved.id.as_str()));
    let mut p2_edit = p2_after.clone();
    p2_edit.enabled = false;
    let updated_p2 = store.update_provider(&p2_edit).unwrap();
    assert!(!updated_p2.enabled);
}

#[test]
fn update_group_scope_change_clears_overrides_without_resurrection() {
    let (_, store) = new_store();
    let wa = store.create_workspace("D:/group-a", "A", true).unwrap();
    let wb = store.create_workspace("D:/group-b", "B", true).unwrap();
    let cap = store.create_capability(CapabilityKind::Skill, "g-cap", "", "", None).unwrap();
    let group = store.create_group("移动组", "", Scope::Workspace(wa.id.clone())).unwrap();
    store.add_group_member(&group.id, &cap.id).unwrap();
    store.set_group_enabled(&group.id, true).unwrap();
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&wa.id)).unwrap().source,
        EffectiveSource::WorkspaceGroup(group.id.clone())
    );

    let mut to_b = group.clone();
    to_b.scope = Scope::Workspace(wb.id.clone());
    let moved_b = store.update_group(&to_b).unwrap();
    assert_eq!(moved_b.scope, Scope::Workspace(wb.id.clone()));
    assert!(
        store
            .get_scope_override(&Scope::Workspace(wa.id.clone()), OverrideTargetKind::Group, &group.id)
            .unwrap()
            .is_none(),
        "旧 scope 的 group override 必须在改 scope 的同一事务清理"
    );
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&wb.id)).unwrap(),
        EffectiveDecision { enabled: false, source: EffectiveSource::Default }
    );

    let enabled_b = store.set_group_enabled(&moved_b.id, true).unwrap();
    assert_eq!(enabled_b.scope, Scope::Workspace(wb.id.clone()));
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&wb.id)).unwrap(),
        EffectiveDecision { enabled: true, source: EffectiveSource::WorkspaceGroup(moved_b.id.clone()) }
    );

    // 移回旧 scope：B 上的 override 被清，A 上旧 override 也不能复活。
    let mut back = moved_b.clone();
    back.scope = Scope::Workspace(wa.id.clone());
    let back = store.update_group(&back).unwrap();
    assert!(store
        .get_scope_override(&Scope::Workspace(wb.id.clone()), OverrideTargetKind::Group, &back.id)
        .unwrap()
        .is_none());
    assert_eq!(
        store.resolve_effective(&cap.id, Some(&wa.id)).unwrap(),
        EffectiveDecision { enabled: false, source: EffectiveSource::Default }
    );
    assert!(store.list_scope_overrides().unwrap().iter().all(|o| o.target_id != back.id));
}

#[test]
fn update_task_rejects_cross_conversation_move_with_relations() {
    let (_, store) = new_store();
    let a = store.new_conversation(None, "A", ConversationOrigin::Main).unwrap();
    let b = store.new_conversation(None, "B", ConversationOrigin::Main).unwrap();
    let parent = store.create_task(&a.id, None, "父", TaskStatus::Pending, 0, 0, "", "").unwrap();
    let child = store.create_task(&a.id, Some(&parent.id), "子", TaskStatus::Pending, 0, 0, "", "").unwrap();
    let isolated = store.create_task(&a.id, None, "孤立", TaskStatus::Pending, 0, 0, "", "").unwrap();

    // 有子任务：即使清空 parent_id 也不能跨对话移动
    let mut move_parent = parent.clone();
    move_parent.conversation_id = b.id.clone();
    move_parent.parent_id = None;
    let err = store.update_task(&move_parent).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert!(err.message().contains("跨对话"));
    assert_eq!(store.get_task(&parent.id).unwrap(), parent);

    // 有父任务：即使清空 parent_id 也不能跨对话移动
    let mut move_child = child.clone();
    move_child.conversation_id = b.id.clone();
    move_child.parent_id = None;
    let err = store.update_task(&move_child).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(store.get_task(&child.id).unwrap(), child);

    // 没有任何父子关联的孤立任务可以迁移
    let mut move_isolated = isolated.clone();
    move_isolated.conversation_id = b.id.clone();
    let moved = store.update_task(&move_isolated).unwrap();
    assert_eq!(moved.conversation_id, b.id);
    assert_eq!(store.get_task(&isolated.id).unwrap().conversation_id, b.id);
    assert_eq!(store.list_tasks(&a.id).unwrap().len(), 2);
    assert_eq!(store.list_tasks(&b.id).unwrap().len(), 1);
}

#[test]
fn create_provider_rejects_non_none_default_model_with_clear_error() {
    let (_, store) = new_store();
    let err = store
        .create_provider(
            "P",
            "http://localhost:8000/v1",
            ProviderApi::OpenAiCompletions,
            None,
            Some("model-1"),
            true,
        )
        .unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert!(err.message().contains("default_model"));
    assert!(store.list_providers().unwrap().is_empty());

    let ok = store
        .create_provider("P", "http://localhost:8000/v1", ProviderApi::OpenAiCompletions, None, None, true)
        .unwrap();
    assert_eq!(ok.default_model, None);
}

#[test]
fn list_apis_return_not_found_for_missing_parent_and_empty_for_existing() {
    let (_, store) = new_store();
    let ws = store.create_workspace("D:/list-check", "L", true).unwrap();
    let provider = store
        .create_provider("P", "http://localhost:8000/v1", ProviderApi::OpenAiCompletions, None, None, true)
        .unwrap();

    assert_eq!(store.list_models_by_provider("missing").unwrap_err().code(), "not_found");
    assert!(store.list_models_by_provider(&provider.id).unwrap().is_empty());

    assert_eq!(store.list_conversations_for_workspace("missing").unwrap_err().code(), "not_found");
    assert!(store.list_conversations_for_workspace(&ws.id).unwrap().is_empty());
    assert_eq!(store.list_main_conversations(Some("missing")).unwrap_err().code(), "not_found");
    assert!(store.list_main_conversations(Some(&ws.id)).unwrap().is_empty());

    assert_eq!(
        store.list_groups_for_scope(&Scope::Workspace("missing".into())).unwrap_err().code(),
        "not_found"
    );
    assert!(store.list_groups_for_scope(&Scope::Global).unwrap().is_empty());
    assert!(store.list_groups_for_scope(&Scope::Workspace(ws.id.clone())).unwrap().is_empty());
    assert_eq!(
        store.list_groups_for_scope(&Scope::Workspace(" ".into())).unwrap_err().code(),
        "invalid_input"
    );

    assert_eq!(store.list_tasks("missing").unwrap_err().code(), "not_found");
    let conv = store.new_conversation(Some(&ws.id), "c", ConversationOrigin::Main).unwrap();
    assert!(store.list_tasks(&conv.id).unwrap().is_empty());
    assert_eq!(store.list_conversations_for_workspace(&ws.id).unwrap().len(), 1);
    assert_eq!(store.list_main_conversations(Some(&ws.id)).unwrap().len(), 1);
}

#[test]
fn conversation_side_origin_must_come_from_main_and_cannot_cycle() {
    let (_, store) = new_store();
    let main_a = store.new_conversation(None, "A", ConversationOrigin::Main).unwrap();
    let main_b = store.new_conversation(None, "B", ConversationOrigin::Main).unwrap();
    let side = store
        .new_conversation(
            None,
            "S",
            ConversationOrigin::Side { origin_conversation_id: main_a.id.clone(), after_entry_id: None },
        )
        .unwrap();

    // Side-of-Side 拒绝
    let nested = ConversationMeta {
        id: "nested-side".into(),
        title: "n".into(),
        origin: ConversationOrigin::Side { origin_conversation_id: side.id.clone(), after_entry_id: None },
        ..ConversationMeta::default()
    };
    assert_eq!(store.create_conversation(&nested).unwrap_err().code(), "invalid_input");

    // Side-of-Subagent 拒绝
    let sub = store.new_conversation(None, "sub", ConversationOrigin::Subagent).unwrap();
    let side_sub = ConversationMeta {
        id: "side-sub".into(),
        origin: ConversationOrigin::Side { origin_conversation_id: sub.id.clone(), after_entry_id: None },
        ..ConversationMeta::default()
    };
    assert_eq!(store.create_conversation(&side_sub).unwrap_err().code(), "invalid_input");

    // 自指拒绝
    let self_side = ConversationMeta {
        id: "self-side".into(),
        origin: ConversationOrigin::Side { origin_conversation_id: "self-side".into(), after_entry_id: None },
        ..ConversationMeta::default()
    };
    assert_eq!(store.create_conversation(&self_side).unwrap_err().code(), "invalid_input");

    // main_a 有 side 子对话，不能改为 Side 或 Subagent
    let mut converted = main_a.clone();
    converted.origin =
        ConversationOrigin::Side { origin_conversation_id: main_b.id.clone(), after_entry_id: None };
    let err = store.update_conversation(&converted).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert!(err.message().contains("Main"));
    assert_eq!(store.get_conversation(&main_a.id).unwrap(), main_a);

    // 指向自己的侧边对话形成环：拒绝
    let mut cycle = main_a.clone();
    cycle.origin = ConversationOrigin::Side { origin_conversation_id: side.id.clone(), after_entry_id: None };
    let err = store.update_conversation(&cycle).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert!(err.message().contains("环"));

    // Side 可以转正为 Main（JA-07 保存为主对话）
    let mut promoted = side.clone();
    promoted.origin = ConversationOrigin::Main;
    let promoted = store.update_conversation(&promoted).unwrap();
    assert_eq!(promoted.origin, ConversationOrigin::Main);
}
