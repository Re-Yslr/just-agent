//! 真实 MCP 连接器：stdio 子进程与 streamable HTTP JSON-RPC 探测。
//!
//! - stdio：启动子进程（Windows 下 `CREATE_NO_WINDOW`，超时终止整棵进程树），执行
//!   `initialize` → `notifications/initialized` → `tools/list`（分页）；环境变量引用已在
//!   [`ResolvedMcpServer`] 中于内存里解析，不落盘。
//! - streamable HTTP：经 just-platform-win 的 WinHTTP JSON POST 发送 JSON-RPC，支持
//!   `application/json` 与基础 `text/event-stream` 响应；OAuth / 提供商凭据认证明确报错。
//! - 默认总超时 20 秒；所有错误信息为中文且不包含已解析的密钥。

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use just_contracts::{ServiceError, ServiceResult};
use serde_json::{Value, json};

use crate::mcp::{
    Connector, HttpServerConfig, McpConnectionReport, McpToolSummary, McpTransport, ResolvedMcpServer,
    StdioServerConfig,
};

/// 默认连接探测总超时（20 秒）。
pub const DEFAULT_MCP_TIMEOUT: Duration = Duration::from_secs(20);
/// 当前稳定的 MCP 协议版本（initialize 协商）。
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const MAX_TOOL_PAGES: usize = 50;
const MAX_STDERR_BYTES: usize = 8 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 真实 MCP 连接器：每次 connect/restart 都建立一次全新连接并做真实握手与工具枚举。
#[derive(Debug, Clone)]
pub struct RealMcpConnector {
    timeout: Duration,
}

impl Default for RealMcpConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl RealMcpConnector {
    /// 使用默认 20 秒超时。
    pub fn new() -> Self {
        Self { timeout: DEFAULT_MCP_TIMEOUT }
    }

    /// 使用自定义总超时（测试用）。
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }

    /// 当前总超时。
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Connector for RealMcpConnector {
    fn connect(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport> {
        match &server.server.transport {
            McpTransport::Stdio(config) => connect_stdio(server, config, self.timeout),
            McpTransport::Http(config) => connect_http(server, config, self.timeout),
        }
    }
}

fn timeout_error(name: &str, timeout: Duration) -> ServiceError {
    ServiceError::unavailable(format!("等待连接器「{name}」响应超时（{} 秒）", timeout.as_secs_f64()))
}

fn rpc_error(name: &str, error: &Value) -> ServiceError {
    let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
    let message = error.get("message").and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
    ServiceError::unavailable(format!(
        "连接器「{name}」返回协议错误：{}（代码 {code}）",
        message.unwrap_or("未知错误")
    ))
}

fn expand_home(path: &str) -> std::path::PathBuf {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = crate::skill::user_home_dir() {
            return home.join(rest);
        }
    } else if trimmed == "~" {
        if let Some(home) = crate::skill::user_home_dir() {
            return home;
        }
    }
    std::path::PathBuf::from(trimmed)
}

// ---------------------------------------------------------------------------
// stdio
// ---------------------------------------------------------------------------

fn connect_stdio(
    server: &ResolvedMcpServer,
    config: &StdioServerConfig,
    timeout: Duration,
) -> ServiceResult<McpConnectionReport> {
    let name = server.server.name.as_str();
    let mut command = Command::new(&config.command);
    command.args(&config.args);
    // 继承父进程环境；显式 env 覆盖（值里的 $VAR 已在内存中解析）。
    for (key, value) in &server.env {
        command.env(key, value);
    }
    let cwd = config.cwd.as_deref().map(str::trim).filter(|text| !text.is_empty());
    if let Some(cwd) = cwd {
        let path = expand_home(cwd);
        if !path.is_dir() {
            return Err(ServiceError::unavailable(format!(
                "连接器「{name}」的工作目录不存在：{}",
                path.display()
            )));
        }
        command.current_dir(path);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|error| {
        ServiceError::unavailable(format!("无法启动连接器「{name}」：{error}（命令：{}）", config.command))
    })?;
    let result = run_stdio_session(&mut child, name, timeout);
    terminate_process_tree(&mut child);
    result
}

