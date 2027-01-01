mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{copy_dir_all, default_catalog, fixture, new_store, new_workspace, temp_library};
use just_catalog::{
    Catalog, Connector, HttpServerConfig, MapSecrets, McpServerDraft, McpToolSummary, McpTransport,
    OVERLAY_APPEND_SYSTEM_FILE, OVERLAY_MCP_FILE, OVERLAY_SETTINGS_FILE, OVERLAY_SKILLS_FILE,
    StdioServerConfig, StubConnector, overlay_dir_name, overlay_root_under,
};
use just_contracts::{CapabilityKind, Scope};
use serde_json::Value;

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn overlay_files(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

fn read_all_text(root: &Path) -> String {
    let mut out = String::new();
    for name in overlay_files(root) {
        out.push_str(&fs::read_to_string(root.join(name)).unwrap());
        out.push('\n');
    }
    out
}

fn stdio(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Stdio(StdioServerConfig {
            command: command.to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            env: env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
            cwd: None,
        }),
    }
}

fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Http(HttpServerConfig {
            url: url.to_string(),
            headers: headers.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
            oauth: None,
            auth: None,
        }),
    }
}

fn item_id(catalog: &Catalog, workspace_id: Option<&str>, kind: CapabilityKind, name: &str) -> String {
    catalog
        .snapshot(workspace_id)
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.kind == kind && item.name == name)
        .map(|item| item.id)
        .unwrap_or_else(|| panic!("missing item {name}"))
}

