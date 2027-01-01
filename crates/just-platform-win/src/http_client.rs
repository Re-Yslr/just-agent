//! 轻量 WinHTTP JSON POST 客户端（供 MCP streamable HTTP 等真实连接探测使用）。
//!
//! 只接受 http/https；返回状态码、响应头（按出现顺序）与响应体文本。响应体上限 8 MiB。

/// 一次 POST 的响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpPostResponse {
    /// HTTP 状态码（0 表示未读取到）。
    pub status: u32,
    /// 响应头（名称保持服务端原样；查找时应忽略大小写）。
    pub headers: Vec<(String, String)>,
    /// 响应体文本（UTF-8 有损解码）。
    pub body: String,
}

impl HttpPostResponse {
    /// 按名称（忽略大小写）取第一个响应头的值。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// 发送 JSON POST 请求。`headers` 为调用方自定义请求头；自动补充 `Content-Type: application/json`
/// 与 `Content-Length`（同名自定义头会被覆盖）。`timeout_ms` 同时用于解析/连接/发送/接收。
pub fn post_json(
    url: &str,
    headers: &[(String, String)],
    body: &str,
    timeout_ms: u32,
) -> Result<HttpPostResponse, String> {
    if timeout_ms == 0 {
        return Err("超时时间必须大于 0".to_owned());
    }
    let mut lines = String::new();
    for (name, value) in headers {
        if name.trim().is_empty() || name.contains(['\r', '\n', ':']) {
            return Err(format!("请求头名称无效：{name}"));
        }
        if value.contains(['\r', '\n']) {
            return Err(format!("请求头 {name} 的值不能包含换行"));
        }
        if name.eq_ignore_ascii_case("content-type") || name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        lines.push_str(&format!("{name}: {value}\r\n"));
    }
    let body_len = body.len();
    lines.push_str(&format!(
        "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {body_len}\r\n"
    ));
    winhttp::post(url, &lines, body, timeout_ms)
}

/// 发送 JSON POST 并以流式方式读取响应（用于 SSE 模型调用）。
///
/// - 仅当状态码为 2xx 时把原始响应块按到达顺序交给 `on_chunk`；非 2xx 只收集完整响应体。
/// - `cancel` 在每个响应块读取前检查，置位后返回 `已取消`。
/// - 响应正文最多收集 32 MiB；流式回调可自行解析增量，不受 8 MiB 的普通 POST 上限约束。
pub fn post_stream(
    url: &str,
    headers: &[(String, String)],
    body: &str,
    timeout_ms: u32,
    cancel: &std::sync::atomic::AtomicBool,
    on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<HttpPostResponse, String> {
    if timeout_ms == 0 {
        return Err("超时时间必须大于 0".to_owned());
    }
    let mut lines = String::new();
    for (name, value) in headers {
        if name.trim().is_empty() || name.contains(['\r', '\n', ':']) {
            return Err(format!("请求头名称无效：{name}"));
        }
        if value.contains(['\r', '\n']) {
            return Err(format!("请求头 {name} 的值不能包含换行"));
        }
        if name.eq_ignore_ascii_case("content-type") || name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        lines.push_str(&format!("{name}: {value}\r\n"));
    }
    let body_len = body.len();
    lines.push_str(&format!(
        "Content-Type: application/json\r\nAccept: text/event-stream, application/json\r\nContent-Length: {body_len}\r\n"
    ));
    winhttp::post_stream(url, &lines, body, timeout_ms, cancel, on_chunk)
}

#[cfg(windows)]
mod winhttp {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
        WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE,
    };

    use super::HttpPostResponse;

    const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
    const MAX_STREAM_BODY_BYTES: usize = 32 * 1024 * 1024;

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

    /// WinHTTP 错误码 → 中文说明（超时/连接失败/证书等），其余附带系统错误文本。
    fn last_error_text(context: &str) -> String {
        let error = std::io::Error::last_os_error();
        let code = error.raw_os_error().unwrap_or(0);
        let label = match code {
            12002 => "操作超时",
            12007 => "无法解析服务器名称",
            12029 => "无法连接到服务器",
            12030 => "与服务器的连接已中断",
            12037 => "服务器证书已过期",
            12038 => "服务器证书无效",
            12045 | 12175 => "服务器证书校验失败",
            12152 => "服务器返回了无效的响应",
            12156 => "重定向次数过多",
            _ => return format!("{context}失败：{error}"),
        };
        format!("{context}失败：{label}（{code}）")
    }

    fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        let (secure, prefix_len) = if lower.starts_with("https://") {
            (true, 8)
        } else if lower.starts_with("http://") {
            (false, 7)
        } else {
            return Err("URL 必须以 http:// 或 https:// 开头".to_owned());
        };
        let rest = &trimmed[prefix_len..];
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], rest[index..].to_owned()),
            None => (rest, "/".to_owned()),
        };
        if authority.is_empty() {
            return Err("URL 缺少主机名".to_owned());
        }
        let default_port = if secure { 443 } else { 80 };
        let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
            let end = stripped.find(']').ok_or_else(|| "URL 的 IPv6 地址格式无效".to_owned())?;
            let host = stripped[..end].to_owned();
            let tail = &stripped[end + 1..];
            let port = if tail.is_empty() {
                default_port
            } else if let Some(raw) = tail.strip_prefix(':') {
                raw.parse::<u16>().map_err(|_| "URL 的端口无效".to_owned())?
            } else {
                return Err("URL 的主机名格式无效".to_owned());
            };
            (host, port)
        } else if let Some((host, raw_port)) = authority.rsplit_once(':') {
            let port = raw_port.parse::<u16>().map_err(|_| "URL 的端口无效".to_owned())?;
            (host.to_owned(), port)
        } else {
            (authority.to_owned(), default_port)
        };
        if host.is_empty() {
            return Err("URL 缺少主机名".to_owned());
        }
        Ok((secure, host, port, path))
    }

    fn parse_raw_headers(raw: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for line in raw.split("\r\n").skip(1) {
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let name = name.trim();
                if !name.is_empty() {
                    out.push((name.to_owned(), value.trim().to_owned()));
                }
            }
        }
        out
    }

    pub(super) fn post(
        url: &str,
        headers: &str,
        body: &str,
        timeout_ms: u32,
    ) -> Result<HttpPostResponse, String> {
        let (secure, host, port, path) = parse_url(url)?;
        unsafe {
            let agent = wide("JustAgent/1.0");
            let session = Handle::new(
                WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0),
                "初始化网络会话",
            )?;
            let timeout = timeout_ms as i32;
            if WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout) == 0 {
                return Err(last_error_text("设置网络超时"));
            }
            let host_wide = wide(&host);
            let connect = Handle::new(WinHttpConnect(session.0, host_wide.as_ptr(), port, 0), "连接服务器")?;
            let verb = wide("POST");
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
            let body_len = u32::try_from(body.len()).map_err(|_| "请求体过大".to_owned())?;
            let sent = WinHttpSendRequest(
                request.0,
                headers_wide.as_ptr(),
                headers_wide.len().saturating_sub(1) as u32,
                body.as_ptr().cast(),
                body_len,
                body_len,
                0,
            );
            if sent == 0 {
                return Err(last_error_text("发送请求"));
            }
            if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                return Err(last_error_text("读取响应"));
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
                return Err(last_error_text("读取状态码"));
            }
            let mut raw_headers: Vec<u16> = vec![0; 32 * 1024];
            let mut raw_len = (raw_headers.len() * std::mem::size_of::<u16>()) as u32;
            let mut header_index: u32 = 0;
            let headers_result = WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                null(),
                raw_headers.as_mut_ptr().cast(),
                &mut raw_len,
                &mut header_index,
            );
            let header_text = if headers_result != 0 {
                let units = (raw_len as usize / std::mem::size_of::<u16>()).min(raw_headers.len());
                String::from_utf16_lossy(&raw_headers[..units])
            } else {
                String::new()
            };
            let mut body_bytes = Vec::new();
            loop {
                let mut available: u32 = 0;
                if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                    return Err(last_error_text("读取响应长度"));
                }
                if available == 0 {
                    break;
                }
                let mut buffer = vec![0u8; available.min(65_536) as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read) == 0
                {
                    return Err(last_error_text("读取响应内容"));
                }
                if read == 0 {
                    break;
                }
                body_bytes.extend_from_slice(&buffer[..read as usize]);
                if body_bytes.len() > MAX_BODY_BYTES {
                    return Err("响应内容过大".to_owned());
                }
            }
            Ok(HttpPostResponse {
                status,
                headers: parse_raw_headers(&header_text),
                body: String::from_utf8_lossy(&body_bytes).into_owned(),
            })
        }
    }

    pub(super) fn post_stream(
        url: &str,
        headers: &str,
        body: &str,
        timeout_ms: u32,
        cancel: &std::sync::atomic::AtomicBool,
        mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<super::HttpPostResponse, String> {
        use std::sync::atomic::Ordering;

        let (secure, host, port, path) = parse_url(url)?;
        unsafe {
            let agent = wide("JustAgent/1.0");
            let session = Handle::new(
                WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0),
                "初始化网络会话",
            )?;
            let timeout = timeout_ms as i32;
            if WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout) == 0 {
                return Err(last_error_text("设置网络超时"));
            }
            let host_wide = wide(&host);
            let connect = Handle::new(WinHttpConnect(session.0, host_wide.as_ptr(), port, 0), "连接服务器")?;
            let verb = wide("POST");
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
            let body_len = u32::try_from(body.len()).map_err(|_| "请求体过大".to_owned())?;
            let sent = WinHttpSendRequest(
                request.0,
                headers_wide.as_ptr(),
                headers_wide.len().saturating_sub(1) as u32,
                body.as_ptr().cast(),
                body_len,
                body_len,
                0,
            );
            if sent == 0 {
                return Err(last_error_text("发送请求"));
            }
            if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                return Err(last_error_text("读取响应"));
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
                return Err(last_error_text("读取状态码"));
            }
            let mut raw_headers: Vec<u16> = vec![0; 32 * 1024];
            let mut raw_len = (raw_headers.len() * std::mem::size_of::<u16>()) as u32;
            let mut header_index: u32 = 0;
            let headers_result = WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                null(),
                raw_headers.as_mut_ptr().cast(),
                &mut raw_len,
                &mut header_index,
            );
            let header_text = if headers_result != 0 {
                let units = (raw_len as usize / std::mem::size_of::<u16>()).min(raw_headers.len());
                String::from_utf16_lossy(&raw_headers[..units])
            } else {
                String::new()
            };
            let successful = (200..300).contains(&status);
            let limit = if successful { MAX_STREAM_BODY_BYTES } else { MAX_BODY_BYTES };
            let mut body_bytes = Vec::new();
            loop {
                if cancel.load(Ordering::SeqCst) {
                    return Err("已取消".to_owned());
                }
                let mut available: u32 = 0;
                if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                    return Err(last_error_text("读取响应长度"));
                }
                if available == 0 {
                    break;
                }
                let mut buffer = vec![0u8; available.min(65_536) as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read) == 0
                {
                    return Err(last_error_text("读取响应内容"));
                }
                if read == 0 {
                    break;
                }
                let chunk = &buffer[..read as usize];
                body_bytes.extend_from_slice(chunk);
                if body_bytes.len() > limit {
                    return Err("响应内容过大".to_owned());
                }
                if successful {
                    on_chunk(chunk)?;
                }
            }
            Ok(super::HttpPostResponse {
                status,
                headers: parse_raw_headers(&header_text),
                body: String::from_utf8_lossy(&body_bytes).into_owned(),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::post_json;

        #[test]
        fn parses_raw_headers_and_urls() {
            let headers = parse_raw_headers(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: abc\r\n\r\n",
            );
            assert_eq!(headers.len(), 2);
            assert_eq!(headers[1].0, "Mcp-Session-Id");
            let parsed = parse_url("http://127.0.0.1:9000/mcp").unwrap();
            assert_eq!(parsed, (false, "127.0.0.1".to_owned(), 9000, "/mcp".to_owned()));
        }

        #[test]
        fn posts_json_over_local_http_and_returns_headers_and_status() {
            use std::io::{Read, Write};
            use std::net::TcpListener;

            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut data = Vec::new();
                let mut buffer = [0u8; 2048];
                let mut header_end = None;
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    data.extend_from_slice(&buffer[..read]);
                    if let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                        header_end = Some(position + 4);
                        break;
                    }
                }
                let header_end = header_end.unwrap_or(data.len());
                let headers_text = String::from_utf8_lossy(&data[..header_end]).to_string();
                let content_length = headers_text
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length:").map(str::trim))
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(0);
                while data.len() < header_end + content_length {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    data.extend_from_slice(&buffer[..read]);
                }
                let text = String::from_utf8_lossy(&data).to_string();
                assert!(text.starts_with("POST /mcp HTTP/1.1"), "{text}");
                assert!(text.contains("X-Test-Header: hello"), "{text}");
                assert!(text.contains("Content-Type: application/json"), "{text}");
                assert!(text.contains("{\"ping\":true}"), "{text}");
                let body = "{\"pong\":true}";
                let response = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-Reply: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            });
            let headers = vec![("X-Test-Header".to_owned(), "hello".to_owned())];
            let response =
                post_json(&format!("http://127.0.0.1:{port}/mcp"), &headers, "{\"ping\":true}", 5000)
                    .unwrap();
            server.join().unwrap();
            assert_eq!(response.status, 201);
            assert_eq!(response.header("x-reply"), Some("yes"));
            assert!(response.header("content-type").unwrap_or("").contains("application/json"));
            assert_eq!(response.body, "{\"pong\":true}");
        }
    }
}
