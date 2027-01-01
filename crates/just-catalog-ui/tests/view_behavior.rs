use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use just_catalog::{
    CapabilityKind, Catalog, MapSecrets, McpConnectionState, McpServerDraft, McpToolSummary, McpTransport,
    Scope, ServiceError, SkillLocation, StdioServerConfig, StubConnector, Workspace,
};
use just_catalog_ui::{
    AddSkillKind, CatalogLayout, CatalogTab, CatalogUiHost, CatalogView, CatalogWorkspaceItem, DeleteOutcome,
    HostResult, McpCreateInput, McpDetailTab, McpRightMode, SkillMigrationOutcome, SkillMigrationRequest,
    SkillRightMode, SkillSourceFilter, ToggleLayer,
};
use just_store::SqliteStore;

fn write_skill(root: &Path, name: &str, extra: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description.\n{extra}---\n# {name}\n"),
    )
    .unwrap();
}

fn write_skill_md(dir: &Path, name: &str) -> std::path::PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{name}.md"));
    fs::write(&path, format!("---\nname: {name}\ndescription: {name} markdown skill.\n---\n# {name}\n"))
        .unwrap();
    path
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

struct FakeHost {
    catalog: Catalog,
    workspace: Mutex<Option<String>>,
    calls: Mutex<Vec<String>>,
    add_workspace_requests: AtomicUsize,
}

impl FakeHost {
    fn record(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn workspace(&self) -> Option<String> {
        self.workspace.lock().unwrap().clone()
    }

    fn snapshot(&self) -> HostResult {
        let workspace = self.workspace();
        Ok(Some(self.catalog.snapshot(workspace.as_deref())?))
    }

    fn has_workspace_config(&self, workspace: &Workspace) -> bool {
        let scope = Scope::Workspace(workspace.id.clone());
        self.catalog
            .all_groups()
            .map(|groups| groups.iter().any(|group| group.scope() == &scope))
            .unwrap_or(false)
            || self
                .catalog
                .list_mcp_servers(Some(&workspace.id))
                .map(|servers| servers.iter().any(|server| server.scope == scope))
                .unwrap_or(false)
    }
}

impl CatalogUiHost for FakeHost {
    fn back(&self) {
        self.record("back");
    }

    fn set_capability_enabled(
        &self,
        capability_id: &str,
        layer: ToggleLayer,
        enabled: Option<bool>,
    ) -> HostResult {
        let scope = match layer {
            ToggleLayer::Global => Scope::Global,
            ToggleLayer::Workspace => match self.workspace() {
                Some(id) => Scope::Workspace(id),
                None => return Err(ServiceError::invalid_input("当前没有选中的工作区")),
            },
        };
        self.catalog.set_capability_enabled_at(capability_id, &scope, enabled)?;
        self.snapshot()
    }

    fn set_capability_enabled_at(
        &self,
        capability_id: &str,
        scope: &Scope,
        enabled: Option<bool>,
    ) -> HostResult {
        self.record(format!("set_at:{capability_id}:{scope:?}:{enabled:?}"));
        self.catalog.set_capability_enabled_at(capability_id, scope, enabled)?;
        self.snapshot()
    }

    fn set_group_enabled(&self, group_id: &str, enabled: bool) -> HostResult {
        self.record(format!("group:{group_id}:{enabled}"));
        self.catalog.set_group_enabled(group_id, enabled)?;
        self.snapshot()
    }

    fn create_group(&self, name: &str, scope: Scope) -> HostResult {
        self.record(format!("create_group:{name}:{scope:?}"));
        self.catalog.create_group(name, "", scope)?;
        self.snapshot()
    }

    fn rename_group(&self, group_id: &str, new_name: &str) -> HostResult {
        self.record(format!("rename_group:{group_id}:{new_name}"));
        self.catalog.rename_group(group_id, new_name)?;
        self.snapshot()
    }

    fn replace_group_members(&self, group_id: &str, capability_ids: Vec<String>) -> HostResult {
        self.record(format!("members:{group_id}:{}", capability_ids.len()));
        self.catalog.replace_group_members(group_id, &capability_ids)?;
        self.snapshot()
    }

    fn delete_group(&self, group_id: &str) -> HostResult {
        self.record(format!("delete_group:{group_id}"));
        self.catalog.delete_group(group_id)?;
        self.snapshot()
    }

    fn save_mcp_server(&self, server_id: Option<&str>, draft: &McpServerDraft) -> HostResult {
        self.save_mcp_server_at(server_id, draft, &Scope::Global)
    }

    fn save_mcp_server_at(
        &self,
        server_id: Option<&str>,
        draft: &McpServerDraft,
        scope: &Scope,
    ) -> HostResult {
        self.record(format!("save_mcp:{server_id:?}:{}:{scope:?}", draft.name));
        match server_id {
            Some(id) => {
                self.catalog.update_mcp_server(id, draft.clone())?;
            }
            None => {
                let workspace = match scope {
                    Scope::Global => None,
                    Scope::Workspace(id) => Some(id.clone()),
                };
                self.catalog.add_mcp_server(workspace.as_deref(), draft.clone())?;
            }
        }
        self.snapshot()
    }

