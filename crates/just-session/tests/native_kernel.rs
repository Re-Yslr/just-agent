//! 编排器 + 原生内核集成：真实会话状态机、事件投影、权限审批与文件写入。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use just_contracts::{PermissionPreset, ProviderApi, TurnOutcome};
use just_kernel::KernelToolBackend;
use just_session::{KernelSupervisor, SessionOrchestrator, ToolStatus, TranscriptEntry};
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

fn orchestrator(port: u16) -> (tempfile::TempDir, String, String, SessionOrchestrator) {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let workspace_dir = temp.path().join("workspace");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&workspace_dir).unwrap();
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
    let settings = SettingsService::new(store.clone());
    let provider = settings
        .create_provider(ProviderInput::new(
            "mock",
            format!("http://127.0.0.1:{port}/v1"),
            ProviderApi::OpenAiCompletions,
        ))
        .unwrap();
    let model = settings
        .create_model(&provider.id, ModelInput::new("mock-model", "mock-model", 128_000, 4_096))
        .unwrap();
    let workspace =
        store.create_workspace(workspace_dir.to_string_lossy().as_ref(), "原生内核测试", true).unwrap();
    let supervisor = KernelSupervisor::new(store.clone(), settings.clone(), data_dir);
    let orchestrator = SessionOrchestrator::new_native(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let conversation = orchestrator.create_conversation(Some(&workspace.id), "原生对话").unwrap();
    orchestrator.set_permission(&conversation.id, PermissionPreset::FullAccess).unwrap();
    orchestrator.set_model(&conversation.id, Some(&model.id)).unwrap();
    (temp, workspace_dir.to_string_lossy().into_owned(), conversation.id, orchestrator)
}

#[test]
fn orchestrator_native_text_turn_reaches_completed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond_sse(
            &mut stream,
            &[r#"{"choices":[{"delta":{"content":"来自原生内核的答复"},"finish_reason":"stop"}]}"#, "[DONE]"],
        );
    });
    let (_temp, _workspace, conversation, orchestrator) = orchestrator(port);
    let report = orchestrator.send_and_wait(&conversation, "你好", Duration::from_secs(10)).unwrap();
    server.join().unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("来自原生内核的答复"));
    let snapshot = orchestrator.snapshot(&conversation).unwrap();
    assert!(snapshot.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Assistant { text, .. } if text.contains("来自原生内核的答复")
    )));
    let _ = orchestrator.close_all();
}

struct NoopBackend;
impl KernelToolBackend for NoopBackend {}

#[test]
fn orchestrator_native_write_tool_passes_full_access_and_updates_snapshot() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond_sse(
            &mut stream,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write","type":"function","function":{"name":"write","arguments":"{\"path\":\"out.txt\",\"content\":\"written by kernel\"}"}}]}}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
        );
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_http_request(&mut stream);
        assert!(request.contains("written by kernel"), "工具结果应回到第二轮模型请求");
        respond_sse(
            &mut stream,
            &[r#"{"choices":[{"delta":{"content":"写入完成"},"finish_reason":"stop"}]}"#, "[DONE]"],
        );
    });
    let (_temp, workspace, conversation, orchestrator) = orchestrator(port);
    let _ = Arc::new(NoopBackend);
    let report = orchestrator.send_and_wait(&conversation, "写一个文件", Duration::from_secs(10)).unwrap();
    server.join().unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let written = std::fs::read_to_string(std::path::Path::new(&workspace).join("out.txt")).unwrap();
    assert_eq!(written, "written by kernel");
    let snapshot = orchestrator.snapshot(&conversation).unwrap();
    assert!(snapshot.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::ToolCall { name, status, .. } if name == "write" && *status == ToolStatus::Succeeded
    )));
    let _ = orchestrator.close_all();
}
