//! 本地回环 HTTP IPC：pi 扩展与工作流网关之间的受控通道。
//!
//! 只绑定 127.0.0.1 的随机端口；所有 /flow 请求必须携带随进程生成的能力令牌与会话 ID。
//! 服务只暴露 turn-context（读当前活动回合配置）与 dispatch（提交一次分发草稿）两个端点，
//! 不暴露模型密钥、文件系统或引擎对象。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use just_contracts::ServiceError;
use just_flow_engine::{DispatchCall, DispatchCallAck};
use serde_json::{json, Value};

use crate::bridge::{BridgeShared, DispatchRequest};
use crate::context::error_json;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const DISPATCH_REPLY_TIMEOUT: Duration = Duration::from_secs(20);

/// 回环 IPC 服务句柄；Drop 时通知 accept 与所有连接工作线程退出并 join（不会遗留监听/连接线程）。
pub(crate) struct IpcServer {
    stop: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl IpcServer {
    pub(crate) fn spawn(listener: TcpListener, shared: Arc<BridgeShared>) -> std::io::Result<Self> {
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let workers = Arc::new(Mutex::new(Vec::new()));
        let thread_workers = Arc::clone(&workers);
        let join = thread::Builder::new()
            .name("just-flow-bridge-ipc".to_owned())
            .spawn(move || accept_loop(listener, shared, thread_stop, thread_workers))?;
        Ok(Self { stop, join: Mutex::new(Some(join)), workers })
    }
}

impl Drop for IpcServer {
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
    shared: Arc<BridgeShared>,
    stop: Arc<AtomicBool>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    while !stop.load(Ordering::SeqCst) {
        reap_finished_workers(&workers);
        match listener.accept() {
            Ok((stream, _peer)) => {
                let worker_shared = Arc::clone(&shared);
                let worker_stop = Arc::clone(&stop);
                let spawned = thread::Builder::new()
                    .name("just-flow-bridge-ipc-conn".to_owned())
                    .spawn(move || handle_worker(stream, worker_shared, worker_stop));
                match spawned {
                    Ok(handle) => {
                        let mut guard = workers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.push(handle);
                    }
                    Err(_) => {
                        // 线程创建失败时不阻塞 accept 线程；该连接被丢弃，下一次请求可重试。
                    }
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

fn handle_worker(mut stream: TcpStream, shared: Arc<BridgeShared>, stop: Arc<AtomicBool>) {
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
                return Err(HttpError { status: 400, message: format!("读取请求失败：{error}") });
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
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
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
                return Err(HttpError { status: 400, message: format!("读取请求体失败：{error}") });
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

fn handle_connection(stream: &mut TcpStream, shared: &BridgeShared, stop: &AtomicBool) {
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

fn route_request(shared: &BridgeShared, request: &HttpRequest, stop: &AtomicBool) -> (u16, Value) {
    if request.method != "POST" {
        return (405, json!({"ok": false, "error": {"code": "invalid_input", "message": "只支持 POST"}}));
    }
    let header_token = request.headers.get("x-just-flow-token").map(String::as_str).unwrap_or("");
    if header_token.is_empty() || header_token != shared.token {
        return (
            403,
            json!({"ok": false, "error": {"code": "permission_denied", "message": "工作流桥令牌缺失或不匹配"}}),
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
        request.headers.get("x-just-flow-conversation").map(String::as_str).unwrap_or("");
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
                json!({"ok": false, "error": {"code": "invalid_input", "message": format!("不支持的 IPC 协议版本：{protocol}")}}),
            );
        }
    }
    match request.path.as_str() {
        "/flow/turn-context" => turn_context(shared, conversation_id),
        "/flow/dispatch" => dispatch(shared, conversation_id, &body, stop),
        _ => (404, json!({"ok": false, "error": {"code": "not_found", "message": "未知的工作流桥端点"}})),
    }
}

fn turn_context(shared: &BridgeShared, conversation_id: &str) -> (u16, Value) {
    let state = shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(active) = state.active_turns.get(conversation_id) else {
        return (
            200,
            json!({
                "ok": true,
                "data": {
                    "hidden_context_text": "",
                    "hidden_context_digest": "",
                    "dispatch_tools": [],
                    "mcp_servers": [],
                }
            }),
        );
    };
    let dispatch_tools: Vec<Value> = active
        .dispatch_tools
        .iter()
        .map(|binding| {
            json!({
                "dispatch_node_id": binding.dispatch_node_id.as_str(),
                "tool_name": binding.tool_name,
                "targets": binding.targets,
                "description": binding.description,
            })
        })
        .collect();
    let mcp_servers: Vec<Value> = active
        .mcp_servers
        .iter()
        .map(|registration| json!({"name": registration.name, "config": registration.config}))
        .collect();
    (
        200,
        json!({
            "ok": true,
            "data": {
                "hidden_context_text": active.hidden_context_text,
                "hidden_context_digest": active.hidden_context_digest,
                "dispatch_tools": dispatch_tools,
                "mcp_servers": mcp_servers,
            }
        }),
    )
}

fn dispatch_error(errors: Vec<ServiceError>) -> (u16, Value) {
    let first = errors.first().cloned().unwrap_or_else(|| ServiceError::unavailable("分发调用失败"));
    let list: Vec<Value> = errors.iter().map(error_json).collect();
    (200, json!({"ok": false, "error": error_json(&first), "errors": list}))
}

fn dispatch(shared: &BridgeShared, conversation_id: &str, body: &Value, stop: &AtomicBool) -> (u16, Value) {
    let Some(tool_name) =
        body.get("tool_name").and_then(Value::as_str).filter(|value| !value.trim().is_empty())
    else {
        return dispatch_error(vec![ServiceError::invalid_input("分发调用缺少 tool_name")]);
    };
    let Some(params) = body.get("params").and_then(Value::as_object) else {
        return dispatch_error(vec![ServiceError::invalid_input("分发调用缺少 params 对象")]);
    };
    let target = params.get("target_name").and_then(Value::as_str).unwrap_or("");
    let prompt = params.get("prompt").and_then(Value::as_str).unwrap_or("");

    let (dispatch_tx, call) = {
        let state = shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(active) = state.active_turns.get(conversation_id) else {
            return dispatch_error(vec![ServiceError::unavailable(
                "当前对话没有进行中的工作流回合，分发调用未送达引擎",
            )]);
        };
        let Some(binding) = active.dispatch_tools.iter().find(|binding| binding.tool_name == tool_name)
        else {
            return dispatch_error(vec![ServiceError::invalid_input(format!(
                "当前回合未暴露分发工具 `{tool_name}`"
            ))]);
        };
        (
            active.dispatch_tx.clone(),
            DispatchCall {
                run_id: active.run_id.clone(),
                node_id: active.node_id.clone(),
                attempt_id: active.attempt_id.clone(),
                dispatch_node_id: binding.dispatch_node_id.clone(),
                target: target.to_owned(),
                prompt: prompt.to_owned(),
            },
        )
    };

    let (reply_tx, reply_rx) = mpsc::channel();
    if dispatch_tx.send(DispatchRequest { call, reply: reply_tx }).is_err() {
        return dispatch_error(vec![ServiceError::unavailable("工作流回合已结束，分发调用未送达引擎")]);
    }
    match wait_for_dispatch_reply(&reply_rx, stop, DISPATCH_REPLY_TIMEOUT) {
        DispatchReply::Reply(Ok(ack)) => (200, dispatch_ack_json(&ack)),
        DispatchReply::Reply(Err(errors)) => dispatch_error(errors),
        DispatchReply::Timeout => dispatch_error(vec![ServiceError::timeout("等待引擎处理分发调用超时")]),
        DispatchReply::Stopped => {
            dispatch_error(vec![ServiceError::unavailable("工作流桥正在关闭，分发调用未送达引擎")])
        }
        DispatchReply::Disconnected => {
            dispatch_error(vec![ServiceError::unavailable("工作流回合已结束，分发调用没有回执")])
        }
    }
}

enum DispatchReply {
    Reply(Result<DispatchCallAck, Vec<ServiceError>>),
    Timeout,
    Stopped,
    Disconnected,
}

fn wait_for_dispatch_reply(
    reply_rx: &mpsc::Receiver<Result<DispatchCallAck, Vec<ServiceError>>>,
    stop: &AtomicBool,
    timeout: Duration,
) -> DispatchReply {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::SeqCst) {
            return DispatchReply::Stopped;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return DispatchReply::Timeout;
        }
        match reply_rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => return DispatchReply::Reply(result),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return DispatchReply::Disconnected,
        }
    }
}

fn dispatch_ack_json(ack: &DispatchCallAck) -> Value {
    json!({
        "ok": true,
        "data": {
            "dispatch_node_id": ack.dispatch_node_id.as_str(),
            "accepted_target": ack.accepted_target,
            "remaining_targets": ack.remaining_targets,
            "complete": ack.complete,
        }
    })
}

/// 生成本地能力令牌：使用标准库随机键哈希 + 时间/进程/序号混合，输出 64 位十六进制。
/// 它只保护回环 IPC，不是模型密钥，也不会写入 pi 子进程之外的任何持久化文件。
pub(crate) fn generate_capability_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hash, Hasher};
    use std::sync::atomic::AtomicU64;

    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let mut out = String::with_capacity(32);
    for round in 0..4u8 {
        let nanos =
            SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_nanos()).unwrap_or(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        round.hash(&mut hasher);
        nanos.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        sequence.hash(&mut hasher);
        let first = hasher.finish();
        first.hash(&mut hasher);
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{ActiveTurnConfig, BridgeRuntime, BridgeShared, DispatchRequest};
    use just_flow_core::{AttemptId, DispatchToolBinding, NodeId, RunId};

    fn post_json(
        addr: std::net::SocketAddr,
        token: &str,
        conversation: &str,
        path: &str,
        body: &Value,
    ) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).expect("read timeout");
        stream.set_write_timeout(Some(Duration::from_secs(5))).expect("write timeout");
        let body = serde_json::to_string(body).expect("json body");
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nX-Just-Flow-Token: {token}\r\nX-Just-Flow-Conversation: {conversation}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).expect("write request");
        stream.flush().expect("flush request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        let (head, body) = response.split_once("\r\n\r\n").expect("http response");
        let status = head
            .lines()
            .next()
            .expect("status line")
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse::<u16>()
            .expect("numeric status");
        let value: Value = serde_json::from_str(body).expect("json response");
        (status, value)
    }

