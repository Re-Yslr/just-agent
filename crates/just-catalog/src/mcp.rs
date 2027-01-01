//! MCP 服务器配置模型、校验、连接器抽象与离线 stub。
//!
//! 这里不发起任何真实网络连接，也不执行外部命令。敏感的环境变量/请求头/密钥只能
//! 以纯环境变量引用（`$VAR` / `${VAR}`）保存；`Authorization` 额外允许固定的 `Bearer `
//! 前缀加纯引用。展示全部脱敏；解析后的秘密只在内存中交给 [`Connector`]。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use just_contracts::{ServiceError, ServiceResult, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// MCP 服务器名最大长度。
pub const MAX_SERVER_NAME_CHARS: usize = 64;

// ---------------------------------------------------------------------------
// 环境变量引用与脱敏
// ---------------------------------------------------------------------------

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn collect_env_references(value: &str, refs: &mut Vec<String>) {
    let bytes = value.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'$' {
            if bytes.get(index + 1) == Some(&b'{') {
                if let Some(end) = value[index + 2..].find('}') {
                    let name = &value[index + 2..index + 2 + end];
                    if is_env_name(name) {
                        if !refs.iter().any(|existing| existing == name) {
                            refs.push(name.to_string());
                        }
                        index = index + 2 + end + 1;
                        continue;
                    }
                }
            } else if index + 1 < bytes.len() {
                let rest = &value[index + 1..];
                let len =
                    rest.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
                if len > 0 {
                    let first = rest.as_bytes()[0];
                    if first.is_ascii_alphabetic() || first == b'_' {
                        let name = &rest[..len];
                        if !refs.iter().any(|existing| existing == name) {
                            refs.push(name.to_string());
                        }
                        index += 1 + len;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
}

/// 是否包含 `${NAME}` 或 `$NAME` 形式的环境变量引用。
pub fn has_env_reference(value: &str) -> bool {
    let mut refs = Vec::new();
    collect_env_references(value, &mut refs);
    !refs.is_empty()
}

/// 整个值是否就是一个环境变量引用（`${NAME}` 或 `$NAME`）。
pub fn is_env_reference(value: &str) -> bool {
    let trimmed = value.trim();
    for prefix in ["${", "$"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if prefix == "${" {
                if let Some(name) = rest.strip_suffix('}') {
                    return is_env_name(name);
                }
                return false;
            }
            return is_env_name(rest);
        }
    }
    false
}

/// 列出值中引用的环境变量名（去重、保持出现顺序）。
pub fn env_reference_names(value: &str) -> Vec<String> {
    let mut refs = Vec::new();
    collect_env_references(value, &mut refs);
    refs
}

/// 用于展示的秘密值：纯引用原样显示，其余一律隐藏（包括 `!command`）。
pub fn redact_secret_value(value: &str) -> String {
    let trimmed = value.trim();
    if is_env_reference(trimmed) {
        return trimmed.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("Bearer ") {
        if is_env_reference(rest) && rest.trim() == rest {
            return format!("Bearer {rest}");
        }
    }
    "******".to_string()
}

/// 环境变量/OAuth 密钥只接受纯引用：Debug 与摘要只展示纯引用，其余一律隐藏。
fn redact_env_value(value: &str) -> String {
    if is_env_reference(value) { value.trim().to_string() } else { "******".to_string() }
}

fn key_is_sensitive(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const NEEDLES: [&str; 10] =
        ["token", "secret", "password", "passwd", "pwd", "api-key", "apikey", "auth", "cookie", "credential"];
    NEEDLES.iter().any(|needle| lower.contains(needle))
        || lower == "key"
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || lower.contains("private")
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn redacted_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut hide_next = false;
    for arg in args {
        if hide_next {
            out.push("******".to_string());
            hide_next = false;
            continue;
        }
        if let Some((flag, _value)) = arg.split_once('=') {
            if flag.starts_with('-') && key_is_sensitive(flag.trim_start_matches('-')) {
                out.push(format!("{flag}=******"));
                continue;
            }
        }
        if arg.starts_with('-') && !arg.contains('=') && key_is_sensitive(arg.trim_start_matches('-')) {
            out.push(arg.clone());
            hide_next = true;
            continue;
        }
        out.push(arg.clone());
    }
    if hide_next {
        out.push("******".to_string());
    }
    out
}

// ---------------------------------------------------------------------------
// 配置模型
// ---------------------------------------------------------------------------

/// stdio MCP 服务器配置（对应 pi `mcp.json` 的 command/args/env/cwd）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StdioServerConfig {
    /// 可执行文件名或路径；不是 shell 命令串。
    pub command: String,
    /// 传给命令的参数。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// 子进程环境变量；敏感键只能填写纯环境变量引用（`$VAR` 或 `${VAR}`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// 子进程工作目录；相对路径由 pi 按其规则解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl fmt::Debug for StdioServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdioServerConfig")
            .field("command", &self.command)
            .field("args", &redacted_args(&self.args))
            .field(
                "env",
                &self
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), redact_env_value(value)))
                    .collect::<BTreeMap<String, String>>(),
            )
            .field("cwd", &self.cwd)
            .finish()
    }
}

