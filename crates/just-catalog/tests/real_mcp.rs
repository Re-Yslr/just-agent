mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::new_store;
use just_catalog::{
    Catalog, HttpServerConfig, MapSecrets, McpConnectionState, McpConnectionStatus, McpServerDraft,
    McpTransport, OAuthConfig, RealMcpConnector, Scope, StdioServerConfig,
};

fn fake_server() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("catalog")
        .join("mcp")
        .join("fake-mcp-server.mjs")
}

fn node_available() -> bool {
    Command::new("node").arg("--version").output().map(|output| output.status.success()).unwrap_or(false)
}

fn stdio_draft(name: &str, args: &[String], env: &[(&str, &str)], cwd: Option<&Path>) -> McpServerDraft {
    McpServerDraft {
        name: name.to_string(),
        description: String::new(),
        transport: McpTransport::Stdio(StdioServerConfig {
            command: "node".to_string(),
            args: args.to_vec(),
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<BTreeMap<_, _>>(),
            cwd: cwd.map(|path| path.to_string_lossy().to_string()),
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

fn real_catalog(secrets: MapSecrets, timeout: Duration) -> (tempfile::TempDir, Catalog) {
    let dir = tempfile::tempdir().unwrap();
    let store = new_store(dir.path());
    let library = dir.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let catalog = Catalog::with_dependencies(
        store,
        library,
        Arc::new(RealMcpConnector::with_timeout(timeout)),
        Arc::new(secrets),
    );
    (dir, catalog)
}

fn run_probe(draft: McpServerDraft, secrets: MapSecrets, timeout: Duration) -> McpConnectionStatus {
    let (_dir, catalog) = real_catalog(secrets, timeout);
    let record = catalog.add_mcp_server(None, draft).unwrap();
    catalog.test_mcp_connection(&record.id).unwrap()
}

fn token_secrets() -> MapSecrets {
    MapSecrets::new([("FAKE_MCP_TOKEN", "resolved-secret")])
}

#[test]
fn stdio_connector_handshakes_paginates_tools_and_caches_status() {
    if !node_available() {
        eprintln!("node not available; skipping real stdio MCP integration test");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work-dir");
    fs::create_dir_all(&cwd).unwrap();
    let fixture = fake_server().to_string_lossy().to_string();
    let args = vec![fixture, "stdio".to_string(), cwd.to_string_lossy().to_string()];
    let draft = stdio_draft("fake", &args, &[("FAKE_MCP_TOKEN", "$FAKE_MCP_TOKEN")], Some(&cwd));
    let (_catalog_dir, catalog) = real_catalog(token_secrets(), Duration::from_secs(15));
    let record = catalog.add_mcp_server(None, draft).unwrap();
    catalog.set_capability_enabled_at(&record.id, &Scope::Global, Some(true)).unwrap();
    let status = catalog.test_mcp_connection(&record.id).unwrap();
    assert_eq!(status.state, McpConnectionState::Connected, "last_error: {:?}", status.last_error);
    assert_eq!(status.tool_count, 3, "paginated tools merged");
    let tool_names: Vec<&str> = status.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(tool_names, vec!["alpha", "beta", "gamma"]);
    assert_eq!(status.tools[0].description, "Alpha tool");
    assert!(status.last_error.is_none());
    assert!(status.checked_at.is_some());

    // 状态与工具数进入快照供 UI 展示；重启再次真实连接。
    let snapshot = catalog.snapshot(None).unwrap();
    let item = snapshot.item(&record.id).unwrap();
    assert_eq!(item.mcp.as_ref().unwrap().status.state, McpConnectionState::Connected);
    assert_eq!(item.mcp.as_ref().unwrap().tool_count(), 3);
    let restarted = catalog.restart_mcp_server(&record.id).unwrap();
    assert_eq!(restarted.state, McpConnectionState::Connected);
    assert_eq!(restarted.tool_count, 3);

    // 运行时绑定保留 $VAR 引用，不含已解析的明文密钥。
    let bindings = catalog.runtime_mcp_servers(None).unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].config["env"]["FAKE_MCP_TOKEN"], "$FAKE_MCP_TOKEN");
    let text = bindings[0].config.to_string();
    assert!(!text.contains("resolved-secret"), "resolved secret must not leak: {text}");
}

#[test]
fn stdio_failures_report_chinese_reasons_and_never_fake_success() {
    if !node_available() {
        eprintln!("node not available; skipping real stdio MCP failure tests");
        return;
    }
    let fixture = fake_server().to_string_lossy().to_string();
    let token_env = [("FAKE_MCP_TOKEN", "$FAKE_MCP_TOKEN")];

    // JSON-RPC 错误。
    let args = vec![fixture.clone(), "error".to_string()];
    let status = run_probe(
        stdio_draft("rpc-error", &args, &token_env, None),
        token_secrets(),
        Duration::from_secs(10),
    );
    assert_eq!(status.state, McpConnectionState::Failed);
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("协议错误") && message.contains("boom"), "{message}");

    // 环境变量已展开但值不对：服务器返回错误而不是假成功。
    let args = vec![fixture.clone(), "stdio".to_string()];
    let status = run_probe(
        stdio_draft("wrong-token", &args, &token_env, None),
        MapSecrets::new([("FAKE_MCP_TOKEN", "wrong-secret")]),
        Duration::from_secs(10),
    );
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("missing token env"), "env expansion reached the server: {message}");

    // 缺失环境变量在解析阶段即失败。
    let status = run_probe(
        stdio_draft("missing-env", &args, &[("FAKE_MCP_TOKEN", "$NO_SUCH_ENV_VAR_FOR_JUST_TEST")], None),
        MapSecrets::default(),
        Duration::from_secs(10),
    );
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("缺少环境变量"), "{message}");

    // cwd 未生效时服务器报错。
    let dir = tempfile::tempdir().unwrap();
    let args = vec![fixture.clone(), "stdio".to_string(), dir.path().to_string_lossy().to_string()];
    let other = dir.path().join("other-cwd");
    fs::create_dir_all(&other).unwrap();
    let status = run_probe(
        stdio_draft("wrong-cwd", &args, &token_env, Some(&other)),
        token_secrets(),
        Duration::from_secs(10),
    );
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("wrong cwd"), "cwd passed to child: {message}");

    // 畸形响应：非 JSON 噪声 + 退出码。
    let args = vec![fixture.clone(), "garbage".to_string()];
    let status =
        run_probe(stdio_draft("garbage", &args, &token_env, None), token_secrets(), Duration::from_secs(10));
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("无法解析的协议数据"), "{message}");
    assert!(message.contains("退出码 3"), "{message}");

    // 进程在握手期间退出。
    let args = vec![fixture.clone(), "exit".to_string()];
    let status = run_probe(
        stdio_draft("early-exit", &args, &token_env, None),
        token_secrets(),
        Duration::from_secs(10),
    );
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("关闭了连接"), "{message}");
    assert!(message.contains("early-exit"), "{message}");

    // 无效的 tools/list 结果。
    let args = vec![fixture.clone(), "bad-tools".to_string()];
    let status = run_probe(
        stdio_draft("bad-tools", &args, &token_env, None),
        token_secrets(),
        Duration::from_secs(10),
    );
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("工具清单") && message.contains("缺少工具列表"), "{message}");

    // 无法启动的命令。
    let mut draft = stdio_draft("no-command", &[], &[], None);
    if let McpTransport::Stdio(config) = &mut draft.transport {
        config.command = "definitely-not-a-real-command-just-test".to_string();
    }
    let status = run_probe(draft, MapSecrets::default(), Duration::from_secs(5));
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("无法启动连接器「no-command」"), "{message}");
}

