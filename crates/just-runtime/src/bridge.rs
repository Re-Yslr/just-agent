//! std-only 回环 HTTP 桥：127.0.0.1:0、随机 token、四路由、4 MiB 限制、5s IO 超时、stop-aware。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};

use crate::host::{RuntimeHost, RuntimeHostError};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// 生成随机能力令牌（UUID v4 两段，约 244 bit 熵）。
pub fn generate_runtime_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// 运行时回环 HTTP 服务句柄；Drop 时停止 accept、取消长轮询并 join 所有线程。
pub struct RuntimeServer {
    url: String,
    token: String,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl RuntimeServer {
    /// 绑定 127.0.0.1:0 并启动服务；同时把 URL/token 写回 Host 供 SessionRuntimeProvider 使用。
    pub fn spawn(host: Arc<RuntimeHost>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let url = format!("http://127.0.0.1:{}", address.port());
        let token = generate_runtime_token();
        host.set_bridge_endpoint(&url, &token);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let workers = Arc::new(Mutex::new(Vec::new()));
        let thread_workers = Arc::clone(&workers);
        let shared = Arc::new(ServerShared { host, token: token.clone() });
        let join = thread::Builder::new()
            .name("just-runtime-bridge".to_owned())
            .spawn(move || accept_loop(listener, shared, thread_stop, thread_workers))?;
        Ok(Self { url, token, stop, join: Mutex::new(Some(join)), workers })
    }

    /// 只监听 127.0.0.1 的 URL。
    pub fn url(&self) -> &str {
        &self.url
    }

    /// 本桥随机 token。
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 请求停止（幂等）；Drop 也会调用。
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for RuntimeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let handle = self.join.lock().map(|mut guard| guard.take()).unwrap_or(None);
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        let workers: Vec<JoinHandle<()>> = {
            let mut guard = self.workers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in workers {
            let _ = handle.join();
        }
    }
}

struct ServerShared {
    host: Arc<RuntimeHost>,
    token: String,
}

fn reap_finished_workers(workers: &Arc<Mutex<Vec<JoinHandle<()>>>>) {
    let finished: Vec<JoinHandle<()>> = {
        let mut guard = workers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut keep = Vec::with_capacity(guard.len());
        let mut done = Vec::new();
        for handle in guard.drain(..) {
            if handle.is_finished() {
                done.push(handle);
            } else {
                keep.push(handle);
            }
        }
        *guard = keep;
        done
    };
    for handle in finished {
        let _ = handle.join();
    }
}

fn accept_loop(
    listener: TcpListener,
    shared: Arc<ServerShared>,
    stop: Arc<AtomicBool>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    while !stop.load(Ordering::SeqCst) {
        reap_finished_workers(&workers);
        match listener.accept() {
            Ok((stream, _peer)) => {
                let worker_shared = Arc::clone(&shared);
                let worker_stop = Arc::clone(&stop);
                if let Ok(handle) = thread::Builder::new()
                    .name("just-runtime-bridge-conn".to_owned())
                    .spawn(move || handle_worker(stream, worker_shared, worker_stop))
                {
                    workers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(handle);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(8));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(8));
            }
        }
    }
}

fn handle_worker(mut stream: TcpStream, shared: Arc<ServerShared>, stop: Arc<AtomicBool>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    handle_connection(&mut stream, &shared, &stop);
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpError {
    status: u16,
    message: String,
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, HttpError> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = find_header_end(&buf) {
            break position;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(HttpError { status: 431, message: "请求头过大".to_owned() });
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(HttpError {
                    status: 400, message: "请求在请求头结束前断开".to_owned()
                })
            }
            Ok(count) => buf.extend_from_slice(&chunk[..count]),
            Err(error) => {
                return Err(HttpError { status: 400, message: format!("读取请求失败：{error}") })
            }
        }
    };
    if header_end > MAX_HEADER_BYTES {
        return Err(HttpError { status: 431, message: "请求头过大".to_owned() });
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    if method.is_empty() || target.is_empty() {
        return Err(HttpError { status: 400, message: "请求行不合法".to_owned() });
    }
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let content_length = match headers.get("content-length") {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| HttpError { status: 400, message: "Content-Length 不合法".to_owned() })?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err(HttpError { status: 413, message: "请求体超过 4 MiB 上限".to_owned() });
    }
    let mut body = buf[header_end + 4..].to_vec();
    if body.len() > content_length {
        return Err(HttpError {
            status: 400, message: "请求体长度与 Content-Length 不一致".to_owned()
        });
    }
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let take = remaining.min(chunk.len());
        match stream.read(&mut chunk[..take]) {
            Ok(0) => return Err(HttpError { status: 400, message: "请求体不完整".to_owned() }),
            Ok(count) => body.extend_from_slice(&chunk[..count]),
            Err(error) => {
                return Err(HttpError { status: 400, message: format!("读取请求体失败：{error}") })
            }
        }
    }
    Ok(HttpRequest { method, path, headers, body })
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_json(stream: &mut TcpStream, status: u16, payload: &Value) {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status_reason(status),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn handle_connection(stream: &mut TcpStream, shared: &ServerShared, stop: &Arc<AtomicBool>) {
    let request = match read_request(stream) {
        Ok(request) => request,
        Err(error) => {
            write_json(
                stream,
                error.status,
                &json!({"ok": false, "error": {"code": "invalid_input", "message": error.message}}),
            );
            return;
        }
    };
    let (status, payload) = route_request(shared, &request, stop);
    write_json(stream, status, &payload);
}

fn route_request(shared: &ServerShared, request: &HttpRequest, stop: &Arc<AtomicBool>) -> (u16, Value) {
    if request.method != "POST" {
        return (405, json!({"ok": false, "error": {"code": "invalid_input", "message": "只支持 POST"}}));
    }
    let header_token = request.headers.get("x-just-runtime-token").map(String::as_str).unwrap_or("");
    if header_token.is_empty() || header_token != shared.token {
        return (
            403,
            json!({"ok": false, "error": {"code": "permission_denied", "message": "运行时桥令牌缺失或不匹配"}}),
        );
    }
    let body: Value = match serde_json::from_slice(&request.body) {
        Ok(body) => body,
        Err(error) => {
            return (
                400,
                json!({"ok": false, "error": {"code": "invalid_input", "message": format!("请求体不是合法 JSON：{error}")}}),
            );
        }
    };
    let conversation_id = body
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("");
    if conversation_id.is_empty() {
        return (
            400,
            json!({"ok": false, "error": {"code": "invalid_input", "message": "缺少 conversation_id"}}),
        );
    }
    let header_conversation =
        request.headers.get("x-just-runtime-conversation").map(String::as_str).unwrap_or("");
    if header_conversation != conversation_id {
        return (
            403,
            json!({"ok": false, "error": {"code": "permission_denied", "message": "请求头会话 ID 与请求体不一致"}}),
        );
    }
    if let Some(protocol) = body.get("protocol").and_then(Value::as_u64) {
        if protocol != 1 {
            return (
                400,
                json!({"ok": false, "error": {"code": "invalid_input", "message": format!("不支持的运行时协议版本：{protocol}")}}),
            );
        }
    }
    match shared.host.handle_route(&request.path, conversation_id, &body, stop) {
        Ok(data) => (200, json!({"ok": true, "data": data})),
        Err(error) => {
            let status = if error.code == "permission_denied" { 403 } else { error.status };
            (status, error_payload(&error))
        }
    }
}

fn error_payload(error: &RuntimeHostError) -> Value {
    json!({"ok": false, "error": {"code": error.code, "message": error.message}})
}