/// OAuth 客户端配置（camelCase 序列化，与 pi `mcp.json` 一致）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OAuthConfig {
    /// 预注册的 OAuth client id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// 客户端密钥，必须是纯环境变量引用（`$VAR` 或 `${VAR}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// 本地回调端口。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// 本地回调 URL：仅要求 loopback（localhost / 127.0.0.1 / [::1]）http、无 query/fragment，路径不限；
    /// `clientRegistration=cimd` 时必须是 localhost 或 127.0.0.1 的 `/callback`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    /// 申请的 scope（空格分隔）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 动态注册时使用的 client name。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    /// 客户端注册方式：auto / dcr / cimd。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_registration: Option<String>,
    /// 授权服务器元数据地址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_server_metadata_url: Option<String>,
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_deref().map(redact_env_value))
            .field("callback_port", &self.callback_port)
            .field("callback_url", &self.callback_url)
            .field("scope", &self.scope)
            .field("client_name", &self.client_name)
            .field("client_registration", &self.client_registration)
            .field("auth_server_metadata_url", &self.auth_server_metadata_url)
            .finish()
    }
}

/// 使用 pi 提供商凭据（`auth`）而不是 OAuth。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAuthConfig {
    /// pi 提供商 id。
    pub provider: String,
}

/// streamable HTTP MCP 服务器配置（对应 pi `mcp.json` 的 url/headers/oauth/auth）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HttpServerConfig {
    /// streamable HTTP 端点（仅 http/https）。
    pub url: String,
    /// 请求头；敏感头只能填写纯环境变量引用（`$VAR` / `${VAR}`）；`Authorization` 允许固定的
    /// `Bearer ` 前缀加纯引用，其余任何字面量组合都会被拒绝。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// 可选 OAuth 配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthConfig>,
    /// 可选 pi 提供商凭据配置（与 oauth 互斥）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<ProviderAuthConfig>,
}

impl fmt::Debug for HttpServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpServerConfig")
            .field("url", &self.url)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("oauth", &self.oauth)
            .field("auth", &self.auth)
            .finish()
    }
}

/// MCP 传输方式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", content = "config", rename_all = "snake_case")]
pub enum McpTransport {
    /// 本地 stdio 子进程。
    Stdio(StdioServerConfig),
    /// 远程 streamable HTTP。
    Http(HttpServerConfig),
}

impl Default for McpTransport {
    fn default() -> Self {
        Self::Stdio(StdioServerConfig::default())
    }
}

/// 用户可编辑的 MCP 服务器定义（不含 capability id 与作用域）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerDraft {
    /// 服务器名（pi 规则：字母、数字、`_`、`-`；最长 64）。
    pub name: String,
    /// 可选的说明。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 传输配置。
    pub transport: McpTransport,
}

// ---------------------------------------------------------------------------
// URL 解析与校验
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    host: String,
    path: String,
    loopback: bool,
}

fn parse_http_url(raw: &str) -> Result<ParsedUrl, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err("服务地址不能为空".to_string());
    }
    if value.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err("服务地址不能包含空白或控制字符".to_string());
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err("服务地址需要以 http:// 或 https:// 开头".to_string());
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return Err(format!(
            "不支持的服务地址协议「{scheme}」：仅支持以 http:// 或 https:// 开头的网络连接器"
        ));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("服务地址缺少主机名".to_string());
    }
    if authority.contains('@') {
        return Err("服务地址不能内嵌用户名或密码，请改用请求头或认证配置".to_string());
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some(end) = stripped.find(']') else {
            return Err("服务地址的 IPv6 主机缺少 ]".to_string());
        };
        let host = &stripped[..end];
        let remainder = &stripped[end + 1..];
        if remainder.is_empty() {
            (host, None)
        } else if let Some(port) = remainder.strip_prefix(':') {
            (host, Some(port))
        } else {
            return Err("服务地址的主机格式无效".to_string());
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        (host, Some(port))
    } else {
        (authority, None)
    };
    if host.is_empty() {
        return Err("服务地址缺少主机名".to_string());
    }
    if host.chars().any(|ch| matches!(ch, '\\' | '"' | '\'' | '<' | '>' | '{' | '}' | '|' | '^' | '`')) {
        return Err("服务地址的主机名包含非法字符".to_string());
    }
    if let Some(port) = port {
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("服务地址的端口无效".to_string());
        }
        match port.parse::<u16>() {
            Ok(0) | Err(_) => return Err("服务地址的端口无效".to_string()),
            Ok(_) => {}
        }
    }
    let host_lower = host.to_ascii_lowercase();
    let loopback = matches!(host_lower.as_str(), "localhost" | "127.0.0.1" | "::1");
    let raw_path = &rest[authority_end..];
    let path = raw_path.split(['?', '#']).next().unwrap_or("");
    let path = if path.is_empty() { "/" } else { path };
    Ok(ParsedUrl { scheme: scheme_lower, host: host.to_string(), path: path.to_string(), loopback })
}

/// 校验 MCP 服务器名（pi 规则：只允许字母、数字、`_`、`-`，非空且不超过 64 字符）。
pub fn validate_server_name(name: &str) -> ServiceResult<()> {
    if name.is_empty() {
        return Err(ServiceError::invalid_input("连接器名称不能为空"));
    }
    if name.chars().count() > MAX_SERVER_NAME_CHARS {
        return Err(ServiceError::invalid_input(format!(
            "连接器名称「{name}」过长（最多 {MAX_SERVER_NAME_CHARS} 个字符）"
        )));
    }
    if !name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
        return Err(ServiceError::invalid_input(format!(
            "连接器名称「{name}」无效：只能包含字母、数字、下划线和连字符"
        )));
    }
    Ok(())
}