#[test]
fn overlay_lists_only_effective_items_and_isolates_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    let project_a = dir.path().join("project-a");
    copy_dir_all(&fixture("project"), &project_a).unwrap();
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &project_a, "项目甲", true);
    let ws_b = new_workspace(&store, &dir.path().join("project-b"), "项目乙", true);
    let catalog = default_catalog(store, library);
    let a = ws_a.id.clone();
    let b = ws_b.id.clone();

    // 资源：3 个库技能 + 项目技能 + 全局/甲/乙各自的 MCP
    let frontend = item_id(&catalog, Some(&a), CapabilityKind::Skill, "frontend");
    let pdf = item_id(&catalog, Some(&a), CapabilityKind::Skill, "pdf-tools");
    let quick_notes = item_id(&catalog, Some(&b), CapabilityKind::Skill, "quick-notes");
    let project_skill = item_id(&catalog, Some(&a), CapabilityKind::Skill, "agents-review");
    assert!(!catalog.snapshot(Some(&a)).unwrap().item(&project_skill).unwrap().enabled());

    let docs_global = catalog
        .add_mcp_server(
            None,
            stdio("docs-global", "npx", &["-y", "docs-mcp"], &[("DOCS_TOKEN", "${DOCS_TOKEN}")]),
        )
        .unwrap();
    let docs_a = catalog
        .add_mcp_server(
            Some(&a),
            http("docs-a", "https://a.example.com/mcp", &[("Authorization", "Bearer ${A_TOKEN}")]),
        )
        .unwrap();
    let docs_b = catalog.add_mcp_server(Some(&b), stdio("docs-b", "node", &["b.js"], &[])).unwrap();

    // 全局组“核心”：frontend + docs-global（全局层）
    let core = catalog.create_group("核心", "全局基础能力", Scope::Global).unwrap();
    catalog.replace_group_members(core.id(), &[frontend.clone(), docs_global.id.clone()]).unwrap();
    catalog.set_group_enabled(core.id(), true).unwrap();
    // 甲组：pdf-tools + docs-a（只属于甲）
    let group_a = catalog.create_group("甲组", "项目甲专属", Scope::Workspace(a.clone())).unwrap();
    catalog.replace_group_members(group_a.id(), &[pdf.clone(), docs_a.id.clone()]).unwrap();
    catalog.set_group_enabled(group_a.id(), true).unwrap();
    // 乙组：quick-notes + docs-b（只属于乙）
    let group_b = catalog.create_group("乙组", "项目乙专属", Scope::Workspace(b.clone())).unwrap();
    catalog.replace_group_members(group_b.id(), &[quick_notes.clone(), docs_b.id.clone()]).unwrap();
    catalog.set_group_enabled(group_b.id(), true).unwrap();

    let root_a = dir.path().join("overlays").join("conv-a");
    let root_b = dir.path().join("overlays").join("conv-b");
    let manifest_a = catalog.materialize_overlay_at(Some(&a), "conv-a", &root_a).unwrap();
    let manifest_b = catalog.materialize_overlay_at(Some(&b), "conv-b", &root_b).unwrap();

    // 甲 overlay：frontend、pdf-tools 与 docs-global、docs-a；不含乙资源、项目技能或未启用技能
    let names_a: Vec<&str> = manifest_a.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(names_a, vec!["frontend", "pdf-tools"]);
    let mcp_a: Vec<&str> = manifest_a.mcp_servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(mcp_a, vec!["docs-a", "docs-global"]);
    assert!(manifest_a.skipped.is_empty(), "{:?}", manifest_a.skipped);
    assert_eq!(
        overlay_files(&root_a),
        vec![OVERLAY_APPEND_SYSTEM_FILE, OVERLAY_SKILLS_FILE, OVERLAY_MCP_FILE, OVERLAY_SETTINGS_FILE]
    );
    let settings_a = read_json(&root_a.join(OVERLAY_SETTINGS_FILE));
    let skill_paths_a = settings_a["skills"].as_array().unwrap();
    assert_eq!(skill_paths_a.len(), 2);
    assert!(
        skill_paths_a[0].as_str().unwrap().ends_with("pdf-tools")
            || skill_paths_a[0].as_str().unwrap().ends_with("SKILL.md")
    );
    let settings_a_text = settings_a.to_string();
    assert!(settings_a_text.contains("frontend"));
    assert!(settings_a_text.contains("pdf-tools"));
    let mcp_a_json = read_json(&root_a.join(OVERLAY_MCP_FILE));
    let servers_a = mcp_a_json["mcpServers"].as_object().unwrap();
    assert_eq!(servers_a.keys().map(String::as_str).collect::<Vec<_>>(), vec!["docs-a", "docs-global"]);
    assert_eq!(servers_a["docs-a"]["headers"]["Authorization"], "Bearer ${A_TOKEN}");
    assert_eq!(servers_a["docs-a"]["type"], "streamable-http");
    assert_eq!(servers_a["docs-global"]["type"], "stdio");
    assert_eq!(servers_a["docs-global"]["env"]["DOCS_TOKEN"], "${DOCS_TOKEN}");
    let pointers_a: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(root_a.join(OVERLAY_SKILLS_FILE)).unwrap()).unwrap();
    assert_eq!(pointers_a.len(), 2);
    assert_eq!(pointers_a[0]["name"], "frontend");
    let append_a = fs::read_to_string(root_a.join(OVERLAY_APPEND_SYSTEM_FILE)).unwrap();
    for expected in ["frontend", "pdf-tools", "docs-a", "docs-global"] {
        assert!(append_a.contains(expected), "APPEND_SYSTEM missing {expected}: {append_a}");
    }
    let text_a = read_all_text(&root_a);
    for forbidden in ["quick-notes", "docs-b", "agents-review", "pi-deploy", "DOCS_TOKEN_VALUE"] {
        assert!(!text_a.contains(forbidden), "overlay A leaked {forbidden}: {text_a}");
    }

    // 乙 overlay：frontend、quick-notes 与 docs-global、docs-b；不含甲资源
    let names_b: Vec<&str> = manifest_b.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(names_b, vec!["frontend", "quick-notes"]);
    let mcp_b: Vec<&str> = manifest_b.mcp_servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(mcp_b, vec!["docs-b", "docs-global"]);
    let text_b = read_all_text(&root_b);
    assert!(text_b.contains("quick-notes"));
    for forbidden in ["pdf-tools", "docs-a", "A_TOKEN", "agents-review", "pi-deploy"] {
        assert!(!text_b.contains(forbidden), "overlay B leaked {forbidden}: {text_b}");
    }

    // 改动“核心”组成员：只影响命中的 frontend；其他成员（pdf-tools、quick-notes、MCP）保持
    catalog.replace_group_members(core.id(), std::slice::from_ref(&docs_global.id)).unwrap();
    let manifest_a2 = catalog.materialize_overlay_at(Some(&a), "conv-a", &root_a).unwrap();
    let manifest_b2 = catalog.materialize_overlay_at(Some(&b), "conv-b", &root_b).unwrap();
    assert_eq!(
        manifest_a2.skills.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(),
        vec!["pdf-tools"]
    );
    assert_eq!(
        manifest_a2.mcp_servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>(),
        vec!["docs-a", "docs-global"]
    );
    assert_eq!(
        manifest_b2.skills.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(),
        vec!["quick-notes"]
    );
    assert_eq!(
        manifest_b2.mcp_servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>(),
        vec!["docs-b", "docs-global"]
    );

    // 关闭甲组：只移除甲命中成员（pdf-tools、docs-a），乙 overlay 不变
    let text_b_before = read_all_text(&root_b);
    catalog.set_group_enabled(group_a.id(), false).unwrap();
    let manifest_a3 = catalog.materialize_overlay_at(Some(&a), "conv-a", &root_a).unwrap();
    assert!(manifest_a3.skills.is_empty(), "{:?}", manifest_a3.skills);
    assert_eq!(
        manifest_a3.mcp_servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>(),
        vec!["docs-global"]
    );
    let text_a3 = read_all_text(&root_a);
    for forbidden in ["pdf-tools", "docs-a", "quick-notes", "docs-b", "frontend"] {
        assert!(!text_a3.contains(forbidden), "overlay A stale {forbidden}: {text_a3}");
    }
    let manifest_b3 = catalog.materialize_overlay_at(Some(&b), "conv-b", &root_b).unwrap();
    assert_eq!(manifest_b3.skills, manifest_b2.skills);
    assert_eq!(manifest_b3.mcp_servers, manifest_b2.mcp_servers);
    assert_eq!(read_all_text(&root_b), text_b_before);

    // 重新启用甲组恢复原样；项目技能仍未启用
    catalog.set_group_enabled(group_a.id(), true).unwrap();
    let manifest_a4 = catalog.materialize_overlay_at(Some(&a), "conv-a", &root_a).unwrap();
    assert_eq!(
        manifest_a4.skills.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(),
        vec!["pdf-tools"]
    );
    assert_eq!(
        manifest_a4.mcp_servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>(),
        vec!["docs-a", "docs-global"]
    );
    assert!(!read_all_text(&root_a).contains("agents-review"));
}

