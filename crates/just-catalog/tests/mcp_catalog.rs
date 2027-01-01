mod common;

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

use common::{default_catalog, new_store, new_workspace};
use just_catalog::{
    CapabilityKind, Catalog, Connector, HttpServerConfig, MapSecrets, McpConnectionReport,
    McpConnectionState, McpServerDraft, McpToolSummary, McpTransport, OAuthConfig, ProviderAuthConfig,
    ResolvedMcpServer, Scope, ServiceResult, StdioServerConfig, StubConnector,
};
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

#[test]
fn mcp_crud_validation_search_and_scope_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let ws_a = new_workspace(&store, &dir.path().join("ws-a"), "项目甲", true);
    let ws_b = new_workspace(&store, &dir.path().join("ws-b"), "项目乙", true);
    let a = ws_a.id.clone();
    let b = ws_b.id.clone();
    let catalog = default_catalog(store, dir.path().join("library"));

    // --- 校验：缺 command / 缺 url / 未知 url / 非法 server 名 / 明文秘密 ---
    let missing_command = catalog.add_mcp_server(None, stdio("bad", "", &[], &[])).unwrap_err();
    assert!(missing_command.message().contains("command"), "{}", missing_command.message());
    let missing_url = catalog.add_mcp_server(None, http("bad", "", &[])).unwrap_err();
    assert!(missing_url.message().contains("url"), "{}", missing_url.message());
    for bad_url in [
        "ftp://example.com/mcp",
        "ws://example.com/mcp",
        "example.com/mcp",
        "https://user:pass@example.com/mcp",
    ] {
        let error = catalog.add_mcp_server(None, http("remote", bad_url, &[])).unwrap_err();
        assert!(error.message().contains("服务地址"), "{bad_url}: {}", error.message());
    }
    assert!(
        catalog
            .add_mcp_server(None, stdio("bad name", "node", &[], &[]))
            .unwrap_err()
            .message()
            .contains("连接器名称")
    );
    assert!(catalog.add_mcp_server(None, stdio("bad/name", "node", &[], &[])).is_err());

    let leaky = catalog
        .add_mcp_server(None, stdio("leaky", "node", &[], &[("API_KEY", "plain-secret-value")]))
        .unwrap_err();
    assert!(leaky.message().contains("纯环境变量引用"), "{}", leaky.message());
    assert!(!leaky.message().contains("plain-secret-value"));

    let mut both_auth =
        http("both", "https://example.com/mcp", &[("Authorization", "Bearer ${REMOTE_TOKEN}")]);
    if let McpTransport::Http(config) = &mut both_auth.transport {
        config.oauth = Some(OAuthConfig::default());
        config.auth = Some(ProviderAuthConfig { provider: "openai".to_string() });
    }
    assert!(catalog.add_mcp_server(None, both_auth).unwrap_err().message().contains("不能同时配置"));

    let mut literal_oauth = http("oauth-bad", "https://example.com/mcp", &[]);
    if let McpTransport::Http(config) = &mut literal_oauth.transport {
        config.oauth = Some(OAuthConfig {
            client_secret: Some("plain-client-secret".to_string()),
            ..Default::default()
        });
    }
    let oauth_error = catalog.add_mcp_server(None, literal_oauth).unwrap_err();
    assert!(oauth_error.message().contains("clientSecret"), "{}", oauth_error.message());
    assert!(!oauth_error.message().contains("plain-client-secret"));

    let literal_header =
        http("header-bad", "https://example.com/mcp", &[("Authorization", "Bearer literal-token")]);
    let header_error = catalog.add_mcp_server(None, literal_header).unwrap_err();
    assert!(header_error.message().contains("请求头"), "{}", header_error.message());
    assert!(!header_error.message().contains("literal-token"));
    assert!(catalog.add_mcp_server(None, http("unused", "https://example.com/mcp", &[])).is_ok());
    assert!(
        catalog
            .add_mcp_server(None, http("unused", "https://example.com/mcp", &[]))
            .unwrap_err()
            .message()
            .contains("已存在")
    );

    // --- 新增：全局 stdio 与工作区 HTTP ---
    let mut docs_draft = stdio("docs", "npx", &["-y", "@acme/docs-mcp"], &[("DOCS_TOKEN", "${DOCS_TOKEN}")]);
    docs_draft.description = "文档检索服务".to_string();
    if let McpTransport::Stdio(config) = &mut docs_draft.transport {
        config.cwd = Some("D:/work/docs".to_string());
    }
    let docs = catalog.add_mcp_server(None, docs_draft).unwrap();
    assert_eq!(docs.scope, Scope::Global);
    assert_eq!(docs.status.state, McpConnectionState::Disconnected);
    assert_eq!(docs.tool_count(), 0);
    assert_eq!(catalog.explicit_override(&docs.id, &Scope::Global).unwrap(), just_catalog::Override::Inherit);

    let mut repo_draft =
        http("repo-tools", "https://mcp.example.com/repo", &[("Authorization", "Bearer ${REPO_TOKEN}")]);
    repo_draft.description = "仓库工具".to_string();
    let repo = catalog.add_mcp_server(Some(&a), repo_draft.clone()).unwrap();
    assert_eq!(repo.scope, Scope::Workspace(a.clone()));
    assert_eq!(repo.tool_count(), 0);

    let win_build =
        catalog.add_mcp_server(Some(&b), stdio("win-build", "node", &["server.js"], &[])).unwrap();
    assert_eq!(win_build.scope, Scope::Workspace(b.clone()));

    let names = |records: &[just_catalog::McpServerRecord]| -> Vec<String> {
        records.iter().map(|record| record.name().to_string()).collect()
    };
    assert_eq!(names(&catalog.list_mcp_servers(None).unwrap()), vec!["docs", "unused"]);
    assert_eq!(names(&catalog.list_mcp_servers(Some(&a)).unwrap()), vec!["docs", "repo-tools", "unused"]);
    assert_eq!(names(&catalog.list_mcp_servers(Some(&b)).unwrap()), vec!["docs", "unused", "win-build"]);

    // --- 重名校验：同作用域按 pi 规则（忽略大小写与 - / _）拒绝，不同作用域允许 ---
    assert!(matches!(
        catalog.add_mcp_server(None, stdio("Docs", "node", &[], &[])).unwrap_err(),
        just_catalog::ServiceError::Conflict { .. }
    ));
    assert!(catalog.add_mcp_server(None, stdio("do-cs", "node", &[], &[])).is_ok());
    assert!(matches!(
        catalog.add_mcp_server(None, stdio("do_cs", "node", &[], &[])).unwrap_err(),
        just_catalog::ServiceError::Conflict { .. }
    ));
    let ws_docs = catalog.add_mcp_server(Some(&a), stdio("docs", "node", &["ws-docs.js"], &[])).unwrap();
    assert_eq!(ws_docs.scope, Scope::Workspace(a.clone()));
    assert_ne!(ws_docs.id, docs.id);

    // --- 搜索（名称/描述/命令；不搜被隐藏的 env 字面量） ---
    let found = catalog.search_mcp_servers(Some(&a), "文档").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, docs.id);
    let repo_found = catalog.search_mcp_servers(Some(&a), "repo").unwrap();
    assert!(repo_found.iter().any(|record| record.id == repo.id));
    assert!(!catalog.search_mcp_servers(Some(&b), "repo").unwrap().iter().any(|record| record.id == repo.id));
    assert_eq!(
        catalog
            .search_mcp_servers(Some(&a), "npx")
            .unwrap()
            .iter()
            .filter(|record| record.id == docs.id)
            .count(),
        1
    );
    assert!(catalog.search_mcp_servers(Some(&a), "no-such-term").unwrap().is_empty());

    // --- 编辑：改名/改 URL 保留成员关系；同名冲突被拒绝 ---
    let dev_group = catalog.create_group("开发", "", Scope::Workspace(a.clone())).unwrap();
    catalog.replace_group_members(dev_group.id(), std::slice::from_ref(&repo.id)).unwrap();
    let mut updated_draft = repo_draft.clone();
    updated_draft.name = "repo-tools-v2".to_string();
    updated_draft.description = "新版仓库工具".to_string();
    if let McpTransport::Http(config) = &mut updated_draft.transport {
        config.url = "https://mcp.example.com/v2".to_string();
    }
    let updated = catalog.update_mcp_server(&repo.id, updated_draft).unwrap();
    assert_eq!(updated.id, repo.id);
    assert_eq!(updated.scope, Scope::Workspace(a.clone()));
    assert_eq!(updated.name(), "repo-tools-v2");
    assert_eq!(catalog.store().get_capability(&repo.id).unwrap().name, format!("repo-tools-v2@{a}"));
    let group_after =
        catalog.all_groups().unwrap().into_iter().find(|group| group.id() == dev_group.id()).unwrap();
    assert_eq!(group_after.members, vec![repo.id.clone()]);
    assert_eq!(catalog.search_mcp_servers(Some(&a), "新版").unwrap()[0].id, repo.id);

    let mut conflicting = repo_draft;
    conflicting.name = "DOCS".to_string();
    assert!(matches!(
        catalog.update_mcp_server(&repo.id, conflicting).unwrap_err(),
        just_catalog::ServiceError::Conflict { .. }
    ));
    // 失败的编辑不改动原配置/名称
    let after_conflict = catalog.get_mcp_server(&repo.id).unwrap();
    assert_eq!(after_conflict.name(), "repo-tools-v2");

    // --- 删除：配置、capability 与组成员一起清理 ---
    catalog.delete_mcp_server(&repo.id).unwrap();
    assert!(catalog.get_mcp_server(&repo.id).is_err());
    assert!(matches!(
        catalog.delete_mcp_server(&repo.id).unwrap_err(),
        just_catalog::ServiceError::NotFound { .. }
    ));
    let settings = catalog.store().list_app_settings().unwrap();
    assert!(settings.iter().all(|setting| !setting.key.contains(&repo.id)));
    let group_after_delete =
        catalog.all_groups().unwrap().into_iter().find(|group| group.id() == dev_group.id()).unwrap();
    assert!(group_after_delete.members.is_empty());
    assert_eq!(names(&catalog.list_mcp_servers(Some(&a)).unwrap()), vec!["do-cs", "docs", "docs", "unused"]);
    catalog.delete_mcp_server(&docs.id).unwrap();
    assert_eq!(names(&catalog.list_mcp_servers(None).unwrap()), vec!["do-cs", "unused"]);
}

