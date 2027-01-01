mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{default_catalog, new_store, new_workspace, temp_library};
use just_catalog::{
    Catalog, CatalogLocation, SkillCatalog, SkillDiagnosticCode, SkillLocation, StubConnector, Workspace,
};

fn write_skill(root: &Path, name: &str, extra_frontmatter: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("SKILL.md");
    let text =
        format!("---\nname: {name}\ndescription: {name} description.\n{extra_frontmatter}---\n# {name}\n");
    fs::write(&entry, text).unwrap();
    entry
}

fn write_skill_at(root: &Path, relative: &str, name: &str) {
    let dir = root.join(relative);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: {name} description.\n---\n"))
        .unwrap();
}

/// 创建目录 junction（Windows 上无需管理员权限；失败时回退到 symlink_dir）。
fn link_dir(link: &Path, target: &Path) -> bool {
    if let Ok(status) = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
    {
        if status.success() && link.exists() {
            return true;
        }
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

fn link_dir_to_missing(link: &Path, target: &Path) -> bool {
    if let Ok(status) = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
    {
        if status.success() && fs::symlink_metadata(link).is_ok() {
            return true;
        }
    }
    false
}

#[test]
fn discovers_all_library_skills_like_the_42_skill_library() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("skills");
    for index in 1..=42 {
        write_skill(&library, &format!("skill-{index:02}"), "");
    }
    let catalog = SkillCatalog::new(&library);
    let discovery = catalog.discover(None);
    assert_eq!(discovery.skills.len(), 42);
    assert!(discovery.diagnostics.is_empty(), "{:?}", discovery.diagnostics);
    assert!(discovery.skills.iter().all(|skill| skill.source_dir.is_absolute()));
    assert!(discovery.skills.iter().all(|skill| skill.entry_path.is_absolute()));
}

#[test]
fn root_order_is_library_app_agent_pi_user_then_custom_global_first_wins() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join("library");
    let app_dir = root.join("app-skills");
    let global_agent = root.join("home/.agent");
    let pi_skills = root.join("pi/agent/skills");
    let user_agents = root.join("home/.agents/skills");
    let custom = root.join("custom-global");
    for (base, name) in [
        (&library, "from-library"),
        (&app_dir, "from-app"),
        (&global_agent, "from-agent"),
        (&pi_skills, "from-pi"),
        (&user_agents, "from-user-agents"),
        (&custom, "from-custom"),
    ] {
        write_skill(base, name, "");
        write_skill(base, "shared-name", "");
    }
    let catalog = SkillCatalog::new(&library)
        .with_external_root(&app_dir, SkillLocation::AppDirectory)
        .with_external_root(&global_agent, SkillLocation::GlobalAgent)
        .with_external_root(&pi_skills, SkillLocation::PiAgentSkills)
        .with_external_root(&user_agents, SkillLocation::UserAgentsSkills);
    let discovery = catalog.discover_with_roots(None, &[custom], &[]);
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    for expected in [
        "from-library",
        "from-app",
        "from-agent",
        "from-pi",
        "from-user-agents",
        "from-custom",
        "shared-name",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    let shared = discovery.skills.iter().find(|skill| skill.name == "shared-name").unwrap();
    assert_eq!(shared.location, SkillLocation::Library, "first-wins: library wins");
    let pi = discovery.get("from-pi").unwrap();
    assert_eq!(pi.location, SkillLocation::PiAgentSkills);
    let user = discovery.get("from-user-agents").unwrap();
    assert_eq!(user.location, SkillLocation::UserAgentsSkills);
    let custom_entry = discovery.get("from-custom").unwrap();
    assert_eq!(custom_entry.location, SkillLocation::CustomGlobal);
    let duplicates =
        discovery.diagnostics.iter().filter(|item| item.code == SkillDiagnosticCode::DuplicateName).count();
    assert_eq!(duplicates, 5, "one duplicate diagnostic per losing root: {:?}", discovery.diagnostics);
}

#[test]
fn production_default_roots_include_pi_and_user_agents_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let catalog = Catalog::with_dependencies(
        store,
        dir.path().join("library"),
        std::sync::Arc::new(StubConnector::new()),
        std::sync::Arc::new(just_catalog::MapSecrets::default()),
    )
    .with_default_external_skill_roots();
    let locations: Vec<SkillLocation> =
        catalog.skill_catalog().external_roots().iter().map(|(_, location)| *location).collect();
    assert_eq!(
        locations,
        vec![
            SkillLocation::AppDirectory,
            SkillLocation::GlobalAgent,
            SkillLocation::PiAgentSkills,
            SkillLocation::UserAgentsSkills,
        ]
    );
}