/// pi 视作同一个服务器的归一化名字（忽略大小写与 `-` / `_` 差异）。
pub fn normalized_server_name(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

fn sensitive_value_error(key_kind: &str, key: &str, allow_bearer: bool) -> String {
    if allow_bearer {
        format!(
            "{key_kind} {key} 可能包含秘密，只接受纯环境变量引用（写成 $变量名 或 ${{变量名}}），或固定前缀 Bearer 加纯引用（Bearer ${{变量名}}），不能混入任何字面量"
        )
    } else {
        format!(
            "{key_kind} {key} 可能包含秘密，只接受纯环境变量引用（写成 $变量名 或 ${{变量名}}），不能混入任何字面量"
        )
    }
}

fn authorization_value_is_reference(value: &str) -> bool {
    if is_env_reference(value) {
        return true;
    }
    match value.strip_prefix("Bearer ") {
        Some(rest) => is_env_reference(rest) && rest.trim() == rest,
        None => false,
    }
}

fn validate_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in env {
        if !is_env_name(key) {
            return Err(format!("环境变量名「{key}」无效（只允许字母、数字、下划线，且不能以数字开头）"));
        }
        if value.contains('\0') || value.contains('\n') || value.contains('\r') {
            return Err(format!("环境变量 {key} 的值不能包含空字符或换行"));
        }
        if key_is_sensitive(key) && !is_env_reference(value) {
            return Err(sensitive_value_error("环境变量", key, false));
        }
    }
    Ok(())
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, value) in headers {
        if !valid_header_name(name) {
            return Err(format!("请求头名「{name}」无效"));
        }
        if value.contains('\0') || value.contains('\n') || value.contains('\r') {
            return Err(format!("请求头 {name} 的值不能包含空字符或换行"));
        }
        if key_is_sensitive(name) {
            let is_authorization = name.eq_ignore_ascii_case("authorization");
            let allowed = if is_authorization {
                authorization_value_is_reference(value)
            } else {
                is_env_reference(value)
            };
            if !allowed {
                return Err(sensitive_value_error("请求头", name, is_authorization));
            }
        }
    }
    Ok(())
}

fn validate_stdio(config: &StdioServerConfig) -> Result<(), String> {
    if config.command.trim().is_empty() {
        return Err("本地进程连接器缺少启动命令（command 字段）".to_string());
    }
    if config.command.contains('\0') || config.command.contains('\n') || config.command.contains('\r') {
        return Err("启动命令不能包含空字符或换行".to_string());
    }
    for arg in &config.args {
        if arg.contains('\0') {
            return Err("启动参数不能包含空字符".to_string());
        }
    }
    validate_env(&config.env)?;
    if let Some(cwd) = &config.cwd {
        if cwd.trim().is_empty() {
            return Err("工作目录不能是空字符串（不需要时请留空）".to_string());
        }
        if cwd.contains('\0') {
            return Err("工作目录不能包含空字符".to_string());
        }
    }
    Ok(())
}

fn validate_oauth(oauth: &OAuthConfig) -> Result<(), String> {
    if let Some(secret) = &oauth.client_secret {
        if secret.trim().is_empty() {
            return Err("授权配置的客户端密钥（clientSecret）不能为空".to_string());
        }
        if !is_env_reference(secret) {
            return Err("授权配置的客户端密钥（clientSecret）必须是纯环境变量引用（写成 $变量名 或 ${变量名}），不能保存明文".to_string());
        }
    }
    if let Some(registration) = &oauth.client_registration {
        if !matches!(registration.as_str(), "auto" | "dcr" | "cimd") {
            return Err("授权配置的注册方式（clientRegistration）只能是 auto、dcr 或 cimd".to_string());
        }
    }
    if oauth.callback_port == Some(0) {
        return Err("授权配置的回调端口（callbackPort）不能是 0".to_string());
    }
    if oauth.client_registration.as_deref() == Some("cimd")
        && (oauth.client_id.is_some() || oauth.client_name.is_some())
    {
        return Err("授权配置的注册方式为 cimd 时，不能同时配置客户端标识（clientId）或名称（clientName）"
            .to_string());
    }
    if let Some(callback_url) = &oauth.callback_url {
        let trimmed = callback_url.trim();
        if trimmed.contains('?') || trimmed.contains('#') {
            return Err("授权配置的回调地址（callbackUrl）不能包含查询参数（?）或片段（#）".to_string());
        }
        let parsed = parse_http_url(trimmed).map_err(|error| format!("授权配置的回调地址无效：{error}"))?;
        if parsed.scheme != "http" || !parsed.loopback {
            return Err(
                "授权配置的回调地址必须是本机回环地址（localhost / 127.0.0.1 / [::1]）上的 http 地址"
                    .to_string(),
            );
        }
        if oauth.client_registration.as_deref() == Some("cimd") {
            let host = parsed.host.to_ascii_lowercase();
            if !matches!(host.as_str(), "localhost" | "127.0.0.1") || parsed.path != "/callback" {
                return Err(
                    "授权配置的注册方式为 cimd 时，回调地址必须是 http://localhost:<端口>/callback 或 http://127.0.0.1:<端口>/callback"
                        .to_string(),
                );
            }
        }
    }
    if let Some(metadata_url) = &oauth.auth_server_metadata_url {
        let parsed =
            parse_http_url(metadata_url).map_err(|error| format!("授权配置的服务元数据地址无效：{error}"))?;
        if parsed.scheme != "https" && !parsed.loopback {
            return Err("授权配置的服务元数据地址必须使用 https（或回环地址）".to_string());
        }
    }
    Ok(())
}

