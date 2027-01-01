mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{default_catalog, new_store, new_workspace};
use just_catalog::{
    CapabilityKind, Catalog, Connector, MapSecrets, McpConnectionState, McpServerDraft, McpToolSummary,
    McpTransport, Override, Scope, ServiceError, SkillLocation, StdioServerConfig, StubConnector,
};

fn write_skill(root: &Path, name: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description.\n---\n# {name}\n"),
    )
    .unwrap();
}

fn write_skill_md(dir: &Path, name: &str) -> std::path::PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{name}.md"));
    fs::write(
        &path,
        format!("---\nname: {name}\ndescription: {name} markdown description.\n---\n# {name}\n"),
    )
    .unwrap();
    path
}

fn build_stored_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, text) in entries {
        let data = text.as_bytes();
        let crc = crc32fast::hash(data);
        let local_offset = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn stdio_draft(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Stdio(StdioServerConfig {
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
            cwd: None,
        }),
    }
}

#[test]
fn install_skills_to_target_scope_aggregates_all_items_and_keeps_scoped_mcp_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "A", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "B", true);
    let ws_untrusted = new_workspace(&store, &dir.path().join("ws-u"), "U", false);
    let catalog = default_catalog(store.clone(), library.clone());

    let source_dir = dir.path().join("src/dir-skill");
    write_skill(&dir.path().join("src"), "dir-skill");
    let source_md = write_skill_md(&dir.path().join("src"), "md-skill");
    let zip_path = dir.path().join("src/bundle.zip");
    fs::write(
        &zip_path,
        build_stored_zip(&[(
            "zip-skill/SKILL.md",
            "---\nname: zip-skill\ndescription: zip description.\n---\n# zip\n",
        )]),
    )
    .unwrap();

    // 安装到受信工作区 A / B 与全局。
    let md = catalog.install_skill_markdown(&source_md, &Scope::Workspace(ws_a.id.clone())).unwrap();
    assert_eq!(md.scope, Scope::Workspace(ws_a.id.clone()));
    assert!(dir.path().join("ws-a/.agents/skills/md-skill.md").is_file());
    let dir_entry = catalog.install_skill_directory(&source_dir, &Scope::Workspace(ws_b.id.clone())).unwrap();
    assert_eq!(dir_entry.scope, Scope::Workspace(ws_b.id.clone()));
    assert!(dir.path().join("ws-b/.agents/skills/dir-skill/SKILL.md").is_file());
    let zip_entries = catalog.install_skill_zip(&zip_path, &Scope::Workspace(ws_a.id.clone())).unwrap();
    assert_eq!(zip_entries.len(), 1);
    assert!(dir.path().join("ws-a/.agents/skills/zip-skill/SKILL.md").is_file());
    let global_md = write_skill_md(&dir.path().join("src-global"), "global-skill");
    let global_entry = catalog.install_skill_markdown(&global_md, &Scope::Global).unwrap();
    assert_eq!(global_entry.scope, Scope::Global);
    assert!(library.join("global-skill.md").is_file());

    // 未信任工作区拒绝；同目标重名冲突。
    let untrusted =
        catalog.install_skill_markdown(&source_md, &Scope::Workspace(ws_untrusted.id.clone())).unwrap_err();
    assert!(matches!(untrusted, ServiceError::PermissionDenied { .. }));
    let conflict =
        catalog.install_skill_markdown(&source_md, &Scope::Workspace(ws_a.id.clone())).unwrap_err();
    assert!(matches!(conflict, ServiceError::Conflict { .. }));

    // 快照：技能按工作区过滤；MCP 聚合所有作用域；all_items/all_groups 跨工作区。
    let docs = catalog.add_mcp_server(None, stdio_draft("docs", "npx", &["docs-mcp"], &[])).unwrap();
    let repo =
        catalog.add_mcp_server(Some(&ws_a.id), stdio_draft("repo-tools", "node", &["repo.js"], &[])).unwrap();
    let win =
        catalog.add_mcp_server(Some(&ws_b.id), stdio_draft("win-build", "node", &["win.js"], &[])).unwrap();
    let ws_group = catalog.create_group("A 专属", "", Scope::Workspace(ws_a.id.clone())).unwrap();
    let global_group = catalog.create_group("全局组", "", Scope::Global).unwrap();

    let snapshot_global = catalog.snapshot(None).unwrap();
    let skill_names = |snapshot: &just_catalog::CatalogSnapshot| -> Vec<String> {
        snapshot.items.iter().filter(|i| i.kind == CapabilityKind::Skill).map(|i| i.name.clone()).collect()
    };
    let mcp_names = |snapshot: &just_catalog::CatalogSnapshot| -> Vec<String> {
        snapshot.items.iter().filter(|i| i.kind == CapabilityKind::Mcp).map(|i| i.name.clone()).collect()
    };
    assert_eq!(skill_names(&snapshot_global), vec!["global-skill"]);
    assert_eq!(mcp_names(&snapshot_global), vec!["docs", "repo-tools", "win-build"]);
    let snapshot_a = catalog.snapshot(Some(&ws_a.id)).unwrap();
    let mut names_a = skill_names(&snapshot_a);
    names_a.sort();
    assert_eq!(names_a, vec!["global-skill", "md-skill", "zip-skill"]);
    assert_eq!(mcp_names(&snapshot_a), vec!["docs", "repo-tools", "win-build"]);
    // all_items 包含 A/B/全局全部技能 + 全部 MCP。
    let mut all_skill_names: Vec<String> = snapshot_a
        .all_items
        .iter()
        .filter(|i| i.kind == CapabilityKind::Skill)
        .map(|i| i.name.clone())
        .collect();
    all_skill_names.sort();
    all_skill_names.dedup();
    assert_eq!(all_skill_names, vec!["dir-skill", "global-skill", "md-skill", "zip-skill"]);
    // all_groups 包含全局与工作区组。
    assert!(snapshot_a.all_groups.iter().any(|g| g.id() == global_group.id()));
    assert!(snapshot_a.all_groups.iter().any(|g| g.id() == ws_group.id()));

    // 旧 list_mcp_servers 仍按工作区过滤；runtime 只取当前工作区适用项。
    assert_eq!(catalog.list_mcp_servers(None).unwrap().len(), 1);
    assert_eq!(catalog.list_mcp_servers(Some(&ws_a.id)).unwrap().len(), 2);
    catalog.set_capability_enabled_at(&docs.id, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&repo.id, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&win.id, &Scope::Global, Some(true)).unwrap();
    let runtime = catalog.runtime_mcp_servers(Some(&ws_a.id)).unwrap();
    let runtime_names: Vec<&str> = runtime.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(
        runtime_names,
        vec!["docs", "repo_tools"],
        "workspace B server must not leak into workspace A runtime"
    );

    // 显示插件/内置技能偏好持久化。
    assert!(catalog.show_plugin_skills());
    assert!(snapshot_global.show_plugin_skills);
    catalog.set_show_plugin_skills(false).unwrap();
    assert!(!catalog.show_plugin_skills());
    assert!(!catalog.snapshot(None).unwrap().show_plugin_skills);
    assert!(store.get_app_setting(just_catalog::SHOW_PLUGIN_SKILLS_KEY).is_ok());
}