#[test]
fn follows_directory_links_and_prevents_loops_with_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("skills");
    fs::create_dir_all(&root).unwrap();
    // 被链接的真实技能目录在根之外。
    let external = dir.path().join("external/linked-skill");
    fs::create_dir_all(&external).unwrap();
    fs::write(
        external.join("SKILL.md"),
        "---\nname: linked-skill\ndescription: reachable through a directory link.\n---\n",
    )
    .unwrap();
    assert!(link_dir(&root.join("linked-skill"), &external), "create junction");
    assert!(link_dir(&root.join("loop-dir"), &root), "create loop junction");
    // 环：技能目录里的 link-back 指回技能根本身。
    assert!(link_dir(&external.join("loop-back"), &root), "create loop junction");
    // 失效链接：junction 指向不存在的目标。
    let broken_created = link_dir_to_missing(&root.join("broken-link"), &dir.path().join("does-not-exist"));
    let discovery = SkillCatalog::new(&root).discover(None);
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"linked-skill"), "discovered: {names:?}");
    let loops =
        discovery.diagnostics.iter().filter(|item| item.code == SkillDiagnosticCode::SymlinkLoop).count();
    assert!(loops >= 1, "expected a symlink-loop warning: {:?}", discovery.diagnostics);
    if broken_created {
        assert!(
            discovery.diagnostics.iter().any(|item| item.code == SkillDiagnosticCode::BrokenLink),
            "expected broken-link warning: {:?}",
            discovery.diagnostics
        );
    }
    assert!(discovery.diagnostics.iter().all(|item| !item.message.is_empty()));
}

#[test]
fn adjacent_skills_inside_linked_directory_are_discovered() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("skills");
    let linked_target = dir.path().join("bundle");
    fs::create_dir_all(&root).unwrap();
    write_skill_at(&linked_target, "nested-one", "nested-one");
    write_skill_at(&linked_target, "nested-two", "nested-two");
    assert!(link_dir(&root.join("bundle"), &linked_target));
    let discovery = SkillCatalog::new(&root).discover(None);
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"nested-one") && names.contains(&"nested-two"), "{names:?}");
}

#[test]
fn hidden_root_is_scanned_but_hidden_and_excluded_children_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let hidden_root = dir.path().join(".hidden-root/skills");
    write_skill(&hidden_root, "visible-skill", "");
    write_skill_at(&hidden_root, "node_modules/pkg", "hidden-bad");
    write_skill_at(&hidden_root, ".hidden-child", "hidden-child");
    write_skill_at(&hidden_root, "nested/deeper/valid", "nested-valid");
    let discovery = SkillCatalog::new(&hidden_root).discover(None);
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"visible-skill"), "{names:?}");
    assert!(names.contains(&"nested-valid"), "{names:?}");
    assert!(!names.contains(&"hidden-bad"), "node_modules excluded: {names:?}");
    assert!(!names.contains(&"hidden-child"), ".hidden child excluded: {names:?}");
}

#[test]
fn ancestor_agents_skills_are_scanned_for_trusted_workspaces_until_repo_root() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let repo = home.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    write_skill_at(&repo.join(".agents/skills"), "repo-skill", "repo-skill");
    // 仓库之外（家目录与临时根）的 .agents/skills 不应被发现。
    write_skill_at(&home.join(".agents/skills"), "outside-home-skill", "outside-home-skill");
    write_skill_at(&dir.path().join(".agents/skills"), "outside-temp-skill", "outside-temp-skill");
    let workspace_dir = repo.join("packages/app");
    fs::create_dir_all(&workspace_dir).unwrap();
    write_skill_at(&workspace_dir.join(".agents/skills"), "ws-skill", "ws-skill");
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &workspace_dir, "App", true);
    let catalog = SkillCatalog::new(dir.path().join("library")).with_home_dir(&home);
    let discovery = catalog.discover(Some(&workspace));
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"ws-skill"), "{names:?}");
    assert!(names.contains(&"repo-skill"), "ancestor skill found: {names:?}");
    assert!(!names.contains(&"outside-home-skill"), "stopped at repo root: {names:?}");
    assert!(!names.contains(&"outside-temp-skill"), "stopped at repo root: {names:?}");
    let repo_skill = discovery.get("repo-skill").unwrap();
    assert_eq!(repo_skill.location, SkillLocation::AncestorAgents);
    assert_eq!(repo_skill.scope, just_contracts::Scope::Workspace(workspace.id.clone()));
}

