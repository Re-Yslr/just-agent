mod common;

use common::{default_catalog, new_store, new_workspace, temp_library};
use just_catalog::{CapabilityKind, Catalog, EffectiveSource, Scope, Workspace};
use just_contracts::Override;

fn setup() -> (tempfile::TempDir, Catalog, Workspace, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "项目甲", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "项目乙", true);
    let catalog = default_catalog(store, library);
    (dir, catalog, ws_a, ws_b)
}

fn item_id(catalog: &Catalog, workspace_id: &str, name: &str) -> String {
    catalog
        .snapshot(Some(workspace_id))
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.kind == CapabilityKind::Skill && item.name == name)
        .map(|item| item.id)
        .unwrap_or_else(|| panic!("missing item {name}"))
}

#[test]
fn precedence_matches_store_pure_function_through_every_layer() {
    let (_dir, catalog, ws_a, ws_b) = setup();
    let a = ws_a.id.clone();
    let b = ws_b.id.clone();
    let id = item_id(&catalog, &a, "frontend");

    let check = |workspace: Option<&str>, enabled: bool, source: EffectiveSource, label: &str| {
        let resolution = catalog.resolve_effective(&id, workspace).unwrap();
        let db_eval = catalog.store().evaluate_override(&id, workspace).unwrap();
        assert_eq!(resolution.decision, db_eval.decision, "wrapper must equal store::evaluate_override");
        let groups = catalog.store().list_groups().unwrap();
        let members = catalog.store().list_all_group_members().unwrap();
        let overrides = catalog.store().list_scope_overrides().unwrap();
        let pure = just_store::resolve_effective(&id, workspace, &groups, &members, &overrides);
        assert_eq!(resolution.decision, pure, "wrapper must equal just_store::resolve_effective");
        assert_eq!(resolution.decision.enabled, enabled, "enabled mismatch for {source:?}");
        assert_eq!(resolution.decision.source, source);
        assert_eq!(resolution.source_label_zh, label);
        assert!(!resolution.explanation_zh.is_empty());
        resolution
    };

    // 1. 默认关
    check(None, false, EffectiveSource::Default, "默认关闭");
    check(Some(&a), false, EffectiveSource::Default, "默认关闭");
    check(Some(&b), false, EffectiveSource::Default, "默认关闭");

    // 2. 全局组（两个组同时命中时取 group id 最小者）
    let frontend_group = catalog.create_group("前端", "前端能力", Scope::Global).unwrap();
    catalog.add_group_member(frontend_group.id(), &id).unwrap();
    check(Some(&a), false, EffectiveSource::Default, "默认关闭"); // 组未启用不算
    catalog.set_group_enabled(frontend_group.id(), true).unwrap();
    check(None, true, EffectiveSource::GlobalGroup(frontend_group.group.id.clone()), "全局组 前端");

    let backup_group = catalog.create_group("备选", "第二个全局组", Scope::Global).unwrap();
    catalog.add_group_member(backup_group.id(), &id).unwrap();
    catalog.set_group_enabled(backup_group.id(), true).unwrap();
    let (first, other) = if frontend_group.group.id < backup_group.group.id {
        (frontend_group.group.id.clone(), backup_group.group.id.clone())
    } else {
        (backup_group.group.id.clone(), frontend_group.group.id.clone())
    };
    let first_name = if first == frontend_group.group.id { "前端" } else { "备选" };
    let other_name = if first == frontend_group.group.id { "备选" } else { "前端" };
    check(Some(&a), true, EffectiveSource::GlobalGroup(first.clone()), &format!("全局组 {first_name}"));
    // 多组：停掉胜出组后另一个已启用组仍生效
    catalog.set_group_enabled(&first, false).unwrap();
    check(Some(&a), true, EffectiveSource::GlobalGroup(other.clone()), &format!("全局组 {other_name}"));
    catalog.set_group_enabled(&other, false).unwrap();
    check(Some(&a), false, EffectiveSource::Default, "默认关闭");
    catalog.set_group_enabled(&other, true).unwrap();
    check(Some(&a), true, EffectiveSource::GlobalGroup(other.clone()), &format!("全局组 {other_name}"));
    // 让“前端”这场之后成为唯一启用的全局组，便于后续标签断言
    catalog.set_group_enabled(&other, false).unwrap();
    catalog.set_group_enabled(frontend_group.id(), true).unwrap();
    check(Some(&a), true, EffectiveSource::GlobalGroup(frontend_group.group.id.clone()), "全局组 前端");

    // 3. 全局显式 On / Off 压过全局组（同层显式优先）
    let resolution = catalog.set_capability_enabled(&id, None, Some(true)).unwrap();
    assert_eq!(resolution.decision.source, EffectiveSource::GlobalExplicit);
    assert_eq!(resolution.source_label_zh, "全局显式开启");
    check(None, true, EffectiveSource::GlobalExplicit, "全局显式开启");
    catalog.set_capability_enabled(&id, None, Some(false)).unwrap();
    check(None, false, EffectiveSource::GlobalExplicit, "全局显式关闭");
    check(Some(&a), false, EffectiveSource::GlobalExplicit, "全局显式关闭"); // 组不能压过显式 Off

    // 4. 工作区组压过全局显式 Off，且不影响无关工作区 B / 纯全局上下文
    let ws_group = catalog.create_group("前端项目", "项目甲专属", Scope::Workspace(a.clone())).unwrap();
    catalog.add_group_member(ws_group.id(), &id).unwrap();
    catalog.set_group_enabled(ws_group.id(), true).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceGroup(ws_group.group.id.clone()), "工作区组 前端项目");
    check(Some(&b), false, EffectiveSource::GlobalExplicit, "全局显式关闭");
    check(None, false, EffectiveSource::GlobalExplicit, "全局显式关闭");

    // 工作区组也压过全局显式 On
    catalog.set_capability_enabled(&id, None, Some(true)).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceGroup(ws_group.group.id.clone()), "工作区组 前端项目");
    check(Some(&b), true, EffectiveSource::GlobalExplicit, "全局显式开启");

    // 5. 工作区显式 Off / On 压过工作区组与全局层
    catalog.set_capability_enabled(&id, Some(&a), Some(false)).unwrap();
    check(Some(&a), false, EffectiveSource::WorkspaceExplicit, "工作区显式关闭");
    check(Some(&b), true, EffectiveSource::GlobalExplicit, "全局显式开启");
    catalog.set_capability_enabled(&id, Some(&a), Some(true)).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceExplicit, "工作区显式开启");

    // 组关闭不会抹掉显式开启；清除工作区显式后回落到全局显式
    catalog.set_group_enabled(ws_group.id(), false).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceExplicit, "工作区显式开启");
    let cleared = catalog.set_capability_enabled(&id, Some(&a), None).unwrap();
    assert_eq!(cleared.decision.source, EffectiveSource::GlobalExplicit);
    check(Some(&a), true, EffectiveSource::GlobalExplicit, "全局显式开启");

    // 清除全局显式：回到全局组；重新启用工作区组后 A 走工作区组
    catalog.set_capability_enabled(&id, None, None).unwrap();
    check(Some(&a), true, EffectiveSource::GlobalGroup(frontend_group.group.id.clone()), "全局组 前端");
    catalog.set_group_enabled(ws_group.id(), true).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceGroup(ws_group.group.id.clone()), "工作区组 前端项目");
    check(Some(&b), true, EffectiveSource::GlobalGroup(frontend_group.group.id.clone()), "全局组 前端");

    // 不相关 workspace B 的组不参与 A 的比较，A 的组也不影响 B
    let b_group = catalog.create_group("乙组", "项目乙专属", Scope::Workspace(b.clone())).unwrap();
    catalog.add_group_member(b_group.id(), &id).unwrap();
    catalog.set_group_enabled(b_group.id(), true).unwrap();
    check(Some(&a), true, EffectiveSource::WorkspaceGroup(ws_group.group.id.clone()), "工作区组 前端项目");
    check(Some(&b), true, EffectiveSource::WorkspaceGroup(b_group.group.id.clone()), "工作区组 乙组");
    check(None, true, EffectiveSource::GlobalGroup(frontend_group.group.id.clone()), "全局组 前端");

    // 快照的组/标签只包含适用组
    let snapshot_a = catalog.snapshot(Some(&a)).unwrap();
    assert!(snapshot_a.groups.iter().any(|group| group.id() == frontend_group.id()));
    assert!(snapshot_a.groups.iter().any(|group| group.id() == ws_group.id()));
    assert!(!snapshot_a.groups.iter().any(|group| group.id() == b_group.id()));
    let frontend_a = snapshot_a.items.iter().find(|item| item.id == id).unwrap();
    assert!(frontend_a.enabled());
    assert_eq!(frontend_a.effective.source_label_zh, "工作区组 前端项目");
    assert!(frontend_a.groups.iter().any(|tag| tag.name == "前端项目" && tag.winning));
    assert!(!frontend_a.groups.iter().any(|tag| tag.name == "乙组"));
    let snapshot_b = catalog.snapshot(Some(&b)).unwrap();
    let frontend_b = snapshot_b.items.iter().find(|item| item.id == id).unwrap();
    assert_eq!(frontend_b.effective.source_label_zh, "工作区组 乙组");
    assert!(!frontend_b.groups.iter().any(|tag| tag.name == "前端项目"));
}