#[test]
fn connection_test_restart_status_and_missing_env_are_reported_without_network() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let stub = Arc::new(StubConnector::new());
    stub.set_tools(
        "docs",
        vec![McpToolSummary::new("search", "搜索文档"), McpToolSummary::new("fetch", "抓取页面")],
    );
    let connector: Arc<dyn Connector> = stub.clone();
    let secret = "runtime-secret-77";
    let secrets = Arc::new(MapSecrets::new([("DOCS_TOKEN", secret)]));
    let catalog = Catalog::with_dependencies(store, dir.path().join("library"), connector, secrets);

    let docs = catalog
        .add_mcp_server(None, stdio("docs", "npx", &["-y", "docs-mcp"], &[("DOCS_TOKEN", "${DOCS_TOKEN}")]))
        .unwrap();
    let remote = catalog
        .add_mcp_server(
            None,
            http("remote", "https://mcp.example.com/mcp", &[("Authorization", "Bearer ${REMOTE_TOKEN}")]),
        )
        .unwrap();
    let initial = catalog.get_mcp_server(&docs.id).unwrap();
    assert_eq!(initial.status.state, McpConnectionState::Disconnected);
    assert_eq!(initial.status.state.label_zh(), "未连接");
    assert_eq!(initial.tool_count(), 0);

    // 测试连接 -> 已连接 + 工具数/工具列表
    let connected = catalog.test_mcp_connection(&docs.id).unwrap();
    assert_eq!(connected.state, McpConnectionState::Connected);
    assert_eq!(connected.state.label_zh(), "已连接");
    assert_eq!(connected.tool_count, 2);
    assert_eq!(
        connected.tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(),
        vec!["search", "fetch"]
    );
    assert!(connected.last_error.is_none());
    assert!(connected.checked_at.is_some());
    let listed = catalog.list_mcp_servers(None).unwrap();
    let docs_listed = listed.iter().find(|record| record.id == docs.id).unwrap();
    assert_eq!(docs_listed.status.state, McpConnectionState::Connected);
    assert_eq!(docs_listed.tool_count(), 2);

    // 单服重启走 connector.restart 并刷新状态
    let restarted = catalog.restart_mcp_server(&docs.id).unwrap();
    assert_eq!(restarted.state, McpConnectionState::Connected);
    assert_eq!(restarted.tool_count, 2);
    let calls = stub.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].action, just_catalog::ConnectorAction::Connect);
    assert_eq!(calls[1].action, just_catalog::ConnectorAction::Restart);
    assert_eq!(calls[0].server_name, "docs");
    assert_eq!(calls[0].env_keys, vec!["DOCS_TOKEN".to_string()]);

    // 连接失败写入状态而不是抛错
    stub.set_failure("docs", Some("上游握手失败"));
    let failed = catalog.test_mcp_connection(&docs.id).unwrap();
    assert_eq!(failed.state, McpConnectionState::Failed);
    assert_eq!(failed.tool_count, 0);
    assert!(failed.last_error.as_deref().unwrap().contains("上游握手失败"));
    assert!(failed.checked_at.is_some());
    assert_eq!(catalog.get_mcp_server(&docs.id).unwrap().status.state, McpConnectionState::Failed);
    stub.set_failure("docs", None);
    assert_eq!(catalog.restart_mcp_server(&docs.id).unwrap().state, McpConnectionState::Connected);

    // 缺少被引用的环境变量：状态失败，错误只提变量名，不调用 connector、不泄露值
    let calls_before = stub.calls().len();
    let missing = catalog.test_mcp_connection(&remote.id).unwrap();
    assert_eq!(missing.state, McpConnectionState::Failed);
    let message = missing.last_error.clone().unwrap();
    assert!(message.contains("REMOTE_TOKEN"), "{message}");
    assert!(!message.contains(secret));
    assert_eq!(stub.calls().len(), calls_before);

    // 修改配置后状态重置为未连接
    let mut changed = docs.draft.clone();
    changed.description = "新的说明".to_string();
    let updated = catalog.update_mcp_server(&docs.id, changed).unwrap();
    assert_eq!(updated.status.state, McpConnectionState::Disconnected);
    assert_eq!(catalog.get_mcp_server(&docs.id).unwrap().status.state, McpConnectionState::Disconnected);

    // 进程内解析出的秘密不落盘
    for entry in fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("catalog.sqlite") {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|window| window == secret.as_bytes()),
                "{name} leaked secret"
            );
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SeenCall {
    server: String,
    env: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    client_secret: Option<String>,
}