fn run_stdio_session(child: &mut Child, name: &str, timeout: Duration) -> ServiceResult<McpConnectionReport> {
    let deadline = Instant::now() + timeout;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ServiceError::unavailable(format!("无法打开连接器「{name}」的标准输入")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ServiceError::unavailable(format!("无法打开连接器「{name}」的标准输出")))?;
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel::<String>();
    let _ = std::thread::Builder::new().name("just-catalog-mcp-stdout".to_string()).spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = stderr {
        let slot = Arc::clone(&stderr_tail);
        let _ = std::thread::Builder::new().name("just-catalog-mcp-stderr".to_string()).spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.push_str(&line);
                guard.push('\n');
                if guard.len() > MAX_STDERR_BYTES {
                    let mut cut = guard.len() - MAX_STDERR_BYTES;
                    while cut < guard.len() && !guard.is_char_boundary(cut) {
                        cut += 1;
                    }
                    guard.drain(..cut);
                }
            }
        });
    }
    let mut context = StdioContext { name, child, rx, deadline, timeout, invalid_lines: 0 };
    let init_id = 1u64;
    send_stdio(
        &mut stdin,
        name,
        &json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "Just Agent", "version": env!("CARGO_PKG_VERSION") }
            }
        }),
    )?;
    let init_result = wait_for_response(&mut context, &mut stdin, init_id, Some(&stderr_tail))?;
    if !init_result.is_object() {
        return Err(ServiceError::unavailable(format!("连接器「{name}」的初始化响应不是有效对象")));
    }
    let protocol_version = init_result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(MCP_PROTOCOL_VERSION)
        .to_string();
    let server_name = init_result
        .get("serverInfo")
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    send_stdio(&mut stdin, name, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
    let mut tools: Vec<McpToolSummary> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    for page in 0..MAX_TOOL_PAGES {
        let id = 2u64 + page as u64;
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        send_stdio(
            &mut stdin,
            name,
            &json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": params}),
        )?;
        let result = wait_for_response(&mut context, &mut stdin, id, Some(&stderr_tail))?;
        let Some(object) = result.as_object() else {
            return Err(ServiceError::unavailable(format!(
                "连接器「{name}」的工具清单响应格式无效（应为对象）"
            )));
        };
        let Some(list) = object.get("tools").and_then(Value::as_array) else {
            return Err(ServiceError::unavailable(format!("连接器「{name}」的工具清单响应缺少工具列表")));
        };
        for tool in list {
            let Some(tool_name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            if tool_name.trim().is_empty() {
                continue;
            }
            let description = tool.get("description").and_then(Value::as_str).unwrap_or("");
            tools.push(McpToolSummary::new(tool_name, description));
        }
        match object
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|cursor| !cursor.is_empty())
        {
            Some(next) => {
                if !seen_cursors.insert(next.to_string()) {
                    break;
                }
                cursor = Some(next.to_string());
            }
            None => break,
        }
    }
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    tools.retain(|tool| seen_names.insert(tool.name.clone()));
    Ok(McpConnectionReport { tools, server_name, protocol_version: Some(protocol_version) })
}

struct StdioContext<'a> {
    name: &'a str,
    child: &'a mut Child,
    rx: Receiver<String>,
    deadline: Instant,
    timeout: Duration,
    invalid_lines: usize,
}

fn send_stdio(stdin: &mut ChildStdin, name: &str, value: &Value) -> ServiceResult<()> {
    let mut text = serde_json::to_string(value)
        .map_err(|error| ServiceError::internal(format!("无法构造发给连接器的协议请求：{error}")))?;
    text.push('\n');
    stdin
        .write_all(text.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|error| ServiceError::unavailable(format!("向连接器「{name}」发送请求失败：{error}")))
}