    fn delete_capability(&self, capability_id: &str) -> HostResult {
        self.record(format!("delete:{capability_id}"));
        let workspace = self.workspace();
        let snapshot = self.catalog.snapshot(workspace.as_deref())?;
        let Some(item) = snapshot.item(capability_id) else {
            return Err(ServiceError::not_found(format!("找不到目录条目 {capability_id}")));
        };
        match item.kind {
            CapabilityKind::Skill => self.catalog.delete_skill(capability_id)?,
            CapabilityKind::Mcp => self.catalog.delete_mcp_server(capability_id)?,
        }
        self.snapshot()
    }

    fn delete_skill_with_undo(&self, capability_id: &str) -> Result<DeleteOutcome, ServiceError> {
        self.record(format!("delete_undo:{capability_id}"));
        let undo = self.catalog.delete_skill_with_undo(capability_id)?;
        Ok(DeleteOutcome { snapshot: self.snapshot()?, undo_token: Some(undo.token), message: None })
    }

    fn restore_deleted_skill(&self, token: &str) -> HostResult {
        self.record(format!("restore:{token}"));
        self.catalog.restore_deleted_skill(token)?;
        self.snapshot()
    }

    fn import_skill(&self) -> HostResult {
        self.record("import_skill");
        Ok(None)
    }

    fn install_skill_from_path(&self, source_path: &str, target_scope: &Scope) -> HostResult {
        self.record(format!("install:{source_path}:{target_scope:?}"));
        let path = Path::new(source_path);
        if path.is_dir() {
            self.catalog.install_skill_directory(path, target_scope)?;
        } else {
            let lower = source_path.to_ascii_lowercase();
            if lower.ends_with(".zip") {
                self.catalog.install_skill_zip(path, target_scope)?;
            } else {
                self.catalog.install_skill_markdown(path, target_scope)?;
            }
        }
        let workspace = match target_scope {
            Scope::Global => None,
            Scope::Workspace(id) => Some(id.clone()),
        };
        Ok(Some(self.catalog.snapshot(workspace.as_deref())?))
    }

    fn pick_and_install_skill(&self, kind: AddSkillKind, target_scope: &Scope) -> HostResult {
        self.record(format!("pick:{kind:?}:{target_scope:?}"));
        Ok(None)
    }

    fn migrate_skills(
        &self,
        requests: &[SkillMigrationRequest],
    ) -> Result<Vec<SkillMigrationOutcome>, ServiceError> {
        self.record(format!("migrate:{}", requests.len()));
        let mut outcomes = Vec::new();
        for request in requests {
            let skill_name = self
                .catalog
                .store()
                .get_capability(&request.capability_id)
                .map(|cap| cap.name)
                .unwrap_or_default();
            match self.catalog.migrate_skill(
                &request.capability_id,
                &request.target_scope,
                request.move_source,
            ) {
                Ok(entry) => {
                    let new_capability_id = self
                        .catalog
                        .store()
                        .list_capabilities_by_kind(CapabilityKind::Skill)
                        .ok()
                        .and_then(|caps| caps.into_iter().find(|cap| cap.name == entry.capability_key()))
                        .map(|cap| cap.id);
                    outcomes.push(SkillMigrationOutcome {
                        skill_name: entry.name.clone(),
                        source_capability_id: request.capability_id.clone(),
                        target_scope: request.target_scope.clone(),
                        ok: true,
                        error: None,
                        new_capability_id,
                    });
                }
                Err(error) => outcomes.push(SkillMigrationOutcome {
                    skill_name,
                    source_capability_id: request.capability_id.clone(),
                    target_scope: request.target_scope.clone(),
                    ok: false,
                    error: Some(error.message().to_string()),
                    new_capability_id: None,
                }),
            }
        }
        Ok(outcomes)
    }

    fn test_connection(&self, capability_id: &str) -> HostResult {
        self.record(format!("test:{capability_id}"));
        self.catalog.test_mcp_connection(capability_id)?;
        self.snapshot()
    }

    fn test_mcp_draft(
        &self,
        draft: &McpServerDraft,
    ) -> Result<just_catalog::McpConnectionStatus, ServiceError> {
        self.record(format!("test_draft:{}", draft.name));
        self.catalog.test_mcp_draft(draft)
    }

    fn restart_server(&self, capability_id: &str) -> HostResult {
        self.record(format!("restart:{capability_id}"));
        self.catalog.restart_mcp_server(capability_id)?;
        self.snapshot()
    }

    fn set_mcp_tool_enabled(
        &self,
        capability_id: &str,
        scope: &Scope,
        tool_name: &str,
        enabled: Option<bool>,
    ) -> HostResult {
        self.record(format!("tool:{capability_id}:{scope:?}:{tool_name}:{enabled:?}"));
        self.catalog.set_mcp_tool_enabled(capability_id, scope, tool_name, enabled)?;
        self.snapshot()
    }