#[test]
fn migrate_skill_copies_moves_and_rejects_readonly_or_same_scope() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "alpha");
    let plugin_root = dir.path().join("plugin-skills");
    write_skill(&plugin_root, "plugin-skill");
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "A", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "B", true);
    let catalog = default_catalog(store.clone(), library.clone())
        .with_external_skill_root(plugin_root, SkillLocation::AppDirectory);
    let snapshot = catalog.snapshot(None).unwrap();
    let alpha_global = snapshot
        .items
        .iter()
        .find(|i| i.kind == CapabilityKind::Skill && i.name == "alpha" && i.scope == Scope::Global)
        .unwrap()
        .id
        .clone();
    let plugin = snapshot.items.iter().find(|i| i.name == "plugin-skill").unwrap().id.clone();

    // 复制：全局 -> A，源保留。
    let copied = catalog.migrate_skill(&alpha_global, &Scope::Workspace(ws_a.id.clone()), false).unwrap();
    assert_eq!(copied.scope, Scope::Workspace(ws_a.id.clone()));
    assert!(library.join("alpha/SKILL.md").is_file());
    assert!(dir.path().join("ws-a/.agents/skills/alpha/SKILL.md").is_file());
    let snapshot_a = catalog.snapshot(Some(&ws_a.id)).unwrap();
    let alpha_a = snapshot_a
        .items
        .iter()
        .find(|i| i.name == "alpha" && i.scope == Scope::Workspace(ws_a.id.clone()))
        .unwrap()
        .id
        .clone();

    // 移动：A -> B，源删除且旧 capability 被清理。
    let moved = catalog.migrate_skill(&alpha_a, &Scope::Workspace(ws_b.id.clone()), true).unwrap();
    assert_eq!(moved.scope, Scope::Workspace(ws_b.id.clone()));
    assert!(!dir.path().join("ws-a/.agents/skills/alpha").exists());
    assert!(dir.path().join("ws-b/.agents/skills/alpha/SKILL.md").is_file());
    let snapshot_a = catalog.snapshot(Some(&ws_a.id)).unwrap();
    assert!(
        !snapshot_a.items.iter().any(|i| i.name == "alpha" && i.scope == Scope::Workspace(ws_a.id.clone()))
    );
    assert!(store.get_capability(&alpha_a).is_err(), "source capability pruned after move");
    let snapshot_b = catalog.snapshot(Some(&ws_b.id)).unwrap();
    assert!(
        snapshot_b.items.iter().any(|i| i.name == "alpha" && i.scope == Scope::Workspace(ws_b.id.clone()))
    );

    // 目标已有同名技能：冲突且源不动。
    let conflict =
        catalog.migrate_skill(&alpha_global, &Scope::Workspace(ws_b.id.clone()), true).unwrap_err();
    assert!(matches!(conflict, ServiceError::Conflict { .. }));
    assert!(library.join("alpha/SKILL.md").is_file());
    assert!(dir.path().join("ws-b/.agents/skills/alpha/SKILL.md").is_file());

    // 只读来源与同作用域拒绝。
    let readonly = catalog.migrate_skill(&plugin, &Scope::Workspace(ws_a.id.clone()), false).unwrap_err();
    assert!(matches!(readonly, ServiceError::PermissionDenied { .. }));
    let same = catalog.migrate_skill(&alpha_global, &Scope::Global, false).unwrap_err();
    assert!(matches!(same, ServiceError::InvalidInput { .. }));
}