fn validate_http(config: &HttpServerConfig) -> Result<(), String> {
    if config.url.trim().is_empty() {
        return Err("网络连接器缺少服务地址（url 字段）".to_string());
    }
    let parsed = parse_http_url(&config.url).map_err(|error| format!("服务地址无效：{error}"))?;
    validate_headers(&config.headers)?;
    if config.oauth.is_some() && config.auth.is_some() {
        return Err("授权配置与提供商凭据（auth）不能同时配置".to_string());
    }
    if let Some(oauth) = &config.oauth {
        validate_oauth(oauth)?;
    }
    if let Some(auth) = &config.auth {
        if auth.provider.trim().is_empty() {
            return Err("提供商名称（auth.provider）不能为空".to_string());
        }
        if parsed.scheme != "https" && !parsed.loopback {
            return Err(
                "使用提供商凭据时，服务地址必须使用 https（或 localhost / 127.0.0.1 回环地址）".to_string()
            );
        }
    }
    Ok(())
}

impl McpServerDraft {
    /// 校验名称、传输配置、URL 与敏感值引用规则；返回中文错误。
    pub fn validate(&self) -> ServiceResult<()> {
        validate_server_name(&self.name)?;
        let result = match &self.transport {
            McpTransport::Stdio(config) => validate_stdio(config),
            McpTransport::Http(config) => validate_http(config),
        };
        result.map_err(ServiceError::invalid_input)
    }

    /// 传输类型标签（`stdio` / `streamable-http`）。
    pub const fn transport_label(&self) -> &'static str {
        match &self.transport {
            McpTransport::Stdio(_) => "stdio",
            McpTransport::Http(_) => "streamable-http",
        }
    }

    /// 生成 pi `mcp.json` 里 `mcpServers.<name>` 的对象；环境变量引用保持未解析。
    pub fn to_pi_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        match &self.transport {
            McpTransport::Stdio(config) => {
                map.insert("type".to_string(), json!("stdio"));
                map.insert("command".to_string(), json!(config.command));
                if !config.args.is_empty() {
                    map.insert("args".to_string(), json!(config.args));
                }
                if !config.env.is_empty() {
                    map.insert("env".to_string(), json!(config.env));
                }
                if let Some(cwd) = &config.cwd {
                    if !cwd.trim().is_empty() {
                        map.insert("cwd".to_string(), json!(cwd));
                    }
                }
            }
            McpTransport::Http(config) => {
                map.insert("type".to_string(), json!("streamable-http"));
                map.insert("url".to_string(), json!(config.url.trim()));
                if !config.headers.is_empty() {
                    map.insert("headers".to_string(), json!(config.headers));
                }
                if let Some(oauth) = &config.oauth {
                    if let Ok(value) = serde_json::to_value(oauth) {
                        map.insert("oauth".to_string(), value);
                    }
                }
                if let Some(auth) = &config.auth {
                    if let Ok(value) = serde_json::to_value(auth) {
                        map.insert("auth".to_string(), value);
                    }
                }
            }
        }
        if !self.description.trim().is_empty() {
            map.insert("description".to_string(), json!(self.description.trim()));
        }
        Value::Object(map)
    }

    /// 供 UI 展示的脱敏配置摘要（标签, 值）。
    pub fn summary_lines(&self) -> Vec<(String, String)> {
        let mut lines = match &self.transport {
            McpTransport::Stdio(config) => {
                let mut command_line = config.command.clone();
                for arg in redacted_args(&config.args) {
                    command_line.push(' ');
                    command_line.push_str(&arg);
                }
                let env = if config.env.is_empty() {
                    "无".to_string()
                } else {
                    config
                        .env
                        .iter()
                        .map(|(key, value)| format!("{key}={}", redact_env_value(value)))
                        .collect::<Vec<_>>()
                        .join("，")
                };
                vec![
                    ("传输".to_string(), "本地进程".to_string()),
                    ("命令".to_string(), command_line),
                    (
                        "工作目录".to_string(),
                        config.cwd.clone().unwrap_or_else(|| "继承会话目录".to_string()),
                    ),
                    ("环境变量".to_string(), env),
                ]
            }
            McpTransport::Http(config) => {
                let headers = if config.headers.is_empty() {
                    "无".to_string()
                } else {
                    config
                        .headers
                        .iter()
                        .map(|(name, value)| format!("{name}: {}", redact_secret_value(value)))
                        .collect::<Vec<_>>()
                        .join("，")
                };
                let oauth = match &config.oauth {
                    None => "未配置".to_string(),
                    Some(oauth) => {
                        let mut parts = Vec::new();
                        if let Some(client_id) = &oauth.client_id {
                            parts.push(format!("clientId={client_id}"));
                        }
                        if let Some(secret) = &oauth.client_secret {
                            parts.push(format!("clientSecret={}", redact_env_value(secret)));
                        }
                        if let Some(port) = oauth.callback_port {
                            parts.push(format!("callbackPort={port}"));
                        }
                        if parts.is_empty() {
                            "已配置（使用默认参数）".to_string()
                        } else {
                            format!("已配置（{}）", parts.join("，"))
                        }
                    }
                };
                let auth = match &config.auth {
                    None => "未配置".to_string(),
                    Some(auth) => format!("使用提供商凭据：{}", auth.provider),
                };
                vec![
                    ("传输".to_string(), "网络端点".to_string()),
                    ("URL".to_string(), config.url.trim().to_string()),
                    ("请求头".to_string(), headers),
                    ("OAuth".to_string(), oauth),
                    ("认证".to_string(), auth),
                ]
            }
        };
        if !self.description.trim().is_empty() {
            lines.push(("描述".to_string(), self.description.trim().to_string()));
        }
        lines
    }
}