#[derive(Default)]
struct RecordingConnector {
    seen: Mutex<Vec<SeenCall>>,
}

impl Connector for RecordingConnector {
    fn connect(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport> {
        self.seen.lock().unwrap().push(SeenCall {
            server: server.server.name.clone(),
            env: server.env.clone(),
            headers: server.headers.clone(),
            client_secret: server.oauth_client_secret.clone(),
        });
        Ok(McpConnectionReport {
            tools: vec![McpToolSummary::new("echo", "回显")],
            server_name: Some(server.server.name.clone()),
            protocol_version: Some("test".to_string()),
        })
    }
}

#[test]
fn resolved_secrets_only_reach_connector_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let secret = "tok-abc-123";
    let header_secret = "hdr-secret-456";
    let oauth_secret = "oauth-secret-789";
    let recorder = Arc::new(RecordingConnector::default());
    let connector: Arc<dyn Connector> = recorder.clone();
    let secrets = Arc::new(MapSecrets::new([
        ("DOCS_TOKEN", secret),
        ("REMOTE_TOKEN", header_secret),
        ("OAUTH_SECRET", oauth_secret),
    ]));
    let catalog = Catalog::with_dependencies(store, dir.path().join("library"), connector, secrets);

    let docs = catalog
        .add_mcp_server(None, stdio("docs", "npx", &["-y", "docs-mcp"], &[("DOCS_TOKEN", "${DOCS_TOKEN}")]))
        .unwrap();
    let mut remote_draft =
        http("remote", "https://mcp.example.com/mcp", &[("Authorization", "Bearer ${REMOTE_TOKEN}")]);
    if let McpTransport::Http(config) = &mut remote_draft.transport {
        config.oauth = Some(OAuthConfig {
            client_id: Some("just-agent".to_string()),
            client_secret: Some("${OAUTH_SECRET}".to_string()),
            ..Default::default()
        });
    }
    let remote = catalog.add_mcp_server(None, remote_draft).unwrap();