fn wait_for_response(
    context: &mut StdioContext<'_>,
    stdin: &mut ChildStdin,
    id: u64,
    stderr_tail: Option<&Arc<Mutex<String>>>,
) -> ServiceResult<Value> {
    loop {
        let remaining =
            context.deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero());
        let Some(remaining) = remaining else {
            return Err(timeout_error(context.name, context.timeout));
        };
        match context.rx.recv_timeout(remaining) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
                    context.invalid_lines += 1;
                    continue;
                };
                let message_id = message.get("id").and_then(Value::as_u64);
                let has_method = message.get("method").and_then(Value::as_str).is_some();
                if has_method {
                    if let Some(server_request_id) = message.get("id").cloned() {
                        // 服务端发起的请求（如 roots/list）：本探测不支持，回错误后继续等待。
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": server_request_id,
                            "error": { "code": -32601, "message": "Just Agent 连接测试不支持该请求" }
                        });
                        let _ = send_stdio(stdin, context.name, &reply);
                    }
                    continue;
                }
                if message_id == Some(id) {
                    if let Some(error) = message.get("error") {
                        return Err(rpc_error(context.name, error));
                    }
                    return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err(timeout_error(context.name, context.timeout));
            }
            Err(RecvTimeoutError::Disconnected) => {
                // stdout 的 EOF 往往比进程退出状态早到几毫秒：短暂等待以拿到退出码/标准错误。
                let mut status = context.child.try_wait().ok().flatten();
                for _ in 0..30 {
                    if status.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    status = context.child.try_wait().ok().flatten();
                }
                if status.is_none() {
                    std::thread::sleep(Duration::from_millis(30));
                    status = context.child.try_wait().ok().flatten();
                }
                let stderr = stderr_tail
                    .map(|slot| {
                        slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).trim().to_string()
                    })
                    .unwrap_or_default();
                let stderr_hint =
                    if stderr.is_empty() { String::new() } else { format!("；标准错误：{stderr}") };
                let exit_hint = match status {
                    Some(status) => format!(
                        "（退出码 {}）",
                        status.code().map(|code| code.to_string()).unwrap_or_else(|| "未知".to_string())
                    ),
                    None => String::new(),
                };
                if context.invalid_lines > 0 {
                    return Err(ServiceError::unavailable(format!(
                        "连接器「{}」返回了 {} 行无法解析的协议数据并关闭了连接{exit_hint}{stderr_hint}",
                        context.name, context.invalid_lines
                    )));
                }
                return Err(ServiceError::unavailable(format!(
                    "连接器「{}」在握手期间关闭了连接{exit_hint}{stderr_hint}",
                    context.name
                )));
            }
        }
    }
}

fn terminate_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

// ---------------------------------------------------------------------------
// streamable HTTP
// ---------------------------------------------------------------------------

struct HttpResponse {
    status: u32,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

#[cfg(windows)]
fn http_post_json(
    url: &str,
    headers: &[(String, String)],
    body: &str,
    timeout_ms: u32,
) -> Result<HttpResponse, String> {
    let response = just_platform_win::post_json(url, headers, body, timeout_ms)?;
    Ok(HttpResponse { status: response.status, headers: response.headers, body: response.body })
}

#[cfg(not(windows))]
fn http_post_json(
    _url: &str,
    _headers: &[(String, String)],
    _body: &str,
    _timeout_ms: u32,
) -> Result<HttpResponse, String> {
    Err("当前系统暂不支持网络连接器测试".to_string())
}

fn extract_http_error(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(message) = value.get("error").and_then(|error| {
            error
                .as_str()
                .map(str::to_owned)
                .or_else(|| error.get("message").and_then(Value::as_str).map(str::to_owned))
        }) {
            return message;
        }
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            return message.to_owned();
        }
    }
    body.trim().chars().take(240).collect()
}

struct HttpSession<'a> {
    name: &'a str,
    url: &'a str,
    headers: Vec<(String, String)>,
    deadline: Instant,
    timeout: Duration,
    session_id: Option<String>,
    protocol_version: String,
}