#[test]
fn delete_skill_with_undo_restores_files_capability_groups_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "alpha");
    let plugin_root = dir.path().join("plugin-skills");
    write_skill(&plugin_root, "plugin-skill");
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "A", true);
    write_skill(&dir.path().join("ws-a/.agents/skills"), "beta");
    let catalog = default_catalog(store.clone(), library.clone())
        .with_external_skill_root(plugin_root, SkillLocation::AppDirectory);
    let snapshot = catalog.snapshot(Some(&ws_a.id)).unwrap();
    let alpha =
        snapshot.items.iter().find(|i| i.name == "alpha" && i.scope == Scope::Global).unwrap().id.clone();
    let beta = snapshot
        .items
        .iter()
        .find(|i| i.name == "beta" && i.scope == Scope::Workspace(ws_a.id.clone()))
        .unwrap()
        .id
        .clone();
    let plugin = snapshot.items.iter().find(|i| i.name == "plugin-skill").unwrap().id.clone();

    let group = catalog.create_group("撤销组", "", Scope::Global).unwrap();
    catalog.replace_group_members(group.id(), &[alpha.clone(), beta.clone()]).unwrap();
    catalog.set_capability_enabled_at(&alpha, &Scope::Global, Some(true)).unwrap();
    catalog.set_capability_enabled_at(&beta, &Scope::Workspace(ws_a.id.clone()), Some(false)).unwrap();

    // 删除应用库技能：文件与 capability 消失，组成员/覆盖暂存。
    let undo = catalog.delete_skill_with_undo(&alpha).unwrap();
    assert!(!library.join("alpha").exists());
    assert!(store.get_capability(&alpha).is_err());
    let group_mid = catalog.all_groups().unwrap().into_iter().find(|g| g.id() == group.id()).unwrap();
    assert!(!group_mid.members.contains(&alpha));
    assert!(store.get_app_setting(&format!("{}{}", just_catalog::SKILL_UNDO_PREFIX, undo.token)).is_ok());

    // 撤销：恢复同一 capability id、文件、组成员与 scope 覆盖。
    catalog.restore_deleted_skill(&undo.token).unwrap();
    assert!(library.join("alpha/SKILL.md").is_file());
    let restored = store.get_capability(&alpha).unwrap();
    assert_eq!(restored.name, "alpha");
    assert_eq!(catalog.explicit_override(&alpha, &Scope::Global).unwrap(), Override::On);
    let group_after = catalog.all_groups().unwrap().into_iter().find(|g| g.id() == group.id()).unwrap();
    assert!(group_after.members.contains(&alpha));
    // token 已消费。
    assert!(matches!(catalog.restore_deleted_skill(&undo.token).unwrap_err(), ServiceError::NotFound { .. }));

    // 删除/撤销工作区技能。
    let undo_beta = catalog.delete_skill_with_undo(&beta).unwrap();
    assert!(!dir.path().join("ws-a/.agents/skills/beta").exists());
    catalog.restore_deleted_skill(&undo_beta.token).unwrap();
    assert!(dir.path().join("ws-a/.agents/skills/beta/SKILL.md").is_file());
    assert_eq!(store.get_capability(&beta).unwrap().name, format!("beta@{}", ws_a.id));
    assert_eq!(catalog.explicit_override(&beta, &Scope::Workspace(ws_a.id.clone())).unwrap(), Override::Off);

    // 只读来源拒绝删除。
    let readonly = catalog.delete_skill_with_undo(&plugin).unwrap_err();
    assert!(matches!(readonly, ServiceError::PermissionDenied { .. }));

    // 还原冲突：删除后出现同名新技能 -> Conflict，且新技能保持。
    let undo_again = catalog.delete_skill_with_undo(&alpha).unwrap();
    let new_source = write_skill_md(&dir.path().join("new-alpha"), "alpha");
    let new_entry = catalog.add_skill_markdown(&new_source).unwrap();
    let conflict = catalog.restore_deleted_skill(&undo_again.token).unwrap_err();
    assert!(matches!(conflict, ServiceError::Conflict { .. }), "{conflict:?}");
    assert!(library.join("alpha.md").is_file(), "new skill stays in place");
    assert!(catalog.snapshot(None).unwrap().items.iter().any(|i| i.name == new_entry.name));
    assert!(!library.join("alpha/SKILL.md").exists(), "old snapshot not restored on conflict");
}