    assert_eq!(catalog.test_mcp_connection(&docs.id).unwrap().state, McpConnectionState::Connected);
    assert_eq!(catalog.test_mcp_connection(&remote.id).unwrap().state, McpConnectionState::Connected);
    let seen = recorder.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].server, "docs");
    assert_eq!(seen[0].env.get("DOCS_TOKEN").map(String::as_str), Some(secret));
    assert_eq!(seen[1].server, "remote");
    assert_eq!(seen[1].headers.get("Authorization").cloned(), Some(format!("Bearer {header_secret}")));
    assert_eq!(seen[1].client_secret.as_deref(), Some(oauth_secret));

    // 已解析秘密只在内存里交给 connector；SQLite 与 overlay 都不落盘
    let root = dir.path().join("overlay");
    catalog.materialize_overlay_at(None, "conv-secret", &root).unwrap();
    let mut texts = String::new();
    for entry in fs::read_dir(&root).unwrap() {
        texts.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for path_entry in fs::read_dir(dir.path()).unwrap() {
        let path = path_entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("catalog.sqlite") {
            texts.push_str(&String::from_utf8_lossy(&fs::read(&path).unwrap()));
        }
    }
    for leaked in [secret, header_secret, oauth_secret] {
        assert!(!texts.contains(leaked), "secret leaked to disk: {leaked}");
    }
    assert!(
        texts.contains("${DOCS_TOKEN}")
            && texts.contains("Bearer ${REMOTE_TOKEN}")
            && texts.contains("${OAUTH_SECRET}")
    );

    // Debug 展示同样不包含已解析值
    let record_debug = format!("{:?}", catalog.get_mcp_server(&remote.id).unwrap());
    assert!(!record_debug.contains(header_secret));
    let resolved = just_catalog::resolve_mcp_server(
        &remote.draft,
        &MapSecrets::new([("REMOTE_TOKEN", header_secret), ("OAUTH_SECRET", oauth_secret)]),
    )
    .unwrap();
    let debug = format!("{resolved:?}");
    assert!(!debug.contains(header_secret) && !debug.contains(oauth_secret), "{debug}");
}

