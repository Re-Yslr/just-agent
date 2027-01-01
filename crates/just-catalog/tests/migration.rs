mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{new_store, new_workspace};
use just_catalog::{
    Catalog, MapSecrets, PiMigrationSources, Scope, SkillLocation, StubConnector,
    plan_pi_migration_from_sources,
};
use just_contracts::{CapabilityKind, Override};

fn write_skill(root: &Path, relative: &str, name: &str, extra: &str) {
    let dir = root.join(relative);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description.\n{extra}---\n# {name}\n"),
    )
    .unwrap();
}

fn write_json(path: &Path, value: serde_json::Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: just_store::SqliteStore,
    _project: tempfile::TempDir,
    trusted: just_contracts::Workspace,
    pi_skills: std::path::PathBuf,
    user_agents: std::path::PathBuf,
    global_mcp: std::path::PathBuf,
    project_mcp: std::path::PathBuf,
    sources: PiMigrationSources,
    original_global_mcp: String,
    original_project_mcp: String,
}

fn build_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let store = new_store(dir.path());
    let project = tempfile::tempdir().unwrap();
    let trusted = new_workspace(&store, project.path(), "项目", true);
    let untrusted_root = dir.path().join("untrusted-project");
    fs::create_dir_all(&untrusted_root).unwrap();
    let untrusted =
        store.create_workspace(untrusted_root.to_string_lossy().as_ref(), "未信任", false).unwrap();

    let pi_agent = dir.path().join("pi-agent");
    let pi_skills = pi_agent.join("skills");
    let user_agents = dir.path().join("user-agents/skills");
    write_skill(&pi_skills, "pi-one", "pi-one", "");
    write_skill(&pi_skills, "pi-two", "pi-two", "disable-model-invocation: true\n");
    write_skill(&user_agents, "user-one", "user-one", "");
    write_skill(&project.path().join(".pi/skills"), "proj-skill", "proj-skill", "");
    write_skill(&project.path().join(".agents/skills"), "agents-skill", "agents-skill", "");
    write_skill(&untrusted_root.join(".pi/skills"), "untrusted-skill", "untrusted-skill", "");

    let global_mcp = pi_agent.join("mcp.json");
    write_json(
        &global_mcp,
        serde_json::json!({
            "mcpServers": {
                "docs": {
                    "command": "npx",
                    "args": ["-y", "docs-mcp"],
                    "env": { "DOCS_TOKEN": "${DOCS_TOKEN}" },
                    "description": "Docs server"
                },
                "remote": {
                    "url": "https://example.test/mcp",
                    "headers": { "Authorization": "Bearer ${REMOTE_TOKEN}" }
                },
                "disabled": { "command": "node", "args": ["disabled.js"], "enabled": false },
                "override-only": { "enabled": false },
                "bad-secret": {
                    "url": "https://example.test/mcp",
                    "headers": { "Authorization": "Bearer literal-token" }
                }
            }
        }),
    );
    let project_mcp = project.path().join(".pi/mcp.json");
    write_json(
        &project_mcp,
        serde_json::json!({
            "mcpServers": {
                "docs": { "command": "node", "args": ["local-docs.js"] },
                "local": { "url": "http://127.0.0.1:7777/mcp" }
            }
        }),
    );
    write_json(
        &untrusted_root.join(".pi/mcp.json"),
        serde_json::json!({ "mcpServers": { "untrusted-mcp": { "command": "node" } } }),
    );

    let original_global_mcp = fs::read_to_string(&global_mcp).unwrap();
    let original_project_mcp = fs::read_to_string(&project_mcp).unwrap();
    let sources = PiMigrationSources {
        global_skill_roots: vec![
            (pi_skills.clone(), "pi 全局技能".to_string()),
            (user_agents.clone(), "用户 .agents/skills".to_string()),
        ],
        global_mcp_json: Some(global_mcp.clone()),
        workspaces: vec![trusted.clone(), untrusted.clone()],
    };
    Fixture {
        _dir: dir,
        store,
        _project: project,
        trusted,
        pi_skills,
        user_agents,
        global_mcp,
        project_mcp,
        sources,
        original_global_mcp,
        original_project_mcp,
    }
}