impl HttpSession<'_> {
    fn post(&mut self, request: &Value) -> ServiceResult<Vec<Value>> {
        let Some(remaining) =
            self.deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())
        else {
            return Err(timeout_error(self.name, self.timeout));
        };
        let timeout_ms = u32::try_from(remaining.as_millis().max(1)).unwrap_or(u32::MAX);
        let mut headers = self.headers.clone();
        headers.push(("MCP-Protocol-Version".to_string(), self.protocol_version.clone()));
        if let Some(session_id) = &self.session_id {
            headers.push(("Mcp-Session-Id".to_string(), session_id.clone()));
        }
        let body = serde_json::to_string(request)
            .map_err(|error| ServiceError::internal(format!("无法构造发给连接器的协议请求：{error}")))?;
        let response = http_post_json(self.url, &headers, &body, timeout_ms).map_err(|error| {
            // WinHTTP 在服务器超时后才断开连接时可能回报 12152/12030（无效响应/连接中断），
            // 而不是 12002 超时；只要已经越过本次调用的总截止时间，就统一按超时报告。
            if Instant::now() >= self.deadline
                || error.contains("超时")
                || error.contains("操作超时")
                || error.contains("timed out")
            {
                timeout_error(self.name, self.timeout)
            } else {
                ServiceError::unavailable(format!("请求连接器「{}」失败：{error}", self.name))
            }
        })?;
        if let Some(session_id) = response.header("Mcp-Session-Id") {
            if !session_id.trim().is_empty() {
                self.session_id = Some(session_id.trim().to_string());
            }
        }
        if response.status == 401 || response.status == 403 {
            return Err(ServiceError::unavailable(format!(
                "连接器「{}」拒绝访问（状态码 {}）：需要认证；请在请求头中配置访问令牌的环境变量引用（当前连接测试不支持授权登录流程）",
                self.name, response.status
            )));
        }
        if !(200..=299).contains(&response.status) {
            let detail = extract_http_error(&response.body);
            let suffix = if detail.is_empty() { String::new() } else { format!("：{detail}") };
            return Err(ServiceError::unavailable(format!(
                "连接器「{}」返回状态码 {}{suffix}",
                self.name, response.status
            )));
        }
        let content_type = response.header("Content-Type").unwrap_or("").to_ascii_lowercase();
        if content_type.contains("text/event-stream") {
            parse_sse_messages(&response.body).map_err(|error| {
                ServiceError::unavailable(format!("连接器「{}」的事件流响应无效：{error}", self.name))
            })
        } else if response.body.trim().is_empty() {
            Ok(Vec::new())
        } else {
            let value: Value = serde_json::from_str(&response.body).map_err(|error| {
                ServiceError::unavailable(format!("连接器「{}」返回的不是有效数据：{error}", self.name))
            })?;
            match value {
                Value::Array(items) => Ok(items),
                other => Ok(vec![other]),
            }
        }
    }

    fn call(&mut self, id: u64, method: &str, params: Value) -> ServiceResult<Value> {
        let messages = self.post(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        for message in messages {
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = message.get("error") {
                    return Err(rpc_error(self.name, error));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
        Err(ServiceError::unavailable(format!(
            "连接器「{}」的响应中没有匹配的协议结果（方法 {method}）",
            self.name
        )))
    }

    fn notify(&mut self, method: &str) -> ServiceResult<()> {
        self.post(&json!({"jsonrpc": "2.0", "method": method}))?;
        Ok(())
    }
}

fn connect_http(
    server: &ResolvedMcpServer,
    config: &HttpServerConfig,
    timeout: Duration,
) -> ServiceResult<McpConnectionReport> {
    let name = server.server.name.as_str();
    if config.oauth.is_some() {
        return Err(ServiceError::unavailable(format!(
            "连接器「{name}」使用授权登录；当前连接测试不支持授权登录流程，请在请求头中配置访问令牌的环境变量引用"
        )));
    }
    if config.auth.is_some() {
        return Err(ServiceError::unavailable(format!(
            "连接器「{name}」使用 pi 提供商凭据认证；当前连接测试不支持该认证方式，请在请求头中配置访问令牌的环境变量引用"
        )));
    }
    let headers: Vec<(String, String)> =
        server.headers.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    let mut session = HttpSession {
        name,
        url: config.url.trim(),
        headers,
        deadline: Instant::now() + timeout,
        timeout,
        session_id: None,
        protocol_version: MCP_PROTOCOL_VERSION.to_string(),
    };
    let init_result = session.call(
        1,
        "initialize",
        json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "Just Agent", "version": env!("CARGO_PKG_VERSION") }
        }),
    )?;
    if !init_result.is_object() {
        return Err(ServiceError::unavailable(format!("连接器「{name}」的初始化响应不是有效对象")));
    }
    let protocol_version = init_result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(MCP_PROTOCOL_VERSION)
        .to_string();
    session.protocol_version = protocol_version.clone();
    let server_name = init_result
        .get("serverInfo")
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    session.notify("notifications/initialized")?;
    let mut tools: Vec<McpToolSummary> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    for page in 0..MAX_TOOL_PAGES {
        let id = 2u64 + page as u64;
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let result = session.call(id, "tools/list", params)?;
        let Some(object) = result.as_object() else {
            return Err(ServiceError::unavailable(format!(
                "连接器「{name}」的工具清单响应格式无效（应为对象）"
            )));
        };
        let Some(list) = object.get("tools").and_then(Value::as_array) else {
            return Err(ServiceError::unavailable(format!("连接器「{name}」的工具清单响应缺少工具列表")));
        };
        for tool in list {
            let Some(tool_name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            if tool_name.trim().is_empty() {
                continue;
            }
            let description = tool.get("description").and_then(Value::as_str).unwrap_or("");
            tools.push(McpToolSummary::new(tool_name, description));
        }
        match object
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|cursor| !cursor.is_empty())
        {
            Some(next) => {
                if !seen_cursors.insert(next.to_string()) {
                    break;
                }
                cursor = Some(next.to_string());
            }
            None => break,
        }
    }
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    tools.retain(|tool| seen_names.insert(tool.name.clone()));
    Ok(McpConnectionReport { tools, server_name, protocol_version: Some(protocol_version) })
}