#[test]
fn workspace_mcp_config_shadows_global_server_of_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "项目甲", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "项目乙", true);
    let catalog = default_catalog(store, library);
    let global = catalog.add_mcp_server(None, stdio("shared", "global-cmd", &[], &[])).unwrap();
    let local = catalog.add_mcp_server(Some(&ws_a.id), stdio("shared", "a-cmd", &[], &[])).unwrap();
    let global_group = catalog.create_group("全局", "", Scope::Global).unwrap();
    catalog.replace_group_members(global_group.id(), std::slice::from_ref(&global.id)).unwrap();
    catalog.set_group_enabled(global_group.id(), true).unwrap();
    let group_a = catalog.create_group("甲", "", Scope::Workspace(ws_a.id.clone())).unwrap();
    catalog.replace_group_members(group_a.id(), std::slice::from_ref(&local.id)).unwrap();
    catalog.set_group_enabled(group_a.id(), true).unwrap();

    let root_a = dir.path().join("overlay-a");
    let root_b = dir.path().join("overlay-b");
    let manifest_a = catalog.materialize_overlay_at(Some(&ws_a.id), "conv-a", &root_a).unwrap();
    let manifest_b = catalog.materialize_overlay_at(Some(&ws_b.id), "conv-b", &root_b).unwrap();
    assert_eq!(manifest_a.mcp_servers.len(), 1);
    assert_eq!(manifest_a.mcp_servers[0].capability_id, local.id);
    assert!(matches!(manifest_a.mcp_servers[0].scope, Scope::Workspace(_)));
    let servers_a = read_json(&root_a.join(OVERLAY_MCP_FILE));
    assert_eq!(servers_a["mcpServers"]["shared"]["command"], "a-cmd");
    assert_eq!(manifest_b.mcp_servers.len(), 1);
    assert_eq!(manifest_b.mcp_servers[0].capability_id, global.id);
    let servers_b = read_json(&root_b.join(OVERLAY_MCP_FILE));
    assert_eq!(servers_b["mcpServers"]["shared"]["command"], "global-cmd");
}

