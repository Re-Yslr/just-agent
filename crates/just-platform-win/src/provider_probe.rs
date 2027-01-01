//! 真实模型提供商探测：通过 WinHTTP 请求 `/models`，不依赖第三方 HTTP 库。
//!
//! 临时 API Key 只用于本次内存中的请求头，不写入设置、不进入日志或快照。

use just_contracts::ProviderApi;
use serde_json::Value;

/// 请求提供商的模型列表；返回去重排序后的模型 ID。
pub fn fetch_models(base_url: &str, api: ProviderApi, api_key: &str) -> Result<Vec<String>, String> {
    let url = models_url(base_url, api)?;
    let key = api_key.trim();
    if key.contains(['\r', '\n']) {
        return Err("API Key 不能包含换行".to_owned());
    }
    let headers = build_headers(api, key);
    let (status, body) = http_get(&url, &headers)?;
    if !(200..=299).contains(&status) {
        let detail =
            extract_error_message(&body).unwrap_or_else(|| body.chars().take(240).collect::<String>());
        let detail = detail.trim();
        return Err(if detail.is_empty() {
            format!("请求失败（HTTP {status}）")
        } else {
            format!("请求失败（HTTP {status}）：{detail}")
        });
    }
    parse_models(&body)
}

fn build_headers(api: ProviderApi, api_key: &str) -> String {
    let mut headers = String::from("Accept: application/json\r\n");
    match api {
        ProviderApi::AnthropicMessages => {
            headers.push_str("anthropic-version: 2023-06-01\r\n");
            if !api_key.is_empty() {
                headers.push_str(&format!("x-api-key: {api_key}\r\n"));
            }
        }
        ProviderApi::OpenAiCompletions | ProviderApi::OpenAiResponses => {
            if !api_key.is_empty() {
                headers.push_str(&format!("Authorization: Bearer {api_key}\r\n"));
            }
        }
    }
    headers
}

fn models_url(base_url: &str, api: ProviderApi) -> Result<String, String> {
    let (secure, host, port, path) = parse_url(base_url)?;
    let normalized = path.trim_end_matches('/');
    let base = match api {
        ProviderApi::AnthropicMessages => normalized.strip_suffix("/messages").unwrap_or(normalized),
        ProviderApi::OpenAiCompletions | ProviderApi::OpenAiResponses => {
            if let Some(prefix) = normalized.strip_suffix("/chat/completions") {
                prefix
            } else if let Some(prefix) = normalized.strip_suffix("/responses") {
                prefix
            } else {
                normalized
            }
        }
    };
    let path = match api {
        ProviderApi::AnthropicMessages => {
            if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            }
        }
        ProviderApi::OpenAiCompletions | ProviderApi::OpenAiResponses => format!("{base}/models"),
    };
    let default_port = if secure { 443 } else { 80 };
    let authority = if port == default_port { host } else { format!("{host}:{port}") };
    let scheme = if secure { "https" } else { "http" };
    Ok(format!("{scheme}://{authority}{path}"))
}

fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (secure, prefix_len) = if lower.starts_with("https://") {
        (true, 8)
    } else if lower.starts_with("http://") {
        (false, 7)
    } else {
        return Err("Base URL 必须以 http:// 或 https:// 开头".to_owned());
    };
    let rest = &trimmed[prefix_len..];
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], rest[index..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    if authority.is_empty() {
        return Err("Base URL 缺少主机名".to_owned());
    }
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']').ok_or_else(|| "Base URL 的 IPv6 地址格式无效".to_owned())?;
        let host = stripped[..end].to_owned();
        let tail = &stripped[end + 1..];
        let port = if tail.is_empty() {
            default_port
        } else if let Some(raw) = tail.strip_prefix(':') {
            raw.parse::<u16>().map_err(|_| "Base URL 的端口无效".to_owned())?
        } else {
            return Err("Base URL 的主机名格式无效".to_owned());
        };
        (host, port)
    } else if let Some((host, raw_port)) = authority.rsplit_once(':') {
        let port = raw_port.parse::<u16>().map_err(|_| "Base URL 的端口无效".to_owned())?;
        (host.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };
    if host.is_empty() {
        return Err("Base URL 缺少主机名".to_owned());
    }
    Ok((secure, host, port, path))
}

fn extract_error_message(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    if let Some(message) = value.get("error").and_then(|error| {
        error
            .as_str()
            .map(str::to_owned)
            .or_else(|| error.get("message").and_then(Value::as_str).map(str::to_owned))
    }) {
        return Some(message);
    }
    value.get("message").and_then(Value::as_str).map(str::to_owned)
}