// ---------------------------------------------------------------------------
// 连接状态与连接器
// ---------------------------------------------------------------------------

/// 一个 MCP 工具的摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpToolSummary {
    /// 工具名（不含 `mcp__<server>__` 前缀）。
    pub name: String,
    /// 工具说明（可为空）。
    #[serde(default)]
    pub description: String,
}

impl McpToolSummary {
    /// 构造工具摘要。
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self { name: name.into(), description: description.into() }
    }
}

/// MCP 连接状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpConnectionState {
    /// 未连接（尚未测试或配置已修改）。
    #[default]
    Disconnected,
    /// 已连接。
    Connected,
    /// 连接失败。
    Failed,
}

impl McpConnectionState {
    /// 中文状态名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Disconnected => "未连接",
            Self::Connected => "已连接",
            Self::Failed => "连接失败",
        }
    }
}

/// 连接状态与工具数（保存在内存中，不落盘）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpConnectionStatus {
    /// 连接状态。
    #[serde(default)]
    pub state: McpConnectionState,
    /// 工具数。
    #[serde(default)]
    pub tool_count: usize,
    /// 工具名与说明（来自连接器）。
    #[serde(default)]
    pub tools: Vec<McpToolSummary>,
    /// 最近一次失败原因（不含秘密值）。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 最近一次测试/重启的时间（UTC 毫秒）。
    #[serde(default)]
    pub checked_at: Option<Timestamp>,
}

/// 连接器返回的报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpConnectionReport {
    /// 服务器声明的工具。
    #[serde(default)]
    pub tools: Vec<McpToolSummary>,
    /// 服务器自报名称。
    #[serde(default)]
    pub server_name: Option<String>,
    /// 协议版本（stub 不要求真实）。
    #[serde(default)]
    pub protocol_version: Option<String>,
}

/// 环境变量来源；测试注入 `MapSecrets`，生产使用进程环境。
pub trait SecretProvider: Send + Sync {
    /// 读取一个环境变量的值。
    fn get(&self, name: &str) -> Option<String>;
}

impl<F> SecretProvider for F
where
    F: Fn(&str) -> Option<String> + Send + Sync,
{
    fn get(&self, name: &str) -> Option<String> {
        self(name)
    }
}

/// 从固定映射读取秘密（测试用；Debug 只显示键名）。
#[derive(Clone, Default)]
pub struct MapSecrets {
    values: BTreeMap<String, String>,
}

impl fmt::Debug for MapSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapSecrets").field("keys", &self.values.keys().collect::<Vec<_>>()).finish()
    }
}

impl MapSecrets {
    /// 由键值对构造。
    pub fn new<I, K, V>(values: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self { values: values.into_iter().map(|(key, value)| (key.into(), value.into())).collect() }
    }
}

impl SecretProvider for MapSecrets {
    fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }
}

/// 读取当前进程环境变量（生产默认）。
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnvSecrets;

impl SecretProvider for ProcessEnvSecrets {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// 解析了环境变量引用的服务器定义（只存在于内存，Debug 全部脱敏）。
#[derive(Clone)]
pub struct ResolvedMcpServer {
    /// 原始定义（引用仍未解析）。
    pub server: McpServerDraft,
    /// 已解析的 stdio 环境变量。
    pub env: BTreeMap<String, String>,
    /// 已解析的 HTTP 请求头。
    pub headers: BTreeMap<String, String>,
    /// 已解析的 OAuth client secret。
    pub oauth_client_secret: Option<String>,
}

impl fmt::Debug for ResolvedMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedMcpServer")
            .field("server", &self.server)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("oauth_client_secret", &self.oauth_client_secret.as_ref().map(|_| "******"))
            .finish()
    }
}