#[test]
fn test_mcp_draft_and_two_layer_tool_permissions_filter_runtime_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "A", true);
    let stub = Arc::new(StubConnector::new());
    stub.set_tools(
        "docs",
        vec![McpToolSummary::new("search", "Search docs"), McpToolSummary::new("write", "Write docs")],
    );
    stub.set_failure("broken", Some("连接被拒绝"));
    let connector: Arc<dyn Connector> = stub.clone();
    let catalog = Catalog::with_dependencies(
        store.clone(),
        library,
        connector,
        Arc::new(MapSecrets::new([("DOCS_TOKEN", "secret-value")])),
    );
    let draft = stdio_draft("docs", "npx", &["docs-mcp"], &[("DOCS_TOKEN", "$DOCS_TOKEN")]);

    // 草稿测试：连接成功且不落库。
    let status = catalog.test_mcp_draft(&draft).unwrap();
    assert_eq!(status.state, McpConnectionState::Connected);
    assert_eq!(status.tool_count, 2);
    assert_eq!(status.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["search", "write"]);
    assert!(catalog.list_mcp_servers(None).unwrap().is_empty());
    assert!(store.list_app_settings().unwrap().is_empty(), "draft test must not persist anything");
    // 连接失败如实落在状态里，不抛错也不落库。
    let broken = stdio_draft("broken", "npx", &["broken"], &[]);
    let failed = catalog.test_mcp_draft(&broken).unwrap();
    assert_eq!(failed.state, McpConnectionState::Failed);
    assert!(failed.last_error.as_deref().unwrap_or_default().contains("连接被拒绝"));
    // 无效草稿返回校验错误。
    let invalid = catalog.test_mcp_draft(&stdio_draft("bad", "", &[], &[])).unwrap_err();
    assert!(matches!(invalid, ServiceError::InvalidInput { .. }));

    // 保存服务器并连接，发现两个工具。
    let docs = catalog.add_mcp_server(None, draft).unwrap();
    let connected = catalog.test_mcp_connection(&docs.id).unwrap();
    assert_eq!(connected.tool_count, 2);
    assert_eq!(catalog.mcp_tool_permissions(&docs.id, None).unwrap().len(), 2);
    assert!(catalog.mcp_tool_permissions(&docs.id, None).unwrap().iter().all(|t| t.effective_enabled));

    // 启用服务器：默认所有工具启用。
    catalog.set_capability_enabled_at(&docs.id, &Scope::Global, Some(true)).unwrap();
    let runtime = catalog.runtime_mcp_tool_bindings(None).unwrap();
    assert_eq!(runtime.len(), 1);
    assert_eq!(runtime[0].allowed_tools, Some(vec!["search".to_string(), "write".to_string()]));
    assert!(runtime[0].disabled_tools.is_empty());

    // 全局显式禁用 write -> 生效禁用，运行时 allowed_tools 剔除。
    catalog.set_mcp_tool_enabled(&docs.id, &Scope::Global, "write", Some(false)).unwrap();
    assert!(!catalog.effective_mcp_tool_enabled(&docs.id, "write", None).unwrap());
    let runtime = catalog.runtime_mcp_tool_bindings(None).unwrap();
    assert_eq!(runtime[0].allowed_tools, Some(vec!["search".to_string()]));
    assert_eq!(runtime[0].disabled_tools, vec!["write".to_string()]);

    // 工作区 A 显式启用 write -> 覆盖全局 Off。
    catalog.set_mcp_tool_enabled(&docs.id, &Scope::Workspace(ws_a.id.clone()), "write", Some(true)).unwrap();
    assert!(catalog.effective_mcp_tool_enabled(&docs.id, "write", Some(&ws_a.id)).unwrap());
    let runtime_a = catalog.runtime_mcp_tool_bindings(Some(&ws_a.id)).unwrap();
    assert_eq!(runtime_a[0].allowed_tools, Some(vec!["search".to_string(), "write".to_string()]));
    assert!(runtime_a[0].disabled_tools.is_empty());

    // 工作区 A 显式禁用 search -> 覆盖默认启用。
    catalog
        .set_mcp_tool_enabled(&docs.id, &Scope::Workspace(ws_a.id.clone()), "search", Some(false))
        .unwrap();
    let runtime_a = catalog.runtime_mcp_tool_bindings(Some(&ws_a.id)).unwrap();
    assert_eq!(runtime_a[0].allowed_tools, Some(vec!["write".to_string()]));
    assert_eq!(runtime_a[0].disabled_tools, vec!["search".to_string()]);
    let permissions_a = catalog.mcp_tool_permissions(&docs.id, Some(&ws_a.id)).unwrap();
    let search = permissions_a.iter().find(|t| t.tool_name == "search").unwrap();
    assert_eq!(search.workspace_override, Override::Off);
    assert_eq!(search.global_override, Override::Inherit);
    assert!(!search.effective_enabled);
    let write = permissions_a.iter().find(|t| t.tool_name == "write").unwrap();
    assert_eq!(write.global_override, Override::Off);
    assert_eq!(write.workspace_override, Override::On);
    assert!(write.effective_enabled);

    // 清除工作区覆盖 -> 回落到全局（search 默认启用，write 全局 Off）。
    catalog.set_mcp_tool_enabled(&docs.id, &Scope::Workspace(ws_a.id.clone()), "write", None).unwrap();
    assert!(!catalog.effective_mcp_tool_enabled(&docs.id, "write", Some(&ws_a.id)).unwrap());
    catalog.set_mcp_tool_enabled(&docs.id, &Scope::Workspace(ws_a.id.clone()), "search", None).unwrap();
    assert!(catalog.effective_mcp_tool_enabled(&docs.id, "search", Some(&ws_a.id)).unwrap());
    let runtime_a = catalog.runtime_mcp_tool_bindings(Some(&ws_a.id)).unwrap();
    assert_eq!(runtime_a[0].allowed_tools, Some(vec!["search".to_string()]));

    // 服务器在工作区 A 被停用 -> 运行时不再返回。
    catalog.set_capability_enabled_at(&docs.id, &Scope::Workspace(ws_a.id.clone()), Some(false)).unwrap();
    assert!(catalog.runtime_mcp_tool_bindings(Some(&ws_a.id)).unwrap().is_empty());

    // 删除服务器同时清理工具权限记录。
    catalog.delete_mcp_server(&docs.id).unwrap();
    assert!(store.list_mcp_tool_overrides(&docs.id).unwrap().is_empty());
}