fn parse_models(body: &str) -> Result<Vec<String>, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| {
        let snippet: String = body.chars().take(200).collect();
        format!("服务返回的内容不是有效 JSON：{snippet}")
    })?;
    let items: Option<Vec<&Value>> = if let Some(array) = value.as_array() {
        Some(array.iter().collect())
    } else if let Some(array) = value.get("data").and_then(Value::as_array) {
        Some(array.iter().collect())
    } else {
        value.get("models").and_then(Value::as_array).map(|array| array.iter().collect())
    };
    let Some(items) = items else {
        return Err("响应中没有模型列表".to_owned());
    };
    let mut ids = Vec::new();
    for item in items {
        let id = if let Some(text) = item.as_str() {
            Some(text)
        } else if let Some(object) = item.as_object() {
            ["id", "model", "name"].iter().find_map(|key| object.get(*key).and_then(Value::as_str))
        } else {
            None
        };
        if let Some(id) = id {
            let normalized = id.trim().trim_start_matches("models/");
            if !normalized.is_empty() {
                ids.push(normalized.to_owned());
            }
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

#[cfg(windows)]
mod winhttp {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
        WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE,
    };

    struct Handle(*mut c_void);

    impl Handle {
        fn new(handle: *mut c_void, context: &str) -> Result<Self, String> {
            if handle.is_null() {
                Err(format!("{context}失败：{}", std::io::Error::last_os_error()))
            } else {
                Ok(Self(handle))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn get(url: &str, headers: &str) -> Result<(u32, String), String> {
        let (secure, host, port, path) = super::parse_url(url)?;
        unsafe {
            let agent = wide("JustAgent/1.0");
            let session = Handle::new(
                WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0),
                "初始化网络会话",
            )?;
            if WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 15000) == 0 {
                return Err(format!("设置网络超时失败：{}", std::io::Error::last_os_error()));
            }
            let host_wide = wide(&host);
            let connect = Handle::new(WinHttpConnect(session.0, host_wide.as_ptr(), port, 0), "连接服务器")?;
            let verb = wide("GET");
            let path_wide = wide(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
            let request = Handle::new(
                WinHttpOpenRequest(
                    connect.0,
                    verb.as_ptr(),
                    path_wide.as_ptr(),
                    null(),
                    null(),
                    null(),
                    flags,
                ),
                "创建请求",
            )?;
            let headers_wide = wide(headers);
            let sent = if headers.trim().is_empty() {
                WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0)
            } else {
                WinHttpSendRequest(
                    request.0,
                    headers_wide.as_ptr(),
                    (headers_wide.len().saturating_sub(1)) as u32,
                    null(),
                    0,
                    0,
                    0,
                )
            };
            if sent == 0 {
                return Err(format!("发送请求失败：{}", std::io::Error::last_os_error()));
            }
            if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                return Err(format!("读取响应失败：{}", std::io::Error::last_os_error()));
            }
            let mut status: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let mut index: u32 = 0;
            if WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut status_len,
                &mut index,
            ) == 0
            {
                return Err(format!("读取状态码失败：{}", std::io::Error::last_os_error()));
            }
            let mut body = Vec::new();
            loop {
                let mut available: u32 = 0;
                if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                    return Err(format!("读取响应长度失败：{}", std::io::Error::last_os_error()));
                }
                if available == 0 {
                    break;
                }
                let mut buffer = vec![0u8; available.min(65_536) as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read) == 0
                {
                    return Err(format!("读取响应内容失败：{}", std::io::Error::last_os_error()));
                }
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&buffer[..read as usize]);
                if body.len() > 4 * 1024 * 1024 {
                    return Err("响应内容过大".to_owned());
                }
            }
            Ok((status, String::from_utf8_lossy(&body).into_owned()))
        }
    }
}

#[cfg(windows)]
fn http_get(url: &str, headers: &str) -> Result<(u32, String), String> {
    winhttp::get(url, headers)
}

#[cfg(not(windows))]
fn http_get(_url: &str, _headers: &str) -> Result<(u32, String), String> {
    Err("当前系统不支持连接测试".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_models_url_for_supported_apis() {
        assert_eq!(
            models_url("https://api.openai.com/v1", ProviderApi::OpenAiCompletions).unwrap(),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.anthropic.com", ProviderApi::AnthropicMessages).unwrap(),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url("http://127.0.0.1:8080/v1/chat/completions", ProviderApi::OpenAiCompletions).unwrap(),
            "http://127.0.0.1:8080/v1/models"
        );
    }

    #[test]
    fn parses_model_lists_and_error_messages() {
        let models = parse_models(r#"{"data":[{"id":"b"},{"id":"a"},{"id":"b"}]}"#).unwrap();
        assert_eq!(models, vec!["a".to_owned(), "b".to_owned()]);
        let anthropic = parse_models(r#"{"models":[{"name":"models/claude"}]}"#).unwrap();
        assert_eq!(anthropic, vec!["claude".to_owned()]);
        let error = extract_error_message(r#"{"error":{"message":"invalid api key"}}"#);
        assert_eq!(error.as_deref(), Some("invalid api key"));
    }

    #[cfg(windows)]
    #[test]
    fn fetches_models_over_local_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let body = r#"{"data":[{"id":"deepseek-chat"},{"id":"deepseek-reasoner"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let models =
            fetch_models(&format!("http://127.0.0.1:{port}/v1"), ProviderApi::OpenAiCompletions, "test-key")
                .unwrap();
        assert_eq!(models, vec!["deepseek-chat".to_owned(), "deepseek-reasoner".to_owned()]);
        server.join().unwrap();
    }
}