fn resolve_value(value: &str, secrets: &dyn SecretProvider) -> ServiceResult<String> {
    if !value.contains('$') || value.starts_with('!') {
        return Ok(value.to_string());
    }
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'$' {
            if bytes.get(index + 1) == Some(&b'{') {
                if let Some(end) = value[index + 2..].find('}') {
                    let name = &value[index + 2..index + 2 + end];
                    if is_env_name(name) {
                        let resolved = secrets
                            .get(name)
                            .ok_or_else(|| ServiceError::unavailable(format!("缺少环境变量 {name}")))?;
                        out.push_str(&resolved);
                        index = index + 2 + end + 1;
                        continue;
                    }
                }
            } else if index + 1 < bytes.len() {
                let rest = &value[index + 1..];
                let len =
                    rest.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
                if len > 0 {
                    let first = rest.as_bytes()[0];
                    if first.is_ascii_alphabetic() || first == b'_' {
                        let name = &rest[..len];
                        let resolved = secrets
                            .get(name)
                            .ok_or_else(|| ServiceError::unavailable(format!("缺少环境变量 {name}")))?;
                        out.push_str(&resolved);
                        index += 1 + len;
                        continue;
                    }
                }
            }
        }
        let ch = value[index..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        index += ch.len_utf8();
    }
    Ok(out)
}

/// 把服务器定义里的 `${ENV}` 引用在内存中解析成真实值；缺失变量返回 Unavailable。
pub fn resolve_mcp_server(
    draft: &McpServerDraft,
    secrets: &dyn SecretProvider,
) -> ServiceResult<ResolvedMcpServer> {
    let mut env = BTreeMap::new();
    let mut headers = BTreeMap::new();
    let mut oauth_client_secret = None;
    match &draft.transport {
        McpTransport::Stdio(config) => {
            for (key, value) in &config.env {
                env.insert(key.clone(), resolve_value(value, secrets)?);
            }
        }
        McpTransport::Http(config) => {
            for (name, value) in &config.headers {
                headers.insert(name.clone(), resolve_value(value, secrets)?);
            }
            if let Some(oauth) = &config.oauth {
                if let Some(secret) = &oauth.client_secret {
                    oauth_client_secret = Some(resolve_value(secret, secrets)?);
                }
            }
        }
    }
    Ok(ResolvedMcpServer { server: draft.clone(), env, headers, oauth_client_secret })
}

/// 可注入的连接器。真实实现留给后续集成；JA-06 用 [`StubConnector`] 验收。
///
/// 实现不得把 `ResolvedMcpServer` 里的已解析秘密写入磁盘或错误信息。
pub trait Connector: Send + Sync {
    /// 建立连接并返回工具列表。
    fn connect(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport>;
    /// 单服重启（断开后重新连接）；默认等价于重新 connect。
    fn restart(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport> {
        self.connect(server)
    }
}

/// stub 调用动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorAction {
    Connect,
    Restart,
}

/// stub 记录的一次调用（只记录键名，不记录已解析的秘密值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StubConnectorCall {
    /// connect 还是 restart。
    pub action: ConnectorAction,
    /// 服务器名。
    pub server_name: String,
    /// 传给连接器的环境变量键。
    pub env_keys: Vec<String>,
    /// 传给连接器的请求头名。
    pub header_names: Vec<String>,
    /// 是否带有 OAuth client secret。
    pub has_client_secret: bool,
}

#[derive(Default)]
struct StubState {
    tools: BTreeMap<String, Vec<McpToolSummary>>,
    failures: BTreeMap<String, String>,
    calls: Vec<StubConnectorCall>,
}

/// 离线连接器 stub：按服务器名返回预置工具或失败，不访问网络、不启动进程。
#[derive(Default)]
pub struct StubConnector {
    state: Mutex<StubState>,
}

impl fmt::Debug for StubConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        f.debug_struct("StubConnector")
            .field("servers_with_tools", &state.tools.keys().collect::<Vec<_>>())
            .field("failing_servers", &state.failures.keys().collect::<Vec<_>>())
            .field("calls", &state.calls.len())
            .finish()
    }
}

impl StubConnector {
    /// 新建空 stub（连接成功但返回 0 个工具）。
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, StubState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 为某个服务器名预置工具列表。
    pub fn set_tools(&self, server_name: &str, tools: Vec<McpToolSummary>) {
        self.lock().tools.insert(server_name.to_string(), tools);
    }

    /// 让某个服务器名的连接失败；传 `None` 清除失败。
    pub fn set_failure(&self, server_name: &str, message: Option<&str>) {
        let mut state = self.lock();
        match message {
            Some(message) => {
                state.failures.insert(server_name.to_string(), message.to_string());
            }
            None => {
                state.failures.remove(server_name);
            }
        }
    }

    /// 已经发生的调用（按时间顺序）。
    pub fn calls(&self) -> Vec<StubConnectorCall> {
        self.lock().calls.clone()
    }

    fn handle(
        &self,
        action: ConnectorAction,
        server: &ResolvedMcpServer,
    ) -> ServiceResult<McpConnectionReport> {
        let mut state = self.lock();
        state.calls.push(StubConnectorCall {
            action,
            server_name: server.server.name.clone(),
            env_keys: server.env.keys().cloned().collect(),
            header_names: server.headers.keys().cloned().collect(),
            has_client_secret: server.oauth_client_secret.is_some(),
        });
        if let Some(message) = state.failures.get(&server.server.name) {
            return Err(ServiceError::unavailable(message.clone()));
        }
        let tools = state.tools.get(&server.server.name).cloned().unwrap_or_default();
        Ok(McpConnectionReport {
            tools,
            server_name: Some(server.server.name.clone()),
            protocol_version: Some("stub".to_string()),
        })
    }
}