    fn mcp_tool_permissions(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<Vec<just_catalog::ToolPermissionRecord>, ServiceError> {
        self.catalog.mcp_tool_permissions(capability_id, workspace_id)
    }

    fn list_workspaces(&self) -> Vec<CatalogWorkspaceItem> {
        self.catalog
            .store()
            .list_workspaces()
            .unwrap_or_default()
            .into_iter()
            .map(|workspace| CatalogWorkspaceItem {
                id: workspace.id.clone(),
                name: workspace.display_name.clone(),
                path: workspace.path.clone(),
                trusted: workspace.trusted,
                has_workspace_config: self.has_workspace_config(&workspace),
            })
            .collect()
    }

    fn switch_workspace(&self, workspace_id: Option<String>) -> HostResult {
        self.record(format!("switch:{workspace_id:?}"));
        *self.workspace.lock().unwrap() = workspace_id;
        self.snapshot()
    }

    fn request_add_workspace(&self) -> HostResult {
        self.record("request_add_workspace");
        self.add_workspace_requests.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }

    fn refresh(&self, workspace_id: Option<String>) -> HostResult {
        self.record(format!("refresh:{workspace_id:?}"));
        self.catalog.refresh_all()?;
        Ok(Some(self.catalog.snapshot(workspace_id.as_deref())?))
    }

    fn set_show_plugin_skills(&self, show: bool) -> HostResult {
        self.record(format!("show_plugin:{show}"));
        self.catalog.set_show_plugin_skills(show)?;
        self.snapshot()
    }

    fn open_directory(&self, path: &str) {
        self.record(format!("open_dir:{path}"));
    }
}

struct World {
    _dir: tempfile::TempDir,
    host: Arc<FakeHost>,
    catalog: Catalog,
    workspace_a: Workspace,
    _workspace_b: Workspace,
    workspace_untrusted: Workspace,
}

fn build_world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    write_skill(&library, "alpha", "");
    write_skill(&library, "hidden", "disable-model-invocation: true\n");
    write_skill(&library, "manual", "user-invocable: false\n");
    write_skill(&library, "move-me", "");
    let plugin_root = dir.path().join("plugin-skills");
    write_skill(&plugin_root, "plugin-skill", "");
    let project = dir.path().join("project-a");
    write_skill(&project.join(".agents/skills"), "alpha", "# workspace alpha\n");
    write_skill(&project.join(".pi/skills"), "a-only", "");
    let project_b = dir.path().join("project-b");
    write_skill(&project_b.join(".agents/skills"), "b-only", "");
    let project_untrusted = dir.path().join("project-untrusted");
    write_skill(&project_untrusted.join(".pi/skills"), "untrusted-skill", "");
    let store = SqliteStore::open(dir.path().join("store.sqlite")).unwrap();
    let workspace_a = store.create_workspace(project.to_string_lossy().as_ref(), "项目 A", true).unwrap();
    let workspace_b = store.create_workspace(project_b.to_string_lossy().as_ref(), "项目 B", true).unwrap();
    let workspace_untrusted =
        store.create_workspace(project_untrusted.to_string_lossy().as_ref(), "未信任项目", false).unwrap();
    let stub = StubConnector::new();
    stub.set_tools("docs", vec![McpToolSummary::new("search", "Search docs")]);
    let catalog = Catalog::with_dependencies(
        store.clone(),
        library,
        Arc::new(stub),
        Arc::new(MapSecrets::new([("DOCS_TOKEN", "test-secret")])),
    )
    .with_external_skill_root(plugin_root, SkillLocation::AppDirectory);
    let docs = catalog
        .add_mcp_server(
            None,
            stdio_draft("docs", "npx", &["-y", "docs-mcp"], &[("DOCS_TOKEN", "$DOCS_TOKEN")]),
        )
        .unwrap();
    let repo = catalog
        .add_mcp_server(Some(&workspace_a.id), stdio_draft("repo-tools", "node", &["repo.js"], &[]))
        .unwrap();
    let win = catalog
        .add_mcp_server(Some(&workspace_b.id), stdio_draft("win-build", "node", &["win.js"], &[]))
        .unwrap();
    let _ = (docs, repo, win);
    let host = Arc::new(FakeHost {
        catalog: catalog.clone(),
        workspace: Mutex::new(None),
        calls: Mutex::new(Vec::new()),
        add_workspace_requests: AtomicUsize::new(0),
    });
    World { _dir: dir, host, catalog, workspace_a, _workspace_b: workspace_b, workspace_untrusted }
}

fn build_view(world: &World) -> CatalogView {
    CatalogView::new(world.catalog.snapshot(None).unwrap())
        .with_theme(just_ui::ThemeMode::Dark)
        .with_host(world.host.clone())
}

fn item_id(view: &CatalogView, kind: CapabilityKind, name: &str, scope_global: bool) -> String {
    view.snapshot()
        .all_items
        .iter()
        .chain(view.snapshot().items.iter())
        .find(|item| {
            item.kind == kind && item.name == name && (matches!(item.scope, Scope::Global) == scope_global)
        })
        .unwrap_or_else(|| panic!("missing item {name} kind={kind:?} global={scope_global}"))
        .id
        .clone()
}

#[test]
fn no_legacy_scope_nav_workspace_dropdown_filters_skills_and_mcp_is_aggregated() {
    let world = build_world();
    let mut view = build_view(&world);
    assert_eq!(view.tab(), CatalogTab::Skill);
    assert!(!view.shows_legacy_scope_nav());
    assert_eq!(view.pane(), just_catalog_ui::CatalogPane::Discover);
    assert_eq!(view.list_column_width(), 320.0);
    assert_eq!(view.detail_max_width(), 840.0);
    assert_eq!(view.layout_mode(960.0), CatalogLayout::Compact);
    assert_eq!(view.layout_mode(1200.0), CatalogLayout::Wide);

    // 默认全局：只显示全局技能，不显示工作区技能。
    let names: Vec<String> = view.filtered_items().iter().map(|item| item.name.clone()).collect();
    assert!(names.contains(&"alpha".to_string()));
    assert!(names.contains(&"hidden".to_string()));
    assert!(names.contains(&"plugin-skill".to_string()), "plugin source shown by default");
    assert!(!names.contains(&"a-only".to_string()));
    assert!(!names.contains(&"b-only".to_string()));
    assert!(view.current_workspace_id().is_none());

    // 搜索名称/描述。
    view.set_search("hidden");
    assert_eq!(view.filtered_items().iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["hidden"]);
    view.set_search("");

    // 工作区下拉：切换到项目 A 后包含 a-only 与工作区同名 alpha。
    view.switch_workspace(Some(world.workspace_a.id.clone()));
    assert_eq!(view.current_workspace_id(), Some(world.workspace_a.id.as_str()));
    let project_names: Vec<String> = view.filtered_items().iter().map(|item| item.name.clone()).collect();
    assert!(project_names.contains(&"a-only".to_string()));
    assert!(!project_names.contains(&"b-only".to_string()));
    assert_eq!(project_names.iter().filter(|name| *name == "alpha").count(), 2);
    assert!(!view.workspace_menu_open());

    // MCP 页签：不按工作区筛选，聚合全局 + 所有工作区。
    view.set_tab(CatalogTab::Mcp);
    assert_eq!(view.pane(), just_catalog_ui::CatalogPane::Servers);
    assert_eq!(view.list_column_width(), 304.0);
    assert_eq!(view.detail_max_width(), 760.0);
    let mcp_names: Vec<String> = view.filtered_items().iter().map(|item| item.name.clone()).collect();
    assert!(mcp_names.contains(&"docs".to_string()));
    assert!(mcp_names.contains(&"repo-tools".to_string()));
    assert!(mcp_names.contains(&"win-build".to_string()));
    // 搜索工具名（连接后）与传输/命令。
    let docs = item_id(&view, CapabilityKind::Mcp, "docs", true);
    view.test_connection(&docs);
    view.set_mcp_search("search docs");
    assert_eq!(view.filtered_items().len(), 1);
    view.set_mcp_search("");
    // 切回技能页签仍保留工作区 A 快照。
    view.set_tab(CatalogTab::Skill);
    assert_eq!(view.current_workspace_id(), Some(world.workspace_a.id.as_str()));
}

#[test]
fn group_chips_are_cross_workspace_and_management_renames_and_deletes_with_confirm() {
    let world = build_world();
    let mut view = build_view(&world);
    view.open_group_mode();
    assert_eq!(view.skill_mode(), SkillRightMode::Groups);
    assert!(view.group_editor_is_open());
    view.set_group_new_name("核心能力");
    view.create_group_from_manager();
    let group = view.all_groups()[0].clone();
    assert_eq!(group.scope(), &Scope::Global, "new groups default to global scope");
    assert_eq!(group.name(), "核心能力");

    // 成员可跨工作区、跨 Skill/MCP：a-only（项目 A 技能）+ win-build（项目 B MCP）。
    let a_only = item_id(&view, CapabilityKind::Skill, "a-only", false);
    let win_build = item_id(&view, CapabilityKind::Mcp, "win-build", false);
    view.add_member_to_group(group.id(), &a_only);
    view.add_member_to_group(group.id(), &win_build);
    let group = view.all_groups()[0].clone();
    assert_eq!(group.members.len(), 2);
    assert!(group.members.contains(&a_only) && group.members.contains(&win_build));

    // 技能页在全局下：该组成员当前不可见 -> 计数 0 且置灰。
    let chips = view.group_chips(CapabilityKind::Skill);
    let group_chip = chips.iter().find(|chip| chip.label == "核心能力").unwrap();
    assert_eq!(group_chip.count, 0);
    assert!(!group_chip.enabled);
    // 切到项目 A：a-only 可见 -> 计数 1；筛选后只剩 a-only。
    view.close_right_mode();
    view.switch_workspace(Some(world.workspace_a.id.clone()));
    let chips = view.group_chips(CapabilityKind::Skill);
    let group_chip = chips.iter().find(|chip| chip.label == "核心能力").unwrap();
    assert_eq!(group_chip.count, 1);
    assert!(group_chip.enabled);
    // 当前工作区既有已分组技能（a-only）又有未分组技能 -> 显示“未分组 n”。
    assert!(chips.iter().any(|chip| chip.label == "未分组" && chip.count > 0));
    view.set_group_filter(Some(group.id().to_string()));
    let filtered: Vec<String> = view.filtered_items().iter().map(|item| item.name.clone()).collect();
    assert_eq!(filtered, vec!["a-only"]);
    view.set_group_filter(None::<String>);

    // MCP 页签：同一分组跨服务器计数为 1（win-build）。
    view.set_tab(CatalogTab::Mcp);
    let mcp_chips = view.group_chips(CapabilityKind::Mcp);
    let mcp_group_chip = mcp_chips.iter().find(|chip| chip.label == "核心能力").unwrap();
    assert_eq!(mcp_group_chip.count, 1);
    assert_eq!(view.group_visible_count(group.id(), CapabilityKind::Mcp), 1);

    // 重命名。
    view.open_group_mode();
    view.begin_rename_group(group.id());
    view.set_group_rename_buffer("核心能力 v2");
    view.rename_group_from_manager();
    assert_eq!(view.all_groups()[0].name(), "核心能力 v2");

    // 删除二次确认。
    view.request_delete_group(group.id());
    assert!(view.group_delete_confirm_pending());
    view.cancel_delete_group();
    assert!(!view.group_delete_confirm_pending());
    assert!(view.all_groups().iter().any(|g| g.id() == group.id()));
    view.request_delete_group(group.id());
    view.confirm_delete_group(group.id());
    assert!(view.all_groups().is_empty());
}

#[test]
fn skill_toggle_add_migrate_and_delete_undo_with_truthful_restore_failure() {
    let world = build_world();
    let mut view = build_view(&world);
    let hidden = item_id(&view, CapabilityKind::Skill, "hidden", true);
    assert!(!view.snapshot().item(&hidden).unwrap().enabled());
    view.toggle_skill_enabled(&hidden);
    assert!(view.snapshot().item(&hidden).unwrap().enabled());
    view.toggle_skill_enabled(&hidden);
    assert!(!view.snapshot().item(&hidden).unwrap().enabled());

    // 只读外部来源：开关/删除/迁移均被拒绝并提示。
    let plugin = item_id(&view, CapabilityKind::Skill, "plugin-skill", true);
    let calls_before = world.host.calls().len();
    view.toggle_skill_enabled(&plugin);
    assert!(view.notice().unwrap().contains("只读来源"));
    view.select(&plugin);
    view.delete_selected_skill();
    assert!(view.notice().unwrap().contains("只读来源"));
    view.open_migrate_for_selected();
    assert!(view.notice().unwrap().contains("只读来源"));
    assert_eq!(world.host.calls().len(), calls_before, "read-only actions never reach the host");

    // 添加：单文件 .md 到受信工作区技能目录。
    let source_md = write_skill_md(&world._dir.path().join("imports"), "new-md");
    view.open_add_mode();
    assert_eq!(view.skill_mode(), SkillRightMode::Add);
    view.set_add_target_scope(Scope::Workspace(world.workspace_a.id.clone()));
    view.set_add_kind(AddSkillKind::Markdown);
    view.set_add_source_path(source_md.to_string_lossy().to_string());
    view.submit_add_skill();
    assert!(view.notice().unwrap().contains("已添加技能"), "{:?}", view.notice());
    let ws_new = item_id(&view, CapabilityKind::Skill, "new-md", false);
    let ws_item = view.snapshot().all_items.iter().find(|i| i.id == ws_new).unwrap();
    assert_eq!(ws_item.scope, Scope::Workspace(world.workspace_a.id.clone()));
    assert!(Path::new(&world.workspace_a.path).join(".agents/skills/new-md.md").is_file());
    // 未信任工作区不能安装：真实错误显示且不写文件。
    view.open_add_mode();
    view.set_add_target_scope(Scope::Workspace(world.workspace_untrusted.id.clone()));
    view.set_add_source_path(source_md.to_string_lossy().to_string());
    view.submit_add_skill();
    assert!(view.notice().unwrap().contains("尚未受信任"), "{:?}", view.notice());

    // 复制：全局技能 move-me -> 项目 A（多选目标在批量模式验证）。
    view.close_right_mode();
    view.switch_workspace(None);
    let move_me = item_id(&view, CapabilityKind::Skill, "move-me", true);
    view.select(&move_me);
    view.open_migrate_for_selected();
    assert_eq!(view.skill_mode(), SkillRightMode::Migrate);
    view.toggle_migrate_target(Scope::Workspace(world.workspace_a.id.clone()));
    view.set_migrate_move(false);
    view.submit_migration();
    assert_eq!(view.migration_results().len(), 1);
    assert!(view.migration_results()[0].ok, "{:?}", view.migration_results());
    assert!(view.notice().unwrap().contains("迁移完成：成功 1，失败 0"));
    assert!(
        world
            .catalog
            .snapshot(Some(&world.workspace_a.id))
            .unwrap()
            .items
            .iter()
            .any(|i| i.name == "move-me"),
        "copied skill appears in target workspace"
    );
    assert!(
        world.catalog.snapshot(None).unwrap().items.iter().any(|i| i.name == "move-me"),
        "copy keeps source"
    );

    // 删除撤销：先把 manual 加入分组，删除后撤销应恢复同一 id 与组成员关系。
    view.close_right_mode();
    let manual = item_id(&view, CapabilityKind::Skill, "manual", true);
    let group = world.catalog.create_group("撤销组", "", Scope::Global).unwrap();
    world.catalog.replace_group_members(group.id(), std::slice::from_ref(&manual)).unwrap();
    view.refresh();
    view.select(&manual);
    view.delete_selected_skill();
    assert!(view.snapshot().item(&manual).is_none());
    assert!(view.undo_delete().is_some());
    assert!(view.undo_delete().unwrap().1, "undo token available");
    view.undo_delete_skill();
    assert!(view.notice().unwrap().contains("已还原"), "{:?}", view.notice());
    let restored = view.snapshot().item(&manual).expect("restored with same capability id");
    assert_eq!(restored.name, "manual");
    let group_after = world.catalog.all_groups().unwrap().into_iter().find(|g| g.id() == group.id()).unwrap();
    assert!(group_after.members.contains(&manual), "group membership restored");

    // 还原失败如实报错：删除后手工放回同名技能，再撤销 -> 冲突。
    let source_manual = write_skill_md(&world._dir.path().join("imports2"), "manual");
    view.select(&manual);
    view.delete_selected_skill();
    assert!(view.snapshot().item(&manual).is_none());
    world.catalog.add_skill_markdown(&source_manual).unwrap();
    view.undo_delete_skill();
    assert!(view.notice().unwrap().contains("还原失败"), "{:?}", view.notice());
    assert!(view.undo_delete().is_some(), "failed restore keeps retry state");
}

#[test]
fn mcp_wizard_json_draft_test_tool_permissions_and_secret_blank_keeps_old_value() {
    let world = build_world();
    let mut view = build_view(&world);
    view.set_tab(CatalogTab::Mcp);
    let docs = item_id(&view, CapabilityKind::Mcp, "docs", true);

    // 向导 + 粘贴 JSON：单台自动填充。
    view.open_mcp_create();
    assert_eq!(view.mcp_mode(), McpRightMode::Create);
    view.set_mcp_create_input(McpCreateInput::Json);
    view.set_mcp_json_input(
        r#"{"mcpServers":{"docs":{"command":"npx","args":["-y","docs-mcp"],"env":{"DOCS_TOKEN":"$DOCS_TOKEN"}}}}"#,
    );
    view.parse_mcp_json_input();
    assert_eq!(view.mcp_create_input(), McpCreateInput::Form);
    assert_eq!(view.mcp_editor_name(), Some("docs"));
    assert_eq!(view.mcp_editor_args(), ["-y".to_string(), "docs-mcp".to_string()]);
    let env_rows = view.mcp_editor_env_rows();
    assert_eq!(env_rows[0].2.as_deref(), Some("$DOCS_TOKEN"));

    // 多台候选：等待选择后填充。
    view.set_mcp_create_input(McpCreateInput::Json);
    view.set_mcp_json_input(
        r#"{"mcpServers":{"one":{"command":"node","args":["one.js"]},"two":{"url":"https://two.example.com/mcp"}}}"#,
    );
    view.parse_mcp_json_input();
    assert_eq!(view.mcp_json_candidates().len(), 2);
    view.pick_mcp_json_candidate(1);
    assert_eq!(view.mcp_editor_name(), Some("two"));
    assert_eq!(view.mcp_editor_is_http(), Some(true));

    // 创建前用当前草稿测试连接：不落库。
    let servers_before = world.catalog.list_mcp_servers(None).unwrap().len();
    view.set_mcp_create_input(McpCreateInput::Form);
    view.set_mcp_name("docs");
    view.set_mcp_editor_transport(false);
    view.set_mcp_command("npx");
    view.add_mcp_arg();
    view.set_mcp_arg(0, "-y");
    view.add_mcp_env_row();
    view.set_mcp_env_key(0, "DOCS_TOKEN");
    view.set_mcp_env_value(0, "$DOCS_TOKEN");
    view.test_mcp_draft();
    let status = view.draft_test_status().unwrap();
    assert_eq!(status.state, McpConnectionState::Connected, "{:?}", view.notice());
    assert_eq!(status.tool_count, 1);
    assert_eq!(
        world.catalog.list_mcp_servers(None).unwrap().len(),
        servers_before,
        "draft test must not persist a server"
    );

    // 创建到全局。
    view.set_mcp_name("notes");
    view.set_mcp_command("node");
    view.set_mcp_arg(0, "notes.js");
    view.set_mcp_env_key(0, "NOTES_TOKEN");
    view.set_mcp_env_value(0, "$NOTES_TOKEN");
    view.set_mcp_description("本地笔记");
    view.save_mcp_editor();
    assert_eq!(view.mcp_mode(), McpRightMode::Inspect, "notice: {:?}", view.notice());
    let notes = item_id(&view, CapabilityKind::Mcp, "notes", true);
    let stored = world.catalog.get_mcp_server(&notes).unwrap();
    assert_eq!(stored.draft.description, "本地笔记");
    match &stored.draft.transport {
        McpTransport::Stdio(config) => {
            assert_eq!(config.command, "node");
            assert_eq!(config.args, vec!["notes.js"]);
            assert_eq!(config.env.get("NOTES_TOKEN").map(String::as_str), Some("$NOTES_TOKEN"));
        }
        other => panic!("unexpected {other:?}"),
    }

    // 编辑 docs：密钥脱敏显示为空，留空保存保留旧值。
    view.select(&docs);
    assert_eq!(view.mcp_detail_tab(), McpDetailTab::Configure);
    let env_rows = view.mcp_editor_env_rows();
    let token_row = env_rows.iter().find(|row| row.0 == "DOCS_TOKEN").unwrap();
    assert!(token_row.3, "sensitive saved value is hidden in the editor");
    assert_eq!(token_row.1, "");
    assert_eq!(token_row.2.as_deref(), Some("$DOCS_TOKEN"));
    view.set_mcp_description("更新后的说明");
    assert!(view.mcp_editor_dirty());
    view.save_mcp_editor();
    let stored = world.catalog.get_mcp_server(&docs).unwrap();
    assert_eq!(stored.draft.description, "更新后的说明");
    match &stored.draft.transport {
        McpTransport::Stdio(config) => {
            assert_eq!(config.env.get("DOCS_TOKEN").map(String::as_str), Some("$DOCS_TOKEN"))
        }
        other => panic!("unexpected {other:?}"),
    }
    // 明文密钥拒绝且不泄露到错误提示。
    view.set_mcp_env_value(0, "plain-secret-value");
    view.save_mcp_editor();
    assert!(view.notice().unwrap().contains("纯环境变量引用"), "{:?}", view.notice());
    assert!(!view.notice().unwrap().contains("plain-secret-value"));
    assert_eq!(world.catalog.get_mcp_server(&docs).unwrap().draft.description, "更新后的说明");
    // 改为新引用并保存。
    view.set_mcp_env_value(0, "$NEW_DOCS_TOKEN");
    view.save_mcp_editor();
    match &world.catalog.get_mcp_server(&docs).unwrap().draft.transport {
        McpTransport::Stdio(config) => {
            assert_eq!(config.env.get("DOCS_TOKEN").map(String::as_str), Some("$NEW_DOCS_TOKEN"))
        }
        other => panic!("unexpected {other:?}"),
    }
    // 改回可解析的引用，供后续真实（Stub）连接测试使用。
    view.set_mcp_env_value(0, "$DOCS_TOKEN");
    view.save_mcp_editor();

    // 工具权限两层：先连接发现工具。
    view.test_connection(&docs);
    assert_eq!(world.catalog.get_mcp_server(&docs).unwrap().status.tool_count, 1);
    view.set_mcp_detail_tab(McpDetailTab::Tools);
    assert_eq!(view.tool_permissions().len(), 1);
    assert!(view.tool_permissions()[0].effective_enabled, "default enabled");
    // 全局显式 Off -> 生效禁用；运行时绑定剔除该工具。
    world.catalog.set_capability_enabled_at(&docs, &Scope::Global, Some(true)).unwrap();
    view.toggle_tool_global("search");
    assert!(!view.tool_permissions()[0].effective_enabled);
    assert_eq!(view.tool_permissions()[0].global_override, just_catalog::Override::Off);
    let bindings = world.catalog.runtime_mcp_tool_bindings(None).unwrap();
    let docs_binding = bindings.iter().find(|b| b.name == "docs").unwrap();
    assert_eq!(
        docs_binding.allowed_tools,
        Some(Vec::<String>::new()),
        "disabled tool removed from runtime binding"
    );
    assert_eq!(docs_binding.disabled_tools, vec!["search".to_string()]);
    // 工作区 A 显式 On 覆盖全局 Off。
    view.set_tool_workspace(Some(world.workspace_a.id.clone()));
    assert!(!view.tool_permissions()[0].effective_enabled);
    view.toggle_tool_workspace("search");
    assert!(view.tool_permissions()[0].effective_enabled);
    assert_eq!(view.tool_permissions()[0].workspace_override, just_catalog::Override::On);
    let ws_bindings = world.catalog.runtime_mcp_tool_bindings(Some(&world.workspace_a.id)).unwrap();
    let ws_docs = ws_bindings.iter().find(|b| b.name == "docs").unwrap();
    assert_eq!(ws_docs.allowed_tools, Some(vec!["search".to_string()]));
    assert!(ws_docs.disabled_tools.is_empty());
    // 工作区显式 Off 覆盖全局显式 On。
    view.toggle_tool_global("search"); // global Off -> On
    assert_eq!(view.tool_permissions()[0].global_override, just_catalog::Override::On);
    assert!(view.tool_permissions()[0].effective_enabled);
    view.toggle_tool_workspace("search"); // effective true -> workspace Off
    assert_eq!(view.tool_permissions()[0].workspace_override, just_catalog::Override::Off);
    assert!(!view.tool_permissions()[0].effective_enabled, "workspace explicit Off wins over global On");
    let ws_bindings = world.catalog.runtime_mcp_tool_bindings(Some(&world.workspace_a.id)).unwrap();
    let ws_docs = ws_bindings.iter().find(|b| b.name == "docs").unwrap();
    assert_eq!(ws_docs.allowed_tools, Some(Vec::<String>::new()));
    // 清除两层覆盖恢复默认启用。
    view.clear_tool_overrides("search");
    assert!(view.tool_permissions()[0].effective_enabled);
    assert_eq!(view.tool_permissions()[0].global_override, just_catalog::Override::Inherit);
    assert_eq!(view.tool_permissions()[0].workspace_override, just_catalog::Override::Inherit);

    // MCP 分组：新建/勾选服务器/重命名/删除（复用 store group，不破坏技能分组）。
    view.open_mcp_groups();
    view.set_mcp_group_new_name("MCP 核心");
    view.create_mcp_group();
    let mcp_group = view.all_groups()[0].clone();
    assert_eq!(mcp_group.scope(), &Scope::Global);
    view.toggle_mcp_group_member(mcp_group.id(), &docs);
    let mcp_group = view.all_groups()[0].clone();
    assert!(mcp_group.members.contains(&docs));
    view.begin_rename_mcp_group(mcp_group.id());
    view.set_mcp_group_rename_buffer("MCP 核心 v2");
    view.rename_mcp_group();
    assert_eq!(view.all_groups()[0].name(), "MCP 核心 v2");
    view.request_delete_mcp_group(mcp_group.id());
    view.confirm_delete_mcp_group(mcp_group.id());
    assert!(view.all_groups().is_empty());
}

#[test]
fn compact_layout_switches_between_list_and_right_panel_and_mcp_delete_needs_confirmation() {
    let world = build_world();
    let mut view = build_view(&world).with_embedded(true);
    assert!(view.shows_list_column(960.0));
    assert!(!view.shows_right_panel(960.0));
    assert!(view.selected_item().is_none(), "embedded view starts on list");
    let docs = item_id(&view, CapabilityKind::Mcp, "docs", true);
    view.set_tab(CatalogTab::Mcp);
    view.select(&docs);
    assert!(view.shows_right_panel(960.0));
    assert!(!view.shows_list_column(960.0));
    // 两步删除：第一次点击只进入确认态。
    view.request_delete_mcp();
    assert!(view.confirm_delete_mcp_pending());
    view.cancel_delete_mcp();
    assert!(!view.confirm_delete_mcp_pending());
    assert!(view.snapshot().item(&docs).is_some());
    view.request_delete_mcp();
    view.confirm_delete_mcp();
    assert!(view.snapshot().item(&docs).is_none());
    assert_eq!(view.mcp_mode(), McpRightMode::Inspect);
    assert!(view.selected_item().is_none());
    // 返回列表。
    view.clear_selection();
    assert!(view.shows_list_column(960.0));
    // 添加/分组右栏模式在窄容器也占据右栏。
    view.set_tab(CatalogTab::Skill);
    view.open_add_mode();
    assert!(view.shows_right_panel(960.0));
    view.close_right_mode();
    assert!(!view.shows_right_panel(960.0));
    // 宽容器并排显示。
    assert!(view.shows_right_panel(1200.0));
    assert!(view.shows_list_column(1200.0));
    // 来源筛选与“显示插件技能”偏好持久化。
    assert!(view.show_plugin_skills());
    view.set_source_filter(SkillSourceFilter::Local);
    assert!(view.filtered_items().iter().all(|item| item.name != "plugin-skill"));
    view.set_source_filter(SkillSourceFilter::All);
    view.set_show_plugin_skills(false);
    assert!(!view.show_plugin_skills());
    assert!(!world.catalog.show_plugin_skills(), "preference persisted in app_settings");
    assert!(view.filtered_items().iter().all(|item| item.name != "plugin-skill"));
    view.set_show_plugin_skills(true);
    assert!(view.filtered_items().iter().any(|item| item.name == "plugin-skill"));
}

#[test]
fn no_host_preview_reports_notice_without_panicking_and_motion_controls_work() {
    let world = build_world();
    let mut view = CatalogView::new(world.catalog.snapshot(None).unwrap()).with_reduce_motion(true);
    assert!(view.reveal_spec(just_ui::MotionSpeed::Fast, 2.0).is_none());
    let alpha = item_id(&view, CapabilityKind::Skill, "alpha", true);
    view.toggle_skill_enabled(&alpha);
    assert!(view.notice().unwrap().contains("未接入宿主"));
    view.refresh();
    assert!(view.notice().unwrap().contains("未接入宿主"));
    view.import_skill();
    assert!(view.notice().unwrap().contains("未接入宿主"));
    let epoch = view.transition_epoch();
    view.set_tab(CatalogTab::Mcp);
    assert!(view.transition_epoch() > epoch);
    assert!(view.reveal_spec(just_ui::MotionSpeed::Fast, 2.0).is_none());
    let motion = build_view(&world);
    assert!(motion.reveal_spec(just_ui::MotionSpeed::Fast, 2.0).is_some());
    assert!(motion.motion_enabled());
}