    #[test]
    fn dispatch_wait_does_not_block_other_connections_and_shutdown_aborts_it() {
        let (dispatch_tx, dispatch_rx) = mpsc::channel::<DispatchRequest>();
        let dispatch_rx = Arc::new(Mutex::new(dispatch_rx));
        let mut runtime = BridgeRuntime::default();
        runtime.active_turns.insert(
            "conv-slow".to_owned(),
            ActiveTurnConfig {
                run_id: RunId::from("run-slow"),
                node_id: NodeId::from("leader"),
                attempt_id: AttemptId::from("attempt-slow"),
                conversation_id: "conv-slow".to_owned(),
                hidden_context_text: "hidden-slow".to_owned(),
                hidden_context_digest: "digest".to_owned(),
                dispatch_tools: vec![DispatchToolBinding {
                    dispatch_node_id: NodeId::from("dispatch"),
                    tool_name: "flow_dispatch_dispatch".to_owned(),
                    targets: vec!["研究员".to_owned()],
                    description: "test dispatch".to_owned(),
                }],
                mcp_servers: Vec::new(),
                dispatch_tx,
                dispatch_rx: Arc::clone(&dispatch_rx),
            },
        );
        let shared = Arc::new(BridgeShared {
            token: "test-token".to_owned(),
            ipc_url: String::new(),
            state: Mutex::new(runtime),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = IpcServer::spawn(listener, Arc::clone(&shared)).expect("server");

        let slow_handle = thread::spawn(move || {
            post_json(
                addr,
                "test-token",
                "conv-slow",
                "/flow/dispatch",
                &json!({
                    "protocol": 1,
                    "conversation_id": "conv-slow",
                    "tool_name": "flow_dispatch_dispatch",
                    "params": {"target_name": "研究员", "prompt": "请处理"}
                }),
            )
        });
        // The HTTP worker is now blocked awaiting the engine reply; consume the request from the
        // bridge side but intentionally never reply until the server is dropped.
        let request = {
            let receiver = dispatch_rx.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            receiver.recv_timeout(Duration::from_secs(3)).expect("dispatch request reached bridge")
        };
        assert_eq!(request.call.target, "研究员");

        let started = Instant::now();
        let (status, fast) = post_json(
            addr,
            "test-token",
            "conv-fast",
            "/flow/turn-context",
            &json!({"protocol": 1, "conversation_id": "conv-fast", "reason": "before_agent_start"}),
        );
        assert_eq!(status, 200);
        assert_eq!(fast["ok"], json!(true));
        assert_eq!(fast["data"]["dispatch_tools"], json!([]));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "other connection blocked behind dispatch wait: {:?}",
            started.elapsed()
        );

        // Even a second request for the same blocked conversation is served concurrently.
        let (status, config) = post_json(
            addr,
            "test-token",
            "conv-slow",
            "/flow/turn-context",
            &json!({"protocol": 1, "conversation_id": "conv-slow", "reason": "before_agent_start"}),
        );
        assert_eq!(status, 200);
        assert_eq!(config["data"]["hidden_context_text"], json!("hidden-slow"));
        assert_eq!(config["data"]["dispatch_tools"][0]["tool_name"], json!("flow_dispatch_dispatch"));

        // Dropping the server must abort the blocked wait promptly instead of waiting 20 seconds.
        let shutdown_started = Instant::now();
        drop(server);
        let shutdown_elapsed = shutdown_started.elapsed();
        let (slow_status, slow_body) = slow_handle.join().expect("slow client join");
        assert_eq!(slow_status, 200);
        assert_eq!(slow_body["ok"], json!(false));
        assert_eq!(slow_body["error"]["code"], json!("unavailable"));
        assert!(slow_body["error"]["message"].as_str().unwrap_or("").contains("关闭"), "body={slow_body}");
        assert!(
            shutdown_elapsed < Duration::from_secs(3),
            "IPC shutdown was blocked by dispatch wait: {shutdown_elapsed:?}"
        );
        drop(request);
        drop(shared);
    }
}