#[test]
fn overlay_rebuild_is_idempotent_and_secrets_never_hit_disk() {
    let dir = tempfile::tempdir().unwrap();
    let library = temp_library(dir.path(), "library");
    let store = new_store(dir.path());
    let ws = new_workspace(&store, &dir.path().join("ws"), "项目", true);
    let secret = "s3cr3t-Value-9f8e7d";
    let stub = Arc::new(StubConnector::new());
    stub.set_tools("docs", vec![McpToolSummary::new("search", "搜索文档")]);
    let connector: Arc<dyn Connector> = stub.clone();
    let secrets = Arc::new(MapSecrets::new([("DOCS_TOKEN", secret)]));
    let catalog = Catalog::with_dependencies(store, library.clone(), connector, secrets);

    let frontend = item_id(&catalog, Some(&ws.id), CapabilityKind::Skill, "frontend");
    let mut env = BTreeMap::new();
    env.insert("DOCS_TOKEN".to_string(), "${DOCS_TOKEN}".to_string());
    env.insert("MODE".to_string(), "readonly".to_string());
    let docs = catalog
        .add_mcp_server(
            None,
            McpServerDraft {
                name: "docs".to_string(),
                description: "文档检索".to_string(),
                transport: McpTransport::Stdio(StdioServerConfig {
                    command: "npx".to_string(),
                    args: vec![
                        "-y".to_string(),
                        "docs-mcp".to_string(),
                        "--token".to_string(),
                        "${DOCS_TOKEN}".to_string(),
                    ],
                    env,
                    cwd: None,
                }),
            },
        )
        .unwrap();
    let group = catalog.create_group("核心", "", Scope::Global).unwrap();
    catalog.replace_group_members(group.id(), &[frontend.clone(), docs.id.clone()]).unwrap();
    catalog.set_group_enabled(group.id(), true).unwrap();

    // 连接测试在内存里解析了秘密，但状态/错误与落盘文件都不能出现它
    let status = catalog.test_mcp_connection(&docs.id).unwrap();
    assert_eq!(status.tool_count, 1);
    assert_eq!(status.tools[0].name, "search");
    assert!(status.last_error.is_none());
    let record = catalog.get_mcp_server(&docs.id).unwrap();
    let debug = format!("{:?}", record.draft);
    assert!(!debug.contains(secret), "draft Debug leaked secret");
    assert!(!debug.contains("readonly"), "literal env values must be redacted in Debug: {debug}");
    assert!(!serde_json::to_string(&record).unwrap().contains(secret));

    let source_dir = library.join("frontend");
    let skill_before = fs::read(source_dir.join("SKILL.md")).unwrap();
    let reference_before = fs::read(source_dir.join("references").join("checklist.md")).unwrap();

    let root = dir.path().join("overlays").join("conv-1");
    let manifest1 = catalog.materialize_overlay_at(Some(&ws.id), "conv-1", &root).unwrap();
    assert_eq!(manifest1.skills.len(), 1);
    assert_eq!(manifest1.mcp_servers.len(), 1);
    let files = [OVERLAY_SETTINGS_FILE, OVERLAY_MCP_FILE, OVERLAY_SKILLS_FILE, OVERLAY_APPEND_SYSTEM_FILE];
    let mut first_bytes: Vec<Vec<u8>> = Vec::new();
    for name in files {
        let bytes = fs::read(root.join(name)).unwrap();
        assert!(
            !bytes.windows(secret.len()).any(|window| window == secret.as_bytes()),
            "{name} leaked secret"
        );
        first_bytes.push(bytes);
    }
    assert_eq!(
        overlay_files(&root),
        vec![OVERLAY_APPEND_SYSTEM_FILE, OVERLAY_SKILLS_FILE, OVERLAY_MCP_FILE, OVERLAY_SETTINGS_FILE]
    );

    // 数据库文件（含 WAL/SHM）不包含已解析秘密
    let mut db_checked = 0usize;
    for entry in fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("catalog.sqlite") {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|window| window == secret.as_bytes()),
                "{name} leaked secret"
            );
            db_checked += 1;
        }
    }
    assert!(db_checked >= 1);

    let mcp_json = read_json(&root.join(OVERLAY_MCP_FILE));
    assert_eq!(mcp_json["mcpServers"]["docs"]["env"]["DOCS_TOKEN"], "${DOCS_TOKEN}");
    assert_eq!(mcp_json["mcpServers"]["docs"]["env"]["MODE"], "readonly");
    assert_eq!(mcp_json["mcpServers"]["docs"]["args"][3], "${DOCS_TOKEN}");

    // 源技能文件只读
    assert_eq!(fs::read(source_dir.join("SKILL.md")).unwrap(), skill_before);
    assert_eq!(fs::read(source_dir.join("references").join("checklist.md")).unwrap(), reference_before);

    // 再次物化：manifest 与所有文件字节完全一致，目录没有遗留临时文件
    let manifest2 = catalog.materialize_overlay_at(Some(&ws.id), "conv-1", &root).unwrap();
    assert_eq!(manifest1, manifest2);
    for (index, name) in files.iter().enumerate() {
        assert_eq!(fs::read(root.join(name)).unwrap(), first_bytes[index], "{name} changed on rebuild");
    }
    assert_eq!(overlay_files(&root).len(), 4);

    // 停用组后原地重建：旧的有效项被清掉，空集合仍是合法 JSON/空 APPEND_SYSTEM.md
    catalog.set_group_enabled(group.id(), false).unwrap();
    let manifest3 = catalog.materialize_overlay_at(Some(&ws.id), "conv-1", &root).unwrap();
    assert!(manifest3.skills.is_empty());
    assert!(manifest3.mcp_servers.is_empty());
    let settings3 = read_json(&root.join(OVERLAY_SETTINGS_FILE));
    assert_eq!(settings3["skills"].as_array().unwrap().len(), 0);
    let mcp3 = read_json(&root.join(OVERLAY_MCP_FILE));
    assert_eq!(mcp3["mcpServers"].as_object().unwrap().len(), 0);
    assert_eq!(read_json(&root.join(OVERLAY_SKILLS_FILE)).as_array().unwrap().len(), 0);
    assert_eq!(fs::read_to_string(root.join(OVERLAY_APPEND_SYSTEM_FILE)).unwrap(), "");
    let text3 = read_all_text(&root);
    assert!(!text3.contains("frontend") && !text3.contains("docs"));

    // 默认生产路径计算函数可用，但测试从不向真实用户目录写入
    let temp_app_data = dir.path().join("appdata");
    let conv_dir = overlay_dir_name("conv-7").unwrap();
    assert_eq!(
        overlay_root_under(&temp_app_data, "conv-7").unwrap(),
        temp_app_data.join("overlays").join(&conv_dir)
    );
    if std::env::var_os("LOCALAPPDATA").is_some() {
        let default = just_catalog::default_overlay_root("conv-7").unwrap();
        assert!(default.ends_with(Path::new("Just").join("overlays").join(&conv_dir)));
    }
    assert!(catalog.materialize_overlay_at(Some(&ws.id), "", &root).is_err());
}

