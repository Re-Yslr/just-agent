//! 原生内核端到端：本地 mock SSE 服务驱动 Provider → Loop → 工具 → 持久化。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use just_contracts::ProviderApi;
use just_kernel::{KernelConfig, KernelEventKind, KernelSession, RunState};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_store::SqliteStore;

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut header_end = None;
    while header_end.is_none() {
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        header_end = data.windows(4).position(|window| window == b"\r\n\r\n").map(|pos| pos + 4);
    }
    let header_end = header_end.unwrap_or(data.len());
    let headers = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let content_length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while data.len() < header_end + content_length {
        let read = stream.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn respond_sse(stream: &mut std::net::TcpStream, events: &[&str]) {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(event);
        body.push_str("\n\n");
    }
    let response =
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}");
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn setup(data_dir: &std::path::Path, port: u16) -> (SqliteStore, SettingsService) {
    let store = SqliteStore::open(data_dir.join("test.sqlite")).unwrap();
    let settings = SettingsService::new(store.clone());
    let provider = settings
        .create_provider(ProviderInput::new(
            "mock",
            format!("http://127.0.0.1:{port}/v1"),
            ProviderApi::OpenAiCompletions,
        ))
        .unwrap();
    settings.create_model(&provider.id, ModelInput::new("mock-model", "mock-model", 128_000, 4_096)).unwrap();
    (store, settings)
}

fn make_session(
    data_dir: &std::path::Path,
    store: SqliteStore,
    settings: SettingsService,
    tools: bool,
) -> KernelSession {
    let session = KernelSession::new(KernelConfig {
        conversation_id: "conv-test".to_owned(),
        workspace_id: None,
        workspace_root: Some(data_dir.to_path_buf()),
        data_dir: data_dir.to_path_buf(),
        library_root: data_dir.join("skills"),
        session_file: Some(data_dir.join("sessions").join("session-conv-test.jsonl")),
        user_prompt: "请用中文回答。".to_owned(),
        prompt_replace: false,
        store,
        settings,
        pwsh: None,
        backend: None,
        oneshot: false,
        tools_enabled: tools,
        extra_env: Vec::new(),
    });
    session.ensure_started().unwrap();
    let handle = session.set_model("mock", "mock-model").unwrap();
    assert!(handle.wait(Duration::from_secs(2)).unwrap().success);
    session
}

fn collect_until_settled(session: &KernelSession) -> Vec<KernelEventKind> {
    let mut events = Vec::new();
    for _ in 0..200 {
        match session.next_event(Duration::from_millis(200)) {
            Ok(event) => {
                let terminal = matches!(event.kind, KernelEventKind::RunState(RunState::AgentSettled { .. }));
                events.push(event.kind);
                if terminal {
                    return events;
                }
            }
            Err(_) => continue,
        }
    }
    panic!("内核回合未在预期时间内结算");
}

#[test]
fn native_loop_streams_text_and_persists_transcript() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_http_request(&mut stream);
        assert!(request.contains("\"stream\":true"), "{request}");
        respond_sse(
            &mut stream,
            &[
                r#"{"choices":[{"delta":{"content":"你好"}}]}"#,
                r#"{"choices":[{"delta":{"content":"！"},"finish_reason":"stop"}]}"#,
                "[DONE]",
            ],
        );
    });
    let dir = tempfile::tempdir().unwrap();
    let (store, settings) = setup(dir.path(), port);
    let session = make_session(dir.path(), store, settings, false);
    let handle = session.prompt("打个招呼").unwrap();
    assert!(handle.wait(Duration::from_secs(2)).unwrap().success);
    let events = collect_until_settled(&session);
    server.join().unwrap();

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            KernelEventKind::MessageDelta(just_kernel::MessageDelta::Text { delta, .. }) => {
                Some(delta.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(text, "你好！");
    assert!(events.iter().any(|event| matches!(event, KernelEventKind::MessageEnd { message } if message.get("stopReason").and_then(|v| v.as_str()) == Some("stop"))));
    assert!(
        events.iter().any(|event| matches!(
            event,
            KernelEventKind::RunState(RunState::AgentSettled { aborted: false })
        ))
    );
    let log = std::fs::read_to_string(dir.path().join("sessions").join("session-conv-test.jsonl")).unwrap();
    assert!(log.contains("打个招呼"));
    assert!(log.contains("你好！"));
    let _ = session.shutdown(Duration::from_millis(200));
}

#[test]
fn native_loop_executes_read_tool_and_feeds_result_back() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_http_request(&mut stream);
        assert!(request.contains("\"tools\""), "工具定义应随请求发送");
        assert!(request.contains("\"name\":\"read\""), "{request}");
        respond_sse(
            &mut stream,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"path\":\"hello.txt\"}"}}]}}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
        );
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_http_request(&mut stream);
        assert!(request.contains("hello world"), "工具结果应回填给模型：{request}");
        respond_sse(
            &mut stream,
            &[r#"{"choices":[{"delta":{"content":"已读取文件。"},"finish_reason":"stop"}]}"#, "[DONE]"],
        );
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hello.txt"), "hello world").unwrap();
    let (store, settings) = setup(dir.path(), port);
    let session = Arc::new(make_session(dir.path(), store, settings, true));
    let handle = session.prompt("读取 hello.txt").unwrap();
    assert!(handle.wait(Duration::from_secs(2)).unwrap().success);
    let events = collect_until_settled(&session);
    server.join().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        KernelEventKind::ToolEnd { tool_name, is_error, result, .. }
            if tool_name == "read" && !is_error && result.as_str().is_some_and(|text| text.contains("hello world"))
    )));
    let final_text: String = events
        .iter()
        .filter_map(|event| match event {
            KernelEventKind::MessageDelta(just_kernel::MessageDelta::Text { delta, .. }) => {
                Some(delta.as_str())
            }
            _ => None,
        })
        .collect();
    assert!(final_text.contains("已读取文件。"));
    let _ = session.shutdown(Duration::from_millis(200));
}

#[test]
fn native_loop_runs_consecutive_read_only_tools_in_parallel_and_keeps_order() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond_sse(
            &mut stream,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read","arguments":"{\"path\":\"a.txt\"}"}},{"index":1,"id":"call_b","type":"function","function":{"name":"read","arguments":"{\"path\":\"b.txt\"}"}}]}}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
        );
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_http_request(&mut stream);
        assert!(request.contains("alpha"), "第一份只读结果应回填：{request}");
        assert!(request.contains("beta"), "第二份只读结果应回填：{request}");
        respond_sse(
            &mut stream,
            &[r#"{"choices":[{"delta":{"content":"两个文件都读完了。"},"finish_reason":"stop"}]}"#, "[DONE]"],
        );
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(dir.path().join("b.txt"), "beta").unwrap();
    let (store, settings) = setup(dir.path(), port);
    let session = Arc::new(make_session(dir.path(), store, settings, true));
    let handle = session.prompt("读取两个文件").unwrap();
    assert!(handle.wait(Duration::from_secs(2)).unwrap().success);
    let events = collect_until_settled(&session);
    server.join().unwrap();
    let ends: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            KernelEventKind::ToolEnd { tool_name, is_error, .. } if tool_name == "read" && !is_error => {
                Some(tool_name.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 2, "两个只读工具都应产生完成事件");
    let _ = session.shutdown(Duration::from_millis(200));
}