fn catalog_for(fixture: &Fixture) -> Catalog {
    Catalog::with_dependencies(
        fixture.store.clone(),
        fixture._dir.path().join("library"),
        Arc::new(StubConnector::new()),
        Arc::new(MapSecrets::default()),
    )
    .with_external_skill_root(&fixture.pi_skills, SkillLocation::PiAgentSkills)
    .with_external_skill_root(&fixture.user_agents, SkillLocation::UserAgentsSkills)
}

#[test]
fn plan_lists_pi_skills_mcp_sources_and_skips_untrusted_or_invalid_entries() {
    let fixture = build_fixture();
    let plan = plan_pi_migration_from_sources(&fixture.sources);
    let skill_names: Vec<&str> = plan.skills.iter().map(|skill| skill.name.as_str()).collect();
    for expected in ["pi-one", "pi-two", "user-one", "proj-skill", "agents-skill"] {
        assert!(skill_names.contains(&expected), "missing {expected}: {skill_names:?}");
    }
    assert!(!skill_names.contains(&"untrusted-skill"), "untrusted workspace not scanned");
    assert_eq!(skill_names.len(), 5);
    let pi_two = plan.skills.iter().find(|skill| skill.name == "pi-two").unwrap();
    assert!(!pi_two.model_invocable);
    assert!(pi_two.user_invocable);
    assert_eq!(pi_two.workspace_id, None);
    assert_eq!(pi_two.capability_key, "pi-two");
    assert!(pi_two.source_label.contains("pi 全局"));
    assert!(pi_two.entry_path.is_absolute());
    let proj = plan.skills.iter().find(|skill| skill.name == "proj-skill").unwrap();
    assert_eq!(proj.workspace_id.as_deref(), Some(fixture.trusted.id.as_str()));
    assert_eq!(proj.capability_key, format!("proj-skill@{}", fixture.trusted.id));
    assert!(proj.source_label.contains("项目"));
    let user = plan.skills.iter().find(|skill| skill.name == "user-one").unwrap();
    assert!(user.source_label.contains("用户"));

    let mcp_names: Vec<&str> = plan.mcp_servers.iter().map(|mcp| mcp.name.as_str()).collect();
    assert_eq!(mcp_names.len(), 5, "global docs/remote/disabled + project docs/local: {mcp_names:?}");
    assert!(!mcp_names.contains(&"bad-secret"));
    assert!(!mcp_names.contains(&"override-only"));
    assert!(!mcp_names.contains(&"untrusted-mcp"));
    let disabled = plan.mcp_servers.iter().find(|mcp| mcp.name == "disabled").unwrap();
    assert!(!disabled.enabled_in_pi);
    assert_eq!(disabled.workspace_id, None);
    let remote = plan.mcp_servers.iter().find(|mcp| mcp.name == "remote").unwrap();
    let remote_config = remote.draft.to_pi_json();
    assert_eq!(remote_config["headers"]["Authorization"], "Bearer ${REMOTE_TOKEN}");
    let global_docs =
        plan.mcp_servers.iter().find(|mcp| mcp.name == "docs" && mcp.workspace_id.is_none()).unwrap();
    assert_eq!(global_docs.description, "Docs server");
    let global_docs_config = global_docs.draft.to_pi_json();
    assert_eq!(global_docs_config["env"]["DOCS_TOKEN"], "${DOCS_TOKEN}", "$VAR preserved");
    assert_eq!(global_docs_config["command"], "npx");
    assert_eq!(global_docs_config["description"], "Docs server");
    let project_docs =
        plan.mcp_servers.iter().find(|mcp| mcp.name == "docs" && mcp.workspace_id.is_some()).unwrap();
    assert_eq!(project_docs.workspace_id.as_deref(), Some(fixture.trusted.id.as_str()));
    assert!(plan.diagnostics.iter().any(|item| item.contains("bad-secret")), "{:?}", plan.diagnostics);
    assert!(
        plan.diagnostics.iter().any(|item| item.contains("只接受纯环境变量引用")),
        "{:?}",
        plan.diagnostics
    );
    // 默认勾选全部技能与 pi 中启用的 MCP；pi 中已停用的 MCP 不在默认选择里。
    let default_selection = plan.default_selection();
    assert_eq!(default_selection.len(), 5 + 4);
    let disabled_id = "mcp:global:disabled".to_string();
    assert!(!default_selection.contains(&disabled_id));
    assert!(!plan.is_empty());
}

