//! 原生 MCP 运行时客户端：stdio JSON-RPC 行协议与 streamable HTTP。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// MCP 工具定义。
#[derive(Debug, Clone)]
pub struct McpToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// 一个长驻 MCP 客户端（每个服务器一个）。
pub struct McpClient {
    server_name: String,
    transport: Transport,
    next_id: u64,
    pub tools: Vec<McpToolDef>,
    pub protocol_version: String,
}

enum Transport {
    Stdio { child: Child, stdin: ChildStdin, lines: Receiver<String> },
    Http { url: String, headers: Vec<(String, String)>, session_id: Option<String> },
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if let Transport::Stdio { child, .. } = &mut self.transport {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 展开 `${NAME}` / `$NAME` 形式的环境变量引用（未设置时保留原文以便服务器报错）。
pub fn expand_env_refs(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let chars: Vec<char> = value.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '$' {
            let mut name = String::new();
            let mut cursor = index + 1;
            let braced = cursor < chars.len() && chars[cursor] == '{';
            if braced {
                cursor += 1;
            }
            while cursor < chars.len() {
                let ch = chars[cursor];
                if braced && ch == '}' {
                    break;
                }
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    name.push(ch);
                    cursor += 1;
                } else {
                    break;
                }
            }
            if !name.is_empty() && braced && cursor < chars.len() && chars[cursor] == '}' {
                cursor += 1;
            }
            if !name.is_empty() {
                if let Ok(replaced) = std::env::var(&name) {
                    out.push_str(&replaced);
                } else {
                    out.extend(&chars[index..cursor]);
                }
                index = cursor;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

impl McpClient {
    /// 启动 stdio 服务器并完成 initialize + tools/list。
    pub fn connect_stdio(
        server_name: &str,
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        cwd: Option<&str>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(command);
        cmd.args(args);
        for (key, value) in env {
            cmd.env(key, expand_env_refs(value));
        }
        if let Some(cwd) = cwd.map(str::trim).filter(|cwd| !cwd.is_empty()) {
            cmd.current_dir(PathBuf::from(cwd));
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("无法启动连接器「{server_name}」：{error}（命令：{command}）"))?;
        let stdin = child.stdin.take().ok_or_else(|| format!("连接器「{server_name}」缺少标准输入"))?;
        let stdout = child.stdout.take().ok_or_else(|| format!("连接器「{server_name}」缺少标准输出"))?;
        if let Some(stderr) = child.stderr.take() {
            let _ = thread::Builder::new().name("just-mcp-stderr".to_owned()).spawn(move || {
                let reader = BufReader::new(stderr);
                for _ in reader.lines() {}
            });
        }
        let (tx, rx) = mpsc::channel::<String>();
        let _ = thread::Builder::new().name("just-mcp-stdout".to_owned()).spawn(move || {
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
        let mut client = Self {
            server_name: server_name.to_owned(),
            transport: Transport::Stdio { child, stdin, lines: rx },
            next_id: 1,
            tools: Vec::new(),
            protocol_version: String::new(),
        };
        client.initialize(timeout)?;
        client.refresh_tools(timeout)?;
        Ok(client)
    }

    /// 连接 streamable HTTP 服务器并完成 initialize + tools/list。
    pub fn connect_http(
        server_name: &str,
        url: &str,
        headers: &BTreeMap<String, String>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let headers: Vec<(String, String)> =
            headers.iter().map(|(key, value)| (key.clone(), expand_env_refs(value))).collect();
        let mut client = Self {
            server_name: server_name.to_owned(),
            transport: Transport::Http { url: url.to_owned(), headers, session_id: None },
            next_id: 1,
            tools: Vec::new(),
            protocol_version: String::new(),
        };
        client.initialize(timeout)?;
        client.refresh_tools(timeout)?;
        Ok(client)
    }

    fn initialize(&mut self, timeout: Duration) -> Result<(), String> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "just-agent", "version": env!("CARGO_PKG_VERSION")}
            }),
            timeout,
        )?;
        self.protocol_version =
            result.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-03-26").to_owned();
        self.notify("notifications/initialized", json!({}))?;
        Ok(())
    }

    fn refresh_tools(&mut self, timeout: Duration) -> Result<(), String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let result = self.request("tools/list", params, timeout)?;
            if let Some(items) = result.get("tools").and_then(Value::as_array) {
                for item in items {
                    let Some(name) = item.get("name").and_then(Value::as_str).filter(|name| !name.is_empty())
                    else {
                        continue;
                    };
                    let description =
                        item.get("description").and_then(Value::as_str).unwrap_or("").to_owned();
                    let schema =
                        item.get("inputSchema").filter(|schema| schema.is_object()).cloned().unwrap_or_else(
                            || json!({"type": "object", "properties": {}, "additionalProperties": false}),
                        );
                    tools.push(McpToolDef { name: name.to_owned(), description, input_schema: schema });
                }
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        self.tools = tools;
        Ok(())
    }

    /// 调用工具，返回（文本结果，是否错误）。
    pub fn call_tool(
        &mut self,
        tool: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<(String, bool), String> {
        let result = self.request("tools/call", json!({"name": tool, "arguments": arguments}), timeout)?;
        let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let mut parts = Vec::new();
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for item in content {
                match item.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            parts.push(text.to_owned());
                        }
                    }
                    "image" => {
                        let mime = item.get("mimeType").and_then(Value::as_str).unwrap_or("image/png");
                        parts.push(format!("[image: {mime}]"));
                    }
                    "resource" => {
                        let text = item
                            .pointer("/resource/text")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                item.pointer("/resource/uri")
                                    .and_then(Value::as_str)
                                    .unwrap_or("[resource]")
                                    .to_owned()
                            });
                        parts.push(text);
                    }
                    other => parts.push(format!("[{other}: {}]", item)),
                }
            }
        } else if let Some(structured) = result.get("structuredContent") {
            parts.push(structured.to_string());
        }
        let text = if parts.is_empty() { result.to_string() } else { parts.join("\n") };
        Ok((text, is_error))
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        match &mut self.transport {
            Transport::Stdio { stdin, lines, .. } => {
                let line = serde_json::to_string(&message).map_err(|error| error.to_string())?;
                writeln!(stdin, "{line}")
                    .map_err(|error| format!("连接器「{}」写入失败：{error}", self.server_name))?;
                stdin.flush().map_err(|error| format!("连接器「{}」刷新失败：{error}", self.server_name))?;
                let deadline = Instant::now() + timeout;
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(format!("连接器「{}」请求 {method} 超时", self.server_name));
                    }
                    let line = lines
                        .recv_timeout(remaining)
                        .map_err(|_| format!("连接器「{}」请求 {method} 超时或已退出", self.server_name))?;
                    let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let message = error.get("message").and_then(Value::as_str).unwrap_or("未知 MCP 错误");
                        return Err(format!("连接器「{}」返回错误：{message}", self.server_name));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            Transport::Http { url, headers, session_id } => {
                let body = serde_json::to_string(&message).map_err(|error| error.to_string())?;
                let mut request_headers = headers.clone();
                if let Some(session) = session_id.as_deref() {
                    request_headers.push(("Mcp-Session-Id".to_owned(), session.to_owned()));
                }
                request_headers.push(("MCP-Protocol-Version".to_owned(), self.protocol_version.clone()));
                let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX).max(1000);
                let response = just_platform_win::post_json(url, &request_headers, &body, timeout_ms)
                    .map_err(|error| format!("连接器「{}」HTTP 请求失败：{error}", self.server_name))?;
                if let Some(new_session) = response.header("mcp-session-id") {
                    *session_id = Some(new_session.to_owned());
                }
                if !(200..300).contains(&response.status) {
                    let detail = response.body.chars().take(500).collect::<String>();
                    return Err(format!("连接器「{}」HTTP {}：{detail}", self.server_name, response.status));
                }
                let content_type = response.header("content-type").unwrap_or("").to_ascii_lowercase();
                let messages = if content_type.contains("text/event-stream") {
                    parse_sse_json(&response.body)
                } else {
                    serde_json::from_str::<Value>(&response.body).map(|value| vec![value]).unwrap_or_default()
                };
                for value in messages {
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let message = error.get("message").and_then(Value::as_str).unwrap_or("未知 MCP 错误");
                        return Err(format!("连接器「{}」返回错误：{message}", self.server_name));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
                Err(format!("连接器「{}」HTTP 响应中没有匹配 {method} 的响应", self.server_name))
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        match &mut self.transport {
            Transport::Stdio { stdin, .. } => {
                let line = serde_json::to_string(&message).map_err(|error| error.to_string())?;
                writeln!(stdin, "{line}").map_err(|error| format!("写入通知失败：{error}"))?;
                stdin.flush().map_err(|error| format!("刷新通知失败：{error}"))?;
                Ok(())
            }
            Transport::Http { url, headers, session_id } => {
                let body = serde_json::to_string(&message).map_err(|error| error.to_string())?;
                let mut request_headers = headers.clone();
                if let Some(session) = session_id.as_deref() {
                    request_headers.push(("Mcp-Session-Id".to_owned(), session.to_owned()));
                }
                let _ = just_platform_win::post_json(url, &request_headers, &body, 15_000)?;
                Ok(())
            }
        }
    }
}

fn parse_sse_json(body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let flush = |lines: &mut Vec<String>, out: &mut Vec<Value>| {
        if lines.is_empty() {
            return;
        }
        let payload = lines.join("\n");
        lines.clear();
        if let Ok(value) = serde_json::from_str::<Value>(&payload) {
            out.push(value);
        }
    };
    for line in body.lines() {
        if line.is_empty() {
            flush(&mut data_lines, &mut out);
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_owned());
        }
    }
    flush(&mut data_lines, &mut out);
    out
}

/// 工具名安全化：MCP 工具名映射为 `mcp__<server>__<tool>`，仅保留字母数字下划线连字符。
pub fn mcp_tool_spec_name(server: &str, tool: &str) -> String {
    fn clean(raw: &str) -> String {
        raw.chars()
            .map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' { ch } else { '_' })
            .collect()
    }
    format!("mcp__{}__{}", clean(server), clean(tool))
}