impl Connector for StubConnector {
    fn connect(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport> {
        self.handle(ConnectorAction::Connect, server)
    }

    fn restart(&self, server: &ResolvedMcpServer) -> ServiceResult<McpConnectionReport> {
        self.handle(ConnectorAction::Restart, server)
    }
}

/// 共享连接器句柄的便捷构造。
#[derive(Clone)]
pub struct SharedConnector(pub Arc<dyn Connector>);

impl From<StubConnector> for SharedConnector {
    fn from(connector: StubConnector) -> Self {
        Self(Arc::new(connector))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_draft() -> McpServerDraft {
        McpServerDraft {
            name: "docs".to_string(),
            description: "文档服务".to_string(),
            transport: McpTransport::Stdio(StdioServerConfig {
                command: "npx".to_string(),
                args: vec!["-y".to_string(), "@acme/docs-mcp".to_string()],
                env: BTreeMap::from([("DOCS_TOKEN".to_string(), "${DOCS_TOKEN}".to_string())]),
                cwd: None,
            }),
        }
    }

    #[test]
    fn server_name_rules_match_pi() {
        assert!(validate_server_name("docs-search_1").is_ok());
        for bad in ["", "bad name", "a/b", "名字", &"a".repeat(65), "a.b"] {
            assert!(validate_server_name(bad).is_err(), "should reject {bad:?}");
        }
        assert_eq!(normalized_server_name("Docs-Search"), normalized_server_name("docs_search"));
    }

    #[test]
    fn validates_missing_command_and_url() {
        let missing_command = McpServerDraft {
            name: "empty".to_string(),
            description: String::new(),
            transport: McpTransport::Stdio(StdioServerConfig::default()),
        };
        assert!(missing_command.validate().unwrap_err().message().contains("command"));
        let missing_url = McpServerDraft {
            name: "empty".to_string(),
            description: String::new(),
            transport: McpTransport::Http(HttpServerConfig::default()),
        };
        assert!(missing_url.validate().unwrap_err().message().contains("url"));
    }

    #[test]
    fn rejects_unknown_url_schemes_and_credentials_in_url() {
        let mk = |url: &str| McpServerDraft {
            name: "remote".to_string(),
            description: String::new(),
            transport: McpTransport::Http(HttpServerConfig { url: url.to_string(), ..Default::default() }),
        };
        assert!(mk("https://example.com/mcp").validate().is_ok());
        assert!(mk("http://127.0.0.1:8080/mcp").validate().is_ok());
        for bad in [
            "ftp://example.com/mcp",
            "ws://example.com/mcp",
            "example.com/mcp",
            "https://",
            "https://user:pass@example.com/mcp",
        ] {
            assert!(mk(bad).validate().is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn sensitive_env_and_headers_require_pure_reference_and_are_redacted() {
        let mut draft = stdio_draft();
        if let McpTransport::Stdio(config) = &mut draft.transport {
            config.env.insert("API_KEY".to_string(), "plain-secret-value".to_string());
        }
        let error = draft.validate().unwrap_err();
        assert!(error.message().contains("纯环境变量引用"), "{}", error.message());
        let debug = format!("{draft:?}");
        assert!(!debug.contains("plain-secret-value"));
        assert!(debug.contains("DOCS_TOKEN"));
        // 已解析的真实秘密也不能出现在 Debug 输出里（替换原来的恒真断言）。
        let resolved =
            resolve_mcp_server(&draft, &MapSecrets::new([("DOCS_TOKEN", "resolved-real-secret-42")]))
                .unwrap();
        let resolved_debug = format!("{resolved:?}");
        assert!(!resolved_debug.contains("resolved-real-secret-42"));
        assert!(!resolved_debug.contains("plain-secret-value"));

        // 混合字面量 + 引用一律拒绝（env），错误与 Debug 都不能回显该值。
        for bad in [
            "literal-${DOCS_TOKEN}",
            "${DOCS_TOKEN}-suffix",
            "prefix $DOCS_TOKEN",
            "Bearer ${DOCS_TOKEN}",
            "${DOCS_TOKEN}${DOCS_TOKEN}",
        ] {
            let mut mixed = stdio_draft();
            if let McpTransport::Stdio(config) = &mut mixed.transport {
                config.env.insert("DOCS_TOKEN".to_string(), bad.to_string());
            }
            let error = mixed.validate().unwrap_err();
            assert!(error.message().contains("纯环境变量引用"), "{bad}: {}", error.message());
            assert!(!error.message().contains(bad), "error must not echo value");
            assert!(!format!("{mixed:?}").contains(bad));
        }
        for good in ["$DOCS_TOKEN", "${DOCS_TOKEN}"] {
            let mut ok = stdio_draft();
            if let McpTransport::Stdio(config) = &mut ok.transport {
                config.env.insert("DOCS_TOKEN".to_string(), good.to_string());
            }
            assert!(ok.validate().is_ok(), "{good}");
        }

        let mk_http = |name: &str, value: &str| McpServerDraft {
            name: "remote".to_string(),
            description: String::new(),
            transport: McpTransport::Http(HttpServerConfig {
                url: "https://example.com/mcp".to_string(),
                headers: BTreeMap::from([(name.to_string(), value.to_string())]),
                ..Default::default()
            }),
        };
        assert!(mk_http("Authorization", "Bearer ${REMOTE_TOKEN}").validate().is_ok());
        assert!(mk_http("Authorization", "$REMOTE_TOKEN").validate().is_ok());
        assert!(mk_http("X-Api-Key", "${REMOTE_KEY}").validate().is_ok());
        for bad in [
            "Bearer literal-secret",
            "Bearer literal-${REMOTE_TOKEN}",
            "Basic ${REMOTE_TOKEN}",
            "Bearer ${REMOTE_TOKEN} extra",
            "Bearer  ${REMOTE_TOKEN}",
            "bearer ${REMOTE_TOKEN}",
        ] {
            let error = mk_http("Authorization", bad).validate().unwrap_err();
            assert!(error.message().contains("Bearer"), "{bad}: {}", error.message());
            assert!(!error.message().contains(bad));
        }
        assert!(mk_http("X-Api-Key", "literal-${REMOTE_KEY}").validate().is_err());
        assert!(mk_http("Cookie", "session=${COOKIE}").validate().is_err());
        assert!(mk_http("X-Trace", "literal-${TRACE}").validate().is_ok());
        let http = mk_http("Authorization", "Bearer ${REMOTE_TOKEN}");
        let summary = http.summary_lines();
        let text = summary.iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("|");
        assert!(text.contains("Authorization: Bearer ${REMOTE_TOKEN}"), "{text}");
        let mixed_http = mk_http("Authorization", "Bearer prefix-${REMOTE_TOKEN}");
        let summary = mixed_http.summary_lines();
        let text = summary.iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("|");
        assert!(!text.contains("prefix-"), "{text}");
    }

    #[test]
    fn oauth_callback_url_allows_any_loopback_path_without_query_or_fragment() {
        let mk = |oauth: OAuthConfig| McpServerDraft {
            name: "remote".to_string(),
            description: String::new(),
            transport: McpTransport::Http(HttpServerConfig {
                url: "https://example.com/mcp".to_string(),
                oauth: Some(oauth),
                ..Default::default()
            }),
        };
        let with_callback =
            |url: &str| OAuthConfig { callback_url: Some(url.to_string()), ..Default::default() };
        for good in [
            "http://127.0.0.1:8765/oauth/callback",
            "http://localhost:8765/oauth/callback",
            "http://[::1]:8765/any/path",
            "http://127.0.0.1:8765",
            "http://localhost/custom/cb/route",
        ] {
            assert!(mk(with_callback(good)).validate().is_ok(), "should allow {good}");
        }
        for bad in [
            "https://127.0.0.1:8765/callback",
            "http://example.com/callback",
            "http://127.0.0.1:8765/oauth/callback?x=1",
            "http://127.0.0.1:8765/oauth/callback#frag",
            "http://127.0.0.1:8765/callback?",
        ] {
            assert!(mk(with_callback(bad)).validate().is_err(), "should reject {bad}");
        }
        // cimd 仍要求 localhost/127.0.0.1 的 /callback，且不能组合 clientId / clientName。
        let cimd = OAuthConfig {
            client_registration: Some("cimd".to_string()),
            callback_url: Some("http://localhost:8765/callback".to_string()),
            ..Default::default()
        };
        assert!(mk(cimd).validate().is_ok());
        let cimd_wrong_path = OAuthConfig {
            client_registration: Some("cimd".to_string()),
            callback_url: Some("http://127.0.0.1:8765/oauth/callback".to_string()),
            ..Default::default()
        };
        assert!(mk(cimd_wrong_path).validate().is_err());
        let cimd_with_client = OAuthConfig {
            client_registration: Some("cimd".to_string()),
            client_id: Some("client".to_string()),
            ..Default::default()
        };
        assert!(mk(cimd_with_client).validate().is_err());
    }

    #[test]
    fn resolves_env_references_in_memory_only() {
        let draft = stdio_draft();
        let secrets = MapSecrets::new([("DOCS_TOKEN", "super-secret-docs-token")]);
        let resolved = resolve_mcp_server(&draft, &secrets).unwrap();
        assert_eq!(resolved.env.get("DOCS_TOKEN").map(String::as_str), Some("super-secret-docs-token"));
        let debug = format!("{resolved:?}");
        assert!(!debug.contains("super-secret-docs-token"));
        let missing = MapSecrets::default();
        assert!(resolve_mcp_server(&draft, &missing).is_err());
    }

    #[test]
    fn stub_connector_returns_tools_and_records_calls() {
        let draft = stdio_draft();
        let secrets = MapSecrets::new([("DOCS_TOKEN", "secret")]);
        let resolved = resolve_mcp_server(&draft, &secrets).unwrap();
        let stub = StubConnector::new();
        stub.set_tools("docs", vec![McpToolSummary::new("search", "搜索文档")]);
        let report = stub.connect(&resolved).unwrap();
        assert_eq!(report.tools.len(), 1);
        stub.set_failure("docs", Some("连接被拒绝"));
        assert!(stub.restart(&resolved).is_err());
        let calls = stub.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].action, ConnectorAction::Connect);
        assert_eq!(calls[1].action, ConnectorAction::Restart);
        assert_eq!(calls[0].env_keys, vec!["DOCS_TOKEN".to_string()]);
    }
}