#[test]
fn frontmatter_flags_and_tolerant_metadata_are_parsed() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "model-hidden", "disable-model-invocation: true\n");
    write_skill(&library, "user-hidden", "user-invocable: false\n");
    write_skill(&library, "defaults", "");
    let noisy = library.join("noisy-meta");
    fs::create_dir_all(&noisy).unwrap();
    fs::write(
        noisy.join("SKILL.md"),
        [
            "---",
            "name: noisy-meta",
            "description: tolerates rich metadata.",
            "metadata:",
            "  owner: team-a",
            "  count: 3",
            "  enabled: true",
            "  nested:",
            "    inner: [a, b]",
            "    deeper:",
            "      value: 1",
            "  sponsors:",
            "    - \"SPONSORS.md\"",
            "    - other",
            "  bad-quote: \"unterminated",
            "disable-model-invocation: false",
            "---",
            "# body",
        ]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>(),
    )
    .unwrap();
    let discovery = SkillCatalog::new(&library).discover(None);
    assert!(discovery.diagnostics.is_empty(), "{:?}", discovery.diagnostics);
    let hidden = discovery.get("model-hidden").unwrap();
    assert!(!hidden.model_invocable, "disable-model-invocation must hide from model");
    assert!(hidden.user_invocable, "user-invocable stays true by default");
    let user_hidden = discovery.get("user-hidden").unwrap();
    assert!(user_hidden.model_invocable);
    assert!(!user_hidden.user_invocable);
    let defaults = discovery.get("defaults").unwrap();
    assert!(defaults.model_invocable && defaults.user_invocable);
    let noisy = discovery.get("noisy-meta").unwrap();
    assert!(noisy.model_invocable);
    let doc = just_catalog::SkillCatalog::new(&library).discover(None);
    assert!(doc.get("noisy-meta").is_some());
}

#[test]
fn workspace_skill_with_same_name_overrides_global_and_snapshot_lists_both() {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    // 全局 frontend（来自夹具）与项目同名 frontend。
    let project = dir.path().join("project");
    write_skill_at(&project.join(".agents/skills"), "frontend", "frontend");
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &project, "项目", true);
    let catalog = default_catalog(store.clone(), library);
    catalog.discover_skills(Some(&workspace.id)).unwrap();
    let snapshot = catalog.snapshot(Some(&workspace.id)).unwrap();
    let frontends: Vec<_> = snapshot.items.iter().filter(|item| item.name == "frontend").collect();
    assert_eq!(frontends.len(), 2, "both global and workspace entries are listed");
    let global = frontends.iter().find(|item| item.scope == just_contracts::Scope::Global).unwrap();
    let workspace_item = frontends
        .iter()
        .find(|item| item.scope == just_contracts::Scope::Workspace(workspace.id.clone()))
        .unwrap();
    assert!(workspace_item.overrides_global);
    assert!(global.overridden_by_workspace);
    assert_eq!(workspace_item.location, CatalogLocation::ProjectAgents);
    assert_eq!(global.location, CatalogLocation::AppLibrary);
    // 其他工作区不受影响。
    let other = new_workspace(&store, &dir.path().join("other"), "其他", true);
    let other_snapshot = catalog.snapshot(Some(&other.id)).unwrap();
    assert!(!other_snapshot.items.iter().any(|item| item.overrides_global));
}