#[test]
fn empty_overlay_generates_valid_empty_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let ws = new_workspace(&store, &dir.path().join("ws"), "空项目", true);
    let catalog = default_catalog(store, dir.path().join("absent-library"));
    let root = dir.path().join("overlay-empty");
    let manifest = catalog.materialize_overlay_at(Some(&ws.id), "conv-empty", &root).unwrap();
    assert!(manifest.skills.is_empty());
    assert!(manifest.mcp_servers.is_empty());
    assert_eq!(manifest.workspace_id.as_deref(), Some(ws.id.as_str()));
    for path in manifest.written_files() {
        assert!(path.is_file(), "missing {}", path.display());
    }
    assert_eq!(read_json(&root.join(OVERLAY_SETTINGS_FILE)), serde_json::json!({"skills": []}));
    let mcp_json = read_json(&root.join(OVERLAY_MCP_FILE));
    assert_eq!(mcp_json["mcpServers"], serde_json::json!({}));
    assert_eq!(mcp_json["$schema"], "https://pi.dev/schemas/mcp.schema.json");
    assert_eq!(read_json(&root.join(OVERLAY_SKILLS_FILE)), serde_json::json!([]));
    assert_eq!(fs::read(root.join(OVERLAY_APPEND_SYSTEM_FILE)).unwrap().len(), 0);
    assert_eq!(overlay_files(&root).len(), 4);

    // 不存在的根目录在空 conversation id 时不会被创建
    let untouched = dir.path().join("never-created");
    assert!(catalog.materialize_overlay_at(None, "", &untouched).is_err());
    assert!(!untouched.exists());
}

