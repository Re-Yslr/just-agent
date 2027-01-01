mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{new_store, new_workspace};
use just_catalog::{
    Catalog, HttpServerConfig, MapSecrets, McpServerDraft, McpTransport, Override, Scope, StdioServerConfig,
    StubConnector,
};
use just_contracts::CapabilityKind;

fn write_skill(root: &Path, name: &str, extra: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description.\n{extra}---\n# {name}\n"),
    )
    .unwrap();
}

fn stdio_draft(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Stdio(StdioServerConfig {
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<BTreeMap<_, _>>(),
            cwd: None,
        }),
    }
}

fn http_draft(name: &str, url: &str, headers: &[(&str, &str)]) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Http(HttpServerConfig {
            url: url.to_string(),
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<BTreeMap<_, _>>(),
            oauth: None,
            auth: None,
        }),
    }
}

fn skill_id(catalog: &Catalog, workspace: Option<&str>, name: &str, global: bool) -> String {
    let snapshot = catalog.snapshot(workspace).unwrap();
    snapshot
        .items
        .iter()
        .find(|item| {
            item.kind == CapabilityKind::Skill
                && item.name == name
                && matches!(item.scope, Scope::Global) == global
        })
        .unwrap_or_else(|| panic!("missing skill {name} global={global}"))
        .id
        .clone()
}

#[test]
fn runtime_skill_bindings_only_return_enabled_effective_winners() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "alpha", "");
    write_skill(&library, "hidden", "disable-model-invocation: true\n");
    write_skill(&library, "manual-only", "user-invocable: false\n");
    write_skill(&library, "dormant", "");
    let project = dir.path().join("project");
    write_skill(&project.join(".agents/skills"), "alpha", "# workspace alpha\n");
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &project, "项目", true);
    let secrets = Arc::new(MapSecrets::new([("UNUSED", "x")]));
    let catalog =
        Catalog::with_dependencies(store.clone(), library.clone(), Arc::new(StubConnector::new()), secrets);

    // 默认全关：不返回任何绑定。
    let snapshot = catalog.snapshot(None).unwrap();
    assert!(snapshot.items.iter().all(|item| !item.enabled()));
    assert!(catalog.runtime_skill_bindings(None).unwrap().is_empty());
    assert!(catalog.runtime_skill_bindings(Some(&workspace.id)).unwrap().is_empty());

    let alpha_global = skill_id(&catalog, None, "alpha", true);
    let hidden = skill_id(&catalog, None, "hidden", true);
    let manual = skill_id(&catalog, None, "manual-only", true);
    catalog.set_capability_enabled_at(&alpha_global, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&hidden, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&manual, &Scope::Global, Some(true)).unwrap();

    let global_bindings = catalog.runtime_skill_bindings(None).unwrap();
    let names: Vec<&str> = global_bindings.iter().map(|binding| binding.name.as_str()).collect();
    assert_eq!(names, vec!["alpha", "hidden", "manual-only"], "disabled/dormant excluded");
    let alpha = global_bindings.iter().find(|binding| binding.name == "alpha").unwrap();
    assert!(alpha.entry_path.is_absolute());
    assert_eq!(alpha.entry_path, library.join("alpha").join("SKILL.md"));
    let hidden_binding = global_bindings.iter().find(|binding| binding.name == "hidden").unwrap();
    assert!(!hidden_binding.model_invocable);
    assert!(hidden_binding.user_invocable);
    let manual_binding = global_bindings.iter().find(|binding| binding.name == "manual-only").unwrap();
    assert!(manual_binding.model_invocable);
    assert!(!manual_binding.user_invocable);

    // 工作区同名技能覆盖全局：workspace 上下文中即使全局显式开启，也只认工作区同名项。
    let ws_snapshot = catalog.snapshot(Some(&workspace.id)).unwrap();
    let ws_alpha = ws_snapshot
        .items
        .iter()
        .find(|item| {
            item.kind == CapabilityKind::Skill && item.scope == Scope::Workspace(workspace.id.clone())
        })
        .unwrap();
    assert!(ws_alpha.overrides_global);
    let alpha_global_item = ws_snapshot.items.iter().find(|item| item.id == alpha_global).unwrap();
    assert!(alpha_global_item.overridden_by_workspace);
    let ws_bindings = catalog.runtime_skill_bindings(Some(&workspace.id)).unwrap();
    assert!(
        !ws_bindings.iter().any(|binding| binding.name == "alpha"),
        "workspace capability shadows global and is disabled by default"
    );
    // 删除工作区同名技能后，全局 alpha 重新成为胜出者。
    fs::remove_dir_all(project.join(".agents/skills/alpha")).unwrap();
    let restored = catalog.runtime_skill_bindings(Some(&workspace.id)).unwrap();
    let alpha = restored.iter().find(|binding| binding.name == "alpha").unwrap();
    assert_eq!(alpha.entry_path, library.join("alpha").join("SKILL.md"));
    assert!(store.get_capability(&ws_alpha.id).is_err(), "orphan workspace capability pruned");
}