#[test]
fn custom_skill_roots_are_stored_and_removed_for_global_and_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &dir.path().join("ws"), "WS", true);
    let catalog = default_catalog(store.clone(), library);
    let global_root = dir.path().join("custom-global");
    write_skill_at(&global_root, "", "custom-one");
    let roots = catalog.add_skill_root(None, &global_root).unwrap();
    assert_eq!(roots, vec![global_root.clone()]);
    assert_eq!(catalog.add_skill_root(None, &global_root).unwrap().len(), 1, "idempotent");
    // 存储为 JSON 字符串数组。
    let stored = store.get_app_setting(just_catalog::SKILL_ROOTS_GLOBAL_KEY).unwrap();
    let parsed: Vec<String> = serde_json::from_str(&stored.value).unwrap();
    assert_eq!(parsed.len(), 1);
    assert!(catalog.add_skill_root(None, dir.path().join("missing")).is_err());
    let snapshot = catalog.snapshot(None).unwrap();
    assert!(
        snapshot
            .items
            .iter()
            .any(|item| item.name == "custom-one" && item.location == CatalogLocation::CustomGlobal)
    );
    assert_eq!(snapshot.custom_global_roots.len(), 1);
    // 工作区自定义根（仅 trusted 扫描）。
    let ws_root = dir.path().join("custom-ws");
    write_skill_at(&ws_root, "", "custom-ws-skill");
    catalog.add_skill_root(Some(&workspace.id), &ws_root).unwrap();
    let stored_ws = store
        .get_app_setting(&format!("{}{}", just_catalog::SKILL_ROOTS_WORKSPACE_PREFIX, workspace.id))
        .unwrap();
    let parsed_ws: Vec<String> = serde_json::from_str(&stored_ws.value).unwrap();
    assert_eq!(parsed_ws.len(), 1);
    let ws_snapshot = catalog.snapshot(Some(&workspace.id)).unwrap();
    let item = ws_snapshot
        .items
        .iter()
        .find(|item| item.name == "custom-ws-skill")
        .expect("workspace custom skill discovered");
    assert_eq!(item.location, CatalogLocation::CustomWorkspace);
    assert_eq!(item.skill.as_ref().unwrap().capability_key(), format!("custom-ws-skill@{}", workspace.id));
    assert_eq!(ws_snapshot.custom_workspace_roots.len(), 1);
    let removed = catalog.remove_skill_root(Some(&workspace.id), &ws_root).unwrap();
    assert!(removed.is_empty());
    // 孤儿清理：移除自定义根后再次快照，来源不存在的 capability 被删除，且其覆盖/组员引用被清理。
    let item_id = item.id.clone();
    catalog
        .set_capability_enabled_at(
            &item_id,
            &just_contracts::Scope::Workspace(workspace.id.clone()),
            Some(true),
        )
        .unwrap();
    let snapshot_after = catalog.snapshot(Some(&workspace.id)).unwrap();
    assert!(!snapshot_after.items.iter().any(|item| item.name == "custom-ws-skill"));
    assert!(store.get_capability(&item_id).is_err(), "orphan capability removed");
    let _ = snapshot_after;
    catalog.remove_skill_root(None, &global_root).unwrap();
    let global_after = catalog.snapshot(None).unwrap();
    assert!(!global_after.items.iter().any(|item| item.name == "custom-one"));
    // 不存在的来源 capability 被清理。
    assert!(catalog.custom_skill_roots(None).unwrap().is_empty());
}

#[test]
fn deleting_a_library_skill_prunes_orphan_capability_and_references() {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    let store = new_store(dir.path());
    let catalog = default_catalog(store.clone(), library.clone());
    let snapshot = catalog.snapshot(None).unwrap();
    let item = snapshot.items.iter().find(|item| item.name == "frontend").unwrap();
    let id = item.id.clone();
    let group = catalog.create_group("前端组", "", just_contracts::Scope::Global).unwrap();
    catalog.add_group_member(group.id(), &id).unwrap();
    catalog.set_capability_enabled_at(&id, &just_contracts::Scope::Global, Some(true)).unwrap();
    fs::remove_dir_all(library.join("frontend")).unwrap();
    let after = catalog.snapshot(None).unwrap();
    assert!(!after.items.iter().any(|item| item.id == id));
    assert!(store.get_capability(&id).is_err(), "orphan capability deleted");
    let group_after = catalog.all_groups().unwrap().into_iter().find(|g| g.id() == group.id()).unwrap();
    assert!(group_after.members.is_empty(), "group membership cascaded");
    assert_eq!(
        catalog.explicit_override(&id, &just_contracts::Scope::Global).unwrap(),
        just_contracts::Override::Inherit,
        "overrides cleaned with the capability"
    );
}

#[test]
fn trusted_workspace_roots_are_scanned_but_untrusted_ones_only_diagnose() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    write_skill_at(&project.join(".pi/skills"), "pi-skill", "pi-skill");
    let store = new_store(dir.path());
    let catalog = default_catalog(store.clone(), dir.path().join("library"));
    let untrusted = new_workspace(&store, &project, "未信任", false);
    let snapshot = catalog.snapshot(Some(&untrusted.id)).unwrap();
    assert!(!snapshot.items.iter().any(|item| item.name == "pi-skill"));
    assert!(snapshot.diagnostics.iter().any(|item| item.code == "untrusted_workspace"));
    let trust = catalog
        .snapshot(Some(&untrusted.id))
        .unwrap()
        .diagnostics
        .iter()
        .any(|item| item.message.contains("尚未受信任"));
    assert!(trust);
    // 信任后同一目录可被发现。
    let mut trusted = untrusted.clone();
    trusted.trusted = true;
    let catalog2 = default_catalog(store.clone(), dir.path().join("library"));
    let discovery = catalog2.skill_catalog().discover(Some(&trusted));
    assert!(discovery.skills.iter().any(|skill| skill.name == "pi-skill"));
}

#[test]
fn catalog_snapshot_defaults_extra_fields_for_serde_compat() {
    let snapshot = just_catalog::CatalogSnapshot::default();
    assert!(snapshot.custom_global_roots.is_empty());
    assert!(snapshot.refreshed_at.is_none());
    let _ = Workspace {
        id: "w".into(),
        path: ".".into(),
        display_name: "w".into(),
        trusted: true,
        pinned: false,
        last_opened_at: None,
        color: None,
        icon: None,
    };
}