#[test]
fn apply_enables_skills_imports_mcp_preserves_pi_files_and_is_idempotent() {
    let fixture = build_fixture();
    let catalog = catalog_for(&fixture);
    assert!(!catalog.migration_completed().unwrap());
    let plan = plan_pi_migration_from_sources(&fixture.sources);
    let selection = plan.default_selection();
    let report = catalog.apply_pi_migration(&plan, &selection).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.skills_enabled.len(), 5);
    assert_eq!(report.mcp_imported.len(), 4);
    assert_eq!(report.mcp_enabled_existing.len(), 0);
    assert!(catalog.migration_completed().unwrap());

    // 写入全局显式 On + capability。
    let capabilities = fixture.store.list_capabilities_by_kind(CapabilityKind::Skill).unwrap();
    let capability_names: Vec<&str> = capabilities.iter().map(|item| item.name.as_str()).collect();
    let project_key = |name: &str| format!("{name}@{}", fixture.trusted.id);
    let expected_names = [
        "pi-one".to_string(),
        "pi-two".to_string(),
        "user-one".to_string(),
        project_key("proj-skill"),
        project_key("agents-skill"),
    ];
    for expected in &expected_names {
        assert!(capability_names.contains(&expected.as_str()), "{capability_names:?}");
    }
    for capability in &capabilities {
        assert_eq!(
            catalog.explicit_override(&capability.id, &Scope::Global).unwrap(),
            Override::On,
            "global explicit On for {}",
            capability.name
        );
        assert!(Path::new(&capability.source_path).is_file());
    }

    // 运行时绑定真实生效：全局 3 个 + 项目 2 个（通过全局显式 On）。
    let ws_bindings = catalog.runtime_skill_bindings(Some(&fixture.trusted.id)).unwrap();
    let names: Vec<&str> = ws_bindings.iter().map(|binding| binding.name.as_str()).collect();
    assert_eq!(names, vec!["agents-skill", "pi-one", "pi-two", "proj-skill", "user-one"]);
    let pi_two = ws_bindings.iter().find(|binding| binding.name == "pi-two").unwrap();
    assert!(!pi_two.model_invocable && pi_two.user_invocable);
    let global_bindings = catalog.runtime_skill_bindings(None).unwrap();
    let global_names: Vec<&str> = global_bindings.iter().map(|binding| binding.name.as_str()).collect();
    assert_eq!(global_names, vec!["pi-one", "pi-two", "user-one"]);

    // MCP 导入（保留 $VAR）并由全局 On 启用。
    let servers = catalog.list_mcp_servers(Some(&fixture.trusted.id)).unwrap();
    assert_eq!(servers.len(), 4, "docs/remote global + docs/local project: {servers:?}");
    assert!(!servers.iter().any(|server| server.draft.name == "disabled"));
    let runtime_servers = catalog.runtime_mcp_servers(Some(&fixture.trusted.id)).unwrap();
    let server_names: Vec<&str> = runtime_servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(server_names, vec!["docs", "local", "remote"]);
    let docs = runtime_servers.iter().find(|server| server.name == "docs").unwrap();
    assert_eq!(docs.config["command"], "node", "workspace docs shadows global docs");
    assert_eq!(docs.config["args"][0], "local-docs.js");
    let remote = runtime_servers.iter().find(|server| server.name == "remote").unwrap();
    assert_eq!(remote.config["headers"]["Authorization"], "Bearer ${REMOTE_TOKEN}");
    let local = runtime_servers.iter().find(|server| server.name == "local").unwrap();
    assert_eq!(local.config["url"], "http://127.0.0.1:7777/mcp");
    let global_servers = catalog.runtime_mcp_servers(None).unwrap();
    let global_docs = global_servers.iter().find(|server| server.name == "docs").unwrap();
    assert_eq!(global_docs.config["env"]["DOCS_TOKEN"], "${DOCS_TOKEN}");

    // pi 原文件没有被删除或改写。
    assert_eq!(fs::read_to_string(&fixture.global_mcp).unwrap(), fixture.original_global_mcp);
    assert_eq!(fs::read_to_string(&fixture.project_mcp).unwrap(), fixture.original_project_mcp);
    assert!(fixture.pi_skills.join("pi-one/SKILL.md").is_file());

    // 再应用一次（包含 pi 中停用的 MCP）：技能与已有 MCP 不重复创建，配置不被覆盖。
    let all_ids: Vec<String> = plan
        .skills
        .iter()
        .map(|skill| skill.id.clone())
        .chain(plan.mcp_servers.iter().map(|mcp| mcp.id.clone()))
        .collect();
    let second = catalog.apply_pi_migration(&plan, &all_ids).unwrap();
    assert!(second.errors.is_empty(), "{:?}", second.errors);
    assert_eq!(second.skills_enabled.len(), 5);
    assert_eq!(second.mcp_imported, vec!["disabled"], "only the pi-disabled server is newly imported");
    assert_eq!(second.mcp_enabled_existing.len(), 4);
    assert_eq!(catalog.list_mcp_servers(Some(&fixture.trusted.id)).unwrap().len(), 5);
    let third = catalog.apply_pi_migration(&plan, &all_ids).unwrap();
    assert!(third.mcp_imported.is_empty());
    assert_eq!(third.mcp_enabled_existing.len(), 5);
    assert_eq!(catalog.list_mcp_servers(Some(&fixture.trusted.id)).unwrap().len(), 5);
    assert_eq!(fixture.store.list_capabilities_by_kind(CapabilityKind::Skill).unwrap().len(), 5);
    // pi 文件仍然保持原样。
    assert_eq!(fs::read_to_string(&fixture.global_mcp).unwrap(), fixture.original_global_mcp);
}