#[test]
fn stdio_timeout_kills_the_process_tree_and_reports_timeout() {
    if !node_available() {
        eprintln!("node not available; skipping real stdio MCP timeout test");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let fixture = fake_server().to_string_lossy().to_string();
    let args = vec![fixture, "slow".to_string()];
    let pid_text = pid_file.to_string_lossy().to_string();
    let draft = stdio_draft(
        "slow-server",
        &args,
        &[("FAKE_MCP_TOKEN", "$FAKE_MCP_TOKEN"), ("FAKE_MCP_PID_FILE", &pid_text)],
        None,
    );
    let (_catalog_dir, catalog) = real_catalog(token_secrets(), Duration::from_millis(700));
    let record = catalog.add_mcp_server(None, draft).unwrap();
    let started = Instant::now();
    let status = catalog.test_mcp_connection(&record.id).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(status.state, McpConnectionState::Failed);
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("超时"), "{message}");
    assert!(elapsed >= Duration::from_millis(500), "waited for timeout: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "timeout bounded: {elapsed:?}");
    // 假服务器会拉起一个孙进程并把 pid 写入文件；超时终止整棵进程树后它不应继续存活。
    let mut pid_text_value = None;
    for _ in 0..50 {
        if let Ok(text) = fs::read_to_string(&pid_file) {
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                pid_text_value = Some(trimmed);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = pid_text_value.expect("fake server wrote grandchild pid");
    std::thread::sleep(Duration::from_millis(700));
    #[cfg(windows)]
    {
        let output =
            Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let alive = text.split_whitespace().any(|token| token == pid);
        assert!(!alive, "grandchild process {pid} should be killed: {text}");
    }
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|window| window == b"\r\n\r\n")
}

fn read_http_request(stream: &mut std::net::TcpStream) -> RecordedRequest {
    let mut data: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = find_header_end(&data) {
            break position + 4;
        }
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break data.len();
        }
        data.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&data[..header_end.saturating_sub(4)]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    while data.len() < header_end + content_length {
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
    }
    let body = String::from_utf8_lossy(&data[header_end.min(data.len())..]).to_string();
    RecordedRequest { method, path, headers, body }
}

fn http_json_response(status: u16, value: &serde_json::Value, session: bool) -> String {
    let body = value.to_string();
    let session_header = if session { "Mcp-Session-Id: sess-123\r\n" } else { "" };
    format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{session_header}Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn http_sse_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn spawn_http_mcp_server() -> (String, Arc<Mutex<Vec<RecordedRequest>>>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let slot = Arc::clone(&recorded);
    let handle = std::thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let request = read_http_request(&mut stream);
            let value: serde_json::Value =
                serde_json::from_str(&request.body).unwrap_or(serde_json::Value::Null);
            let id = value.get("id").cloned().unwrap_or(serde_json::Value::Null);
            let method = value.get("method").and_then(|method| method.as_str()).unwrap_or("");
            let response = match method {
                "initialize" => http_json_response(
                    200,
                    &serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "http-fake", "version": "1.0.0" }
                        }
                    }),
                    true,
                ),
                "notifications/initialized" => {
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                }
                "tools/list" => {
                    let cursor = value.pointer("/params/cursor").and_then(|cursor| cursor.as_str());
                    if cursor.is_none() {
                        let notification = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/message",
                            "params": { "data": "working" }
                        });
                        let response = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    { "name": "t1", "description": "Tool one" },
                                    { "name": "t2", "description": "Tool two" }
                                ],
                                "nextCursor": "p2"
                            }
                        });
                        let body =
                            format!(": ping\n\nevent: message\ndata: {notification}\n\ndata: {response}\n\n");
                        http_sse_response(&body)
                    } else if cursor == Some("p2") {
                        http_json_response(
                            200,
                            &serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "tools": [ { "name": "t3", "description": "Tool three" } ] }
                            }),
                            false,
                        )
                    } else {
                        http_json_response(
                            200,
                            &serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "bad cursor" } }),
                            false,
                        )
                    }
                }
                _ => http_json_response(
                    200,
                    &serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }),
                    false,
                ),
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            slot.lock().unwrap().push(request);
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), recorded, handle)
}