#[test]
fn workspace_alpha_wins_when_enabled_and_can_be_disabled_at_workspace_layer() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "alpha", "");
    let project = dir.path().join("project");
    write_skill(&project.join(".agents/skills"), "alpha", "# workspace alpha\n");
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &project, "项目", true);
    let catalog = Catalog::with_dependencies(
        store,
        library.clone(),
        Arc::new(StubConnector::new()),
        Arc::new(MapSecrets::default()),
    );
    let snapshot = catalog.snapshot(Some(&workspace.id)).unwrap();
    let global_alpha = snapshot
        .items
        .iter()
        .find(|item| {
            item.kind == CapabilityKind::Skill && item.name == "alpha" && item.scope == Scope::Global
        })
        .unwrap()
        .id
        .clone();
    let ws_alpha = snapshot
        .items
        .iter()
        .find(|item| {
            item.kind == CapabilityKind::Skill && item.name == "alpha" && item.scope != Scope::Global
        })
        .unwrap()
        .id
        .clone();
    catalog.set_capability_enabled_at(&global_alpha, &Scope::Global, Some(true)).unwrap();
    // 只启用工作区同名项（全局显式 On，同时也可通过 workspace 层显式 On）。
    catalog.set_capability_enabled_at(&ws_alpha, &Scope::Global, Some(true)).unwrap();
    let bindings = catalog.runtime_skill_bindings(Some(&workspace.id)).unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].name, "alpha");
    assert_eq!(bindings[0].entry_path, project.join(".agents/skills/alpha").join("SKILL.md"));
    assert_ne!(bindings[0].entry_path, library.join("alpha").join("SKILL.md"));
    // 全局上下文仍只看到全局 alpha。
    let global_bindings = catalog.runtime_skill_bindings(None).unwrap();
    assert_eq!(global_bindings.len(), 1);
    assert_eq!(global_bindings[0].entry_path, library.join("alpha").join("SKILL.md"));
    // 工作区显式关闭优先于全局显式开启。
    catalog
        .set_capability_enabled_at(&ws_alpha, &Scope::Workspace(workspace.id.clone()), Some(false))
        .unwrap();
    assert!(catalog.runtime_skill_bindings(Some(&workspace.id)).unwrap().is_empty());
    assert_eq!(
        catalog.explicit_override(&ws_alpha, &Scope::Workspace(workspace.id.clone())).unwrap(),
        Override::Off
    );
}

#[test]
fn runtime_mcp_servers_are_effective_winners_and_keep_var_references_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let store = new_store(dir.path());
    let workspace = new_workspace(&store, &dir.path().join("ws"), "WS", true);
    let secrets =
        Arc::new(MapSecrets::new([("DOCS_TOKEN", "super-secret-docs"), ("WS_TOKEN", "ws-secret-token")]));
    let catalog = Catalog::with_dependencies(store.clone(), library, Arc::new(StubConnector::new()), secrets);
    let global = catalog
        .add_mcp_server(
            None,
            stdio_draft("Docs", "npx", &["-y", "docs-mcp"], &[("DOCS_TOKEN", "$DOCS_TOKEN")]),
        )
        .unwrap();
    let workspace_server = catalog
        .add_mcp_server(
            Some(&workspace.id),
            http_draft("docs", "http://127.0.0.1:9/mcp", &[("Authorization", "Bearer ${WS_TOKEN}")]),
        )
        .unwrap();
    // 默认关：都不返回。
    assert!(catalog.runtime_mcp_servers(None).unwrap().is_empty());
    assert!(catalog.runtime_mcp_servers(Some(&workspace.id)).unwrap().is_empty());
    catalog.set_capability_enabled_at(&global.id, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&workspace_server.id, &Scope::Global, Some(true)).unwrap();

    let global_bindings = catalog.runtime_mcp_servers(None).unwrap();
    assert_eq!(global_bindings.len(), 1);
    assert_eq!(global_bindings[0].name, "docs", "normalized pi-safe name");
    assert_eq!(global_bindings[0].config["type"], "stdio");
    assert_eq!(global_bindings[0].config["command"], "npx");
    assert_eq!(global_bindings[0].config["env"]["DOCS_TOKEN"], "$DOCS_TOKEN", "$VAR preserved");
    let global_text = global_bindings[0].config.to_string();
    assert!(!global_text.contains("super-secret-docs"), "no resolved secret in config: {global_text}");

    let ws_bindings = catalog.runtime_mcp_servers(Some(&workspace.id)).unwrap();
    assert_eq!(ws_bindings.len(), 1, "workspace wins by normalized name, no duplicate");
    assert_eq!(ws_bindings[0].name, "docs");
    assert_eq!(ws_bindings[0].config["type"], "streamable-http");
    assert_eq!(ws_bindings[0].config["url"], "http://127.0.0.1:9/mcp");
    assert_eq!(ws_bindings[0].config["headers"]["Authorization"], "Bearer ${WS_TOKEN}");
    let ws_text = ws_bindings[0].config.to_string();
    assert!(!ws_text.contains("ws-secret-token"), "no resolved secret in config: {ws_text}");
    assert!(!ws_text.contains("super-secret-docs"));
    // 拒绝明文密钥写入（校验仍然生效）。
    let rejected = catalog.add_mcp_server(
        None,
        http_draft("leaky", "http://127.0.0.1:9/mcp", &[("Authorization", "Bearer plaintext-token")]),
    );
    assert!(rejected.is_err(), "plaintext secret must be rejected");
    assert!(
        store
            .get_app_setting(&format!("{}{}", just_catalog::MCP_SETTING_PREFIX, workspace_server.id))
            .is_ok()
    );
    // 关闭全局服务器后全局上下文为空；工作区上下文仍返回工作区胜出项。
    catalog.set_capability_enabled_at(&global.id, &Scope::Global, Some(false)).unwrap();
    assert!(catalog.runtime_mcp_servers(None).unwrap().is_empty());
    let ws_after = catalog.runtime_mcp_servers(Some(&workspace.id)).unwrap();
    assert_eq!(ws_after.len(), 1);
    assert_eq!(ws_after[0].config["type"], "streamable-http");
}