#[test]
fn partial_selection_and_skip_only_apply_requested_items_and_write_flag() {
    let fixture = build_fixture();
    let plan = plan_pi_migration_from_sources(&fixture.sources);
    let catalog = catalog_for(&fixture);
    let selected_skill = plan.skills.iter().find(|skill| skill.name == "pi-one").unwrap().id.clone();
    let selected_mcp = plan
        .mcp_servers
        .iter()
        .find(|mcp| mcp.name == "docs" && mcp.workspace_id.is_none())
        .unwrap()
        .id
        .clone();
    let report = catalog.apply_pi_migration(&plan, &[selected_skill, selected_mcp]).unwrap();
    assert!(report.errors.is_empty());
    assert_eq!(report.skills_enabled, vec!["pi-one"]);
    assert_eq!(report.mcp_imported, vec!["docs"]);
    assert!(catalog.migration_completed().unwrap());
    assert_eq!(fixture.store.list_capabilities_by_kind(CapabilityKind::Skill).unwrap().len(), 1);
    assert_eq!(catalog.list_mcp_servers(None).unwrap().len(), 1);
    let bindings = catalog.runtime_skill_bindings(None).unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].name, "pi-one");

    // 跳过：只写标志，不导入任何内容。
    let fixture2 = build_fixture();
    let catalog2 = catalog_for(&fixture2);
    assert!(!catalog2.migration_completed().unwrap());
    catalog2.skip_pi_migration().unwrap();
    assert!(catalog2.migration_completed().unwrap());
    assert!(fixture2.store.list_capabilities_by_kind(CapabilityKind::Skill).unwrap().is_empty());
    assert!(catalog2.list_mcp_servers(None).unwrap().is_empty());
}