#[test]
fn snapshot_surfaces_invalid_skills_as_diagnostics_only() {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    let store = new_store(dir.path());
    let catalog = default_catalog(store, library.clone());
    let broken = library.join("broken-note");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("SKILL.md"), "---\nname: broken-note\n---\n# no description\n").unwrap();
    let snapshot = catalog.snapshot(None).unwrap();
    let names: Vec<&str> = snapshot.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, vec!["frontend", "pdf-tools", "quick-notes"]);
    assert!(snapshot.diagnostics.iter().any(|diag| diag.code == "missing_description"));
    assert!(snapshot.diagnostics.iter().any(|diag| diag.path.as_ref().is_some_and(|path| {
        path.ends_with("broken-note/SKILL.md") || path.ends_with("broken-note\\SKILL.md")
    })));
    // 无效项不产生 capability
    assert!(
        catalog
            .store()
            .list_capabilities_by_kind(CapabilityKind::Skill)
            .unwrap()
            .iter()
            .all(|capability| capability.name != "broken-note")
    );
}

#[test]
fn set_capability_enabled_at_reads_back_explicit_override() {
    let (_dir, catalog, ws_a, _) = setup();
    let id = item_id(&catalog, &ws_a.id, "frontend");
    assert_eq!(catalog.explicit_override(&id, &Scope::Global).unwrap(), Override::Inherit);
    catalog.set_capability_enabled_at(&id, &Scope::Global, Some(true)).unwrap();
    assert_eq!(catalog.explicit_override(&id, &Scope::Global).unwrap(), Override::On);
    catalog.set_capability_enabled_at(&id, &Scope::Workspace(ws_a.id.clone()), Some(false)).unwrap();
    assert_eq!(catalog.explicit_override(&id, &Scope::Workspace(ws_a.id.clone())).unwrap(), Override::Off);
    catalog.set_capability_enabled_at(&id, &Scope::Global, None).unwrap();
    assert_eq!(catalog.explicit_override(&id, &Scope::Global).unwrap(), Override::Inherit);
    // 清除不存在的 override 是幂等的
    catalog.set_capability_enabled_at(&id, &Scope::Global, None).unwrap();
}