/// 解析基础 SSE 响应体：按空行分隔事件，合并 `data:` 行并逐个解析为 JSON-RPC 消息。
pub fn parse_sse_messages(body: &str) -> Result<Vec<Value>, String> {
    let mut messages: Vec<Value> = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let flush = |lines: &mut Vec<String>, out: &mut Vec<Value>| -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        let payload = lines.join("\n");
        lines.clear();
        let trimmed = payload.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return Ok(());
        }
        let value: Value =
            serde_json::from_str(trimmed).map_err(|error| format!("事件流数据不是有效内容：{error}"))?;
        out.push(value);
        Ok(())
    };
    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            flush(&mut data_lines, &mut messages)?;
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
    }
    flush(&mut data_lines, &mut messages)?;
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_sse_bodies() {
        let messages = parse_sse_messages(
            ": keep-alive\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
        )
        .unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["id"], json!(1));
        let multi = parse_sse_messages("data: {\"a\":\ndata: 1}\n\n").unwrap();
        assert_eq!(multi[0]["a"], json!(1));
        assert!(parse_sse_messages("data: not-json\n\n").is_err());
    }

    #[test]
    fn formats_rpc_errors_in_chinese() {
        let error = rpc_error("docs", &json!({"code": -32601, "message": "Method not found"}));
        assert!(error.message().contains("连接器「docs」返回协议错误：Method not found（代码 -32601）"));
        assert!(timeout_error("docs", Duration::from_secs(20)).message().contains("超时（20 秒）"));
    }
}