#[test]
fn http_connector_handles_json_sse_session_headers_and_status_cache() {
    let (url, recorded, server) = spawn_http_mcp_server();
    let (_dir, catalog) =
        real_catalog(MapSecrets::new([("HTTP_TOKEN", "http-secret-token")]), Duration::from_secs(15));
    let draft = http_draft("remote-http", &url, &[("Authorization", "Bearer ${HTTP_TOKEN}")]);
    let record = catalog.add_mcp_server(None, draft).unwrap();
    catalog.set_capability_enabled_at(&record.id, &Scope::Global, Some(true)).unwrap();
    let status = catalog.test_mcp_connection(&record.id).unwrap();
    server.join().unwrap();
    assert_eq!(status.state, McpConnectionState::Connected, "last_error: {:?}", status.last_error);
    assert_eq!(status.tool_count, 3);
    let names: Vec<&str> = status.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, vec!["t1", "t2", "t3"]);
    let snapshot = catalog.snapshot(None).unwrap();
    assert_eq!(
        snapshot.item(&record.id).unwrap().mcp.as_ref().unwrap().status.state,
        McpConnectionState::Connected
    );
    let recorded = recorded.lock().unwrap().clone();
    assert_eq!(recorded.len(), 4, "initialize, initialized, 2× tools/list");
    assert_eq!(recorded[0].method, "POST");
    assert_eq!(recorded[0].path, "/mcp");
    assert!(recorded[0].body.contains("initialize"));
    assert_eq!(recorded[0].header("Authorization"), Some("Bearer http-secret-token"));
    let content_type = recorded[0].header("Content-Type").unwrap_or("");
    assert!(content_type.contains("application/json"), "{content_type}");
    let accept = recorded[0].header("Accept").unwrap_or("");
    assert!(accept.contains("text/event-stream") && accept.contains("application/json"), "{accept}");
    assert!(recorded[1].body.contains("notifications/initialized"));
    assert_eq!(recorded[1].header("Mcp-Session-Id"), Some("sess-123"));
    assert_eq!(recorded[2].header("Mcp-Protocol-Version"), Some("2025-06-18"));
    assert_eq!(recorded[2].header("Mcp-Session-Id"), Some("sess-123"));
    assert!(recorded[3].body.contains("p2"));
    // 配置里保留 $VAR / Bearer 引用，不保存明文。
    let stored = catalog.get_mcp_server(&record.id).unwrap();
    let summary = format!("{:?}", stored.draft);
    assert!(!summary.contains("http-secret-token"), "secret never persisted or printed: {summary}");
    let bindings = catalog.runtime_mcp_servers(None).unwrap();
    assert_eq!(bindings[0].config["headers"]["Authorization"], "Bearer ${HTTP_TOKEN}");
}