#[test]
fn opaque_conversation_ids_materialize_inside_safe_derived_directories() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let ws = new_workspace(&store, &dir.path().join("ws"), "项目", true);
    let catalog = default_catalog(store, dir.path().join("absent-library"));
    let app_root = dir.path().join("appdata");
    let long_id = format!("长对话 with spaces {}", "很长的标识".repeat(90));
    let ids = ["会话-1", "conversation with spaces", long_id.as_str(), "../escape/id", "CON", "conv-1"];
    let mut roots = BTreeSet::new();
    for id in ids {
        let expected_root = overlay_root_under(&app_root, id).unwrap();
        let manifest = catalog.materialize_overlay_at(Some(&ws.id), id, &expected_root).unwrap();
        assert_eq!(manifest.conversation_id, id, "manifest 必须保留原始 opaque id");
        assert_eq!(manifest.directory_name, overlay_dir_name(id).unwrap());
        assert_eq!(manifest.root, std::path::absolute(&expected_root).unwrap());
        assert_eq!(
            expected_root.file_name().unwrap().to_string_lossy().as_ref(),
            manifest.directory_name.as_str()
        );
        assert!(expected_root.starts_with(app_root.join("overlays")));
        assert!(roots.insert(expected_root.clone()), "distinct ids must use distinct dirs");
        for path in manifest.written_files() {
            assert!(path.is_file(), "missing {}", path.display());
        }
        let settings = read_json(&expected_root.join(OVERLAY_SETTINGS_FILE));
        assert_eq!(settings["skills"], serde_json::json!([]));
        let mcp = read_json(&expected_root.join(OVERLAY_MCP_FILE));
        assert_eq!(mcp["mcpServers"], serde_json::json!({}));
    }
    assert_eq!(roots.len(), ids.len());
    assert!(!dir.path().join("escape").exists(), "path traversal must not escape the derived dir");
    let overlay_entries: Vec<String> = fs::read_dir(app_root.join("overlays"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(overlay_entries.len(), ids.len());
    // 调用方显式指定根目录时 manifest 仍保留原 id 与派生名。
    let manifest = catalog.materialize_overlay_at(None, "会话-1", app_root.join("custom-root")).unwrap();
    assert_eq!(manifest.conversation_id, "会话-1");
    assert_eq!(manifest.directory_name, overlay_dir_name("会话-1").unwrap());
    assert_eq!(manifest.root, std::path::absolute(app_root.join("custom-root")).unwrap());
}

#[test]
fn overlay_merges_mcp_aliases_by_normalized_name_across_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "项目甲", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "项目乙", true);
    let catalog = default_catalog(store, dir.path().join("library"));

    // 全局 foo-bar / Docs 由全局组启用。
    let global_dash = catalog.add_mcp_server(None, stdio("foo-bar", "global-dash-cmd", &[], &[])).unwrap();
    let global_case = catalog.add_mcp_server(None, stdio("Docs", "global-case-cmd", &[], &[])).unwrap();
    let global_group = catalog.create_group("全局", "", Scope::Global).unwrap();
    catalog
        .replace_group_members(global_group.id(), &[global_dash.id.clone(), global_case.id.clone()])
        .unwrap();
    catalog.set_group_enabled(global_group.id(), true).unwrap();

    // 甲工作区 foo_bar / docs 由工作区组启用（归一化后分别与全局 foo-bar / Docs 同名）。
    let local_underscore = catalog
        .add_mcp_server(Some(&ws_a.id), stdio("foo_bar", "workspace-underscore-cmd", &[], &[]))
        .unwrap();
    let local_case =
        catalog.add_mcp_server(Some(&ws_a.id), stdio("docs", "workspace-case-cmd", &[], &[])).unwrap();
    let group_a = catalog.create_group("甲组", "", Scope::Workspace(ws_a.id.clone())).unwrap();
    catalog
        .replace_group_members(group_a.id(), &[local_underscore.id.clone(), local_case.id.clone()])
        .unwrap();
    catalog.set_group_enabled(group_a.id(), true).unwrap();

    let root_a = dir.path().join("overlay-a");
    let root_b = dir.path().join("overlay-b");
    let manifest_a = catalog.materialize_overlay_at(Some(&ws_a.id), "conv-a", &root_a).unwrap();
    let manifest_b = catalog.materialize_overlay_at(Some(&ws_b.id), "conv-b", &root_b).unwrap();

    // 甲：归一化后只剩两个键，工作区配置覆盖全局，键与展示名取胜出项（foo_bar / docs）。
    let servers_a = read_json(&root_a.join(OVERLAY_MCP_FILE));
    let map_a = servers_a["mcpServers"].as_object().unwrap();
    assert_eq!(map_a.len(), 2, "alias duplicates must be merged: {map_a:?}");
    assert_eq!(map_a.keys().map(String::as_str).collect::<Vec<_>>(), vec!["docs", "foo_bar"]);
    assert_eq!(map_a["foo_bar"]["command"], "workspace-underscore-cmd");
    assert_eq!(map_a["docs"]["command"], "workspace-case-cmd");
    assert!(!map_a.contains_key("foo-bar") && !map_a.contains_key("Docs"));
    let names_a: Vec<&str> = manifest_a.mcp_servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(names_a, vec!["docs", "foo_bar"]);
    assert!(manifest_a.mcp_servers.iter().all(|server| matches!(server.scope, Scope::Workspace(_))));
    assert!(manifest_a.skipped.is_empty(), "{:?}", manifest_a.skipped);

    // 乙：没有工作区别名，保留全局配置与原键名。
    let servers_b = read_json(&root_b.join(OVERLAY_MCP_FILE));
    let map_b = servers_b["mcpServers"].as_object().unwrap();
    assert_eq!(map_b.len(), 2);
    assert_eq!(map_b.keys().map(String::as_str).collect::<Vec<_>>(), vec!["Docs", "foo-bar"]);
    assert_eq!(map_b["foo-bar"]["command"], "global-dash-cmd");
    assert_eq!(map_b["Docs"]["command"], "global-case-cmd");
    let names_b: Vec<&str> = manifest_b.mcp_servers.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(names_b, vec!["Docs", "foo-bar"]);
}