#[test]
fn mixed_secret_literals_are_rejected_and_never_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let catalog = default_catalog(store, dir.path().join("library"));
    let env_literal = "literal-env-secret-a1b2";
    let header_literal = "literal-header-secret-c3d4";
    let mixed_env_value = format!("{env_literal}-${{DOCS_TOKEN}}");
    let mixed_env = stdio("docs", "npx", &[], &[("DOCS_TOKEN", mixed_env_value.as_str())]);
    let error = catalog.add_mcp_server(None, mixed_env).unwrap_err();
    assert!(error.message().contains("纯环境变量引用"), "{}", error.message());
    assert!(!error.message().contains(env_literal));
    assert!(!format!("{:?}", error).contains(env_literal));

    let mixed_auth_value = format!("Bearer {header_literal}-${{REMOTE_TOKEN}}");
    let mixed_auth =
        http("remote", "https://example.com/mcp", &[("Authorization", mixed_auth_value.as_str())]);
    let error = catalog.add_mcp_server(None, mixed_auth).unwrap_err();
    assert!(error.message().contains("Bearer"), "{}", error.message());
    assert!(!error.message().contains(header_literal));

    let mixed_key_value = format!("{header_literal}-${{REMOTE_KEY}}");
    let mixed_key = http("remote-key", "https://example.com/mcp", &[("X-Api-Key", mixed_key_value.as_str())]);
    let error = catalog.add_mcp_server(None, mixed_key).unwrap_err();
    assert!(error.message().contains("纯环境变量引用"), "{}", error.message());
    assert!(!error.message().contains(header_literal));

    // 被拒绝的服务器不能留下 capability / 配置 / 成员关系。
    assert!(catalog.list_mcp_servers(None).unwrap().is_empty());
    assert!(catalog.store().list_capabilities_by_kind(CapabilityKind::Mcp).unwrap().is_empty());
    assert!(
        catalog
            .store()
            .list_app_settings()
            .unwrap()
            .iter()
            .all(|setting| !setting.key.starts_with("catalog.mcp."))
    );

    // SQLite（含 WAL/SHM）与 overlay 都不能出现被拒绝的字面量。
    let root = dir.path().join("overlay-empty");
    catalog.materialize_overlay_at(None, "conv-mixed", &root).unwrap();
    let mut disk_text = String::new();
    for entry in fs::read_dir(&root).unwrap() {
        disk_text.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for entry in fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("catalog.sqlite") {
            disk_text.push_str(&String::from_utf8_lossy(&fs::read(&path).unwrap()));
        }
    }
    for forbidden in [env_literal, header_literal, "literal-env-secret", "literal-header-secret"] {
        assert!(!disk_text.contains(forbidden), "rejected literal leaked to disk: {forbidden}");
    }
}