fn spawn_single_response_server(
    status_line: &'static str,
    content_type: &'static str,
    body: &'static str,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _request = read_http_request(&mut stream);
            let response = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), handle)
}

#[test]
fn http_connector_reports_oauth_401_network_and_timeout_errors_in_chinese() {
    // OAuth 配置明确报错，不发起请求。
    let mut oauth_draft = http_draft("oauth-server", "http://127.0.0.1:1/mcp", &[]);
    if let McpTransport::Http(config) = &mut oauth_draft.transport {
        config.oauth = Some(OAuthConfig { client_id: Some("client".to_string()), ..OAuthConfig::default() });
    }
    let (_dir, catalog) = real_catalog(MapSecrets::default(), Duration::from_secs(5));
    let record = catalog.add_mcp_server(None, oauth_draft).unwrap();
    let status = catalog.test_mcp_connection(&record.id).unwrap();
    assert_eq!(status.state, McpConnectionState::Failed);
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("授权登录") && message.contains("不支持"), "{message}");

    // 401：中文说明认证问题并拒绝假成功。
    let (url, server) =
        spawn_single_response_server("401 Unauthorized", "application/json", "{\"error\":\"unauthorized\"}");
    let status =
        run_probe(http_draft("unauthorized", &url, &[]), MapSecrets::default(), Duration::from_secs(5));
    server.join().unwrap();
    let message = status.last_error.clone().unwrap();
    assert_eq!(status.state, McpConnectionState::Failed);
    assert!(message.contains("拒绝访问（状态码 401）") && message.contains("授权登录"), "{message}");

    // 非 JSON 响应。
    let (url, server) = spawn_single_response_server("200 OK", "application/json", "not-json-at-all");
    let status = run_probe(http_draft("bad-json", &url, &[]), MapSecrets::default(), Duration::from_secs(5));
    server.join().unwrap();
    let message = status.last_error.clone().unwrap();
    assert!(message.contains("不是有效数据"), "{message}");

    // 连接被拒绝（无服务监听）。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let status = run_probe(
        http_draft("refused", &format!("http://127.0.0.1:{port}/mcp"), &[]),
        MapSecrets::default(),
        Duration::from_secs(3),
    );
    let message = status.last_error.clone().unwrap();
    assert_eq!(status.state, McpConnectionState::Failed);
    assert!(message.contains("请求连接器「refused」失败"), "{message}");

    // 响应超时（服务器接收请求后不回包）。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_child = Arc::clone(&stop);
    let slow_server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _request = read_http_request(&mut stream);
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(2) && !stop_child.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });
    let started = Instant::now();
    let status = run_probe(
        http_draft("slow-http", &format!("http://127.0.0.1:{port}/mcp"), &[]),
        MapSecrets::default(),
        Duration::from_millis(600),
    );
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    let _ = slow_server.join();
    let message = status.last_error.clone().unwrap();
    assert_eq!(status.state, McpConnectionState::Failed);
    assert!(message.contains("超时"), "{message}");
    assert!(elapsed < Duration::from_secs(8), "HTTP timeout bounded: {elapsed:?}");
}
