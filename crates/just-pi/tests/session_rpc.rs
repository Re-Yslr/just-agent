mod common;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use common::{fake_config, wait_event, wait_until};
use just_pi::{MessageDelta, PiError, PiEventKind, PiSession, RunState, SessionState};
use serde_json::{json, Value};

fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let pos = args.iter().position(|a| a == flag)?;
    args.get(pos + 1).map(String::as_str)
}

#[test]
fn lazy_spawn_and_get_state_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let argv_file = dir.path().join("argv.json");
    let pid_file = dir.path().join("pid.txt");

    let config = fake_config().with_extra_args(vec![
        "--fake-argv-file".to_owned(),
        argv_file.to_string_lossy().into_owned(),
        "--fake-pid-file".to_owned(),
        pid_file.to_string_lossy().into_owned(),
    ]);
    let session = PiSession::new(config);

    assert_eq!(session.state(), SessionState::NotStarted, "new() 必须 lazy");
    assert!(!argv_file.exists());
    assert!(!pid_file.exists());

    let response = session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap();
    assert!(response.success);
    assert_eq!(response.command.as_deref(), Some("get_state"));
    assert_eq!(response.data_or_null()["sessionId"], "fake-session-1");
    assert_eq!(session.state(), SessionState::Running);
    assert!(argv_file.exists(), "get_state 时应已 spawn");
    assert!(pid_file.exists());

    let argv: Value = serde_json::from_str(&std::fs::read_to_string(&argv_file).unwrap()).unwrap();
    let args: Vec<String> =
        argv["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
    assert_eq!(&args[0..3], &["--mode", "rpc", "--fake-argv-file"]);
    assert_eq!(PathBuf::from(&args[3]), argv_file);

    let report = session.shutdown(Duration::from_secs(5)).unwrap();
    assert!(!report.forced);
    assert!(!report.already_stopped);
    assert!(report.exit.as_ref().is_some_and(|e| e.success));
    assert_eq!(session.state(), SessionState::Stopped);
    assert!(session.shutdown(Duration::from_secs(1)).unwrap().already_stopped);
}

#[test]
fn config_passes_agent_dir_session_dir_session_file_cwd_and_extra_args() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    let agent = dir.path().join("agent");
    let sessions = dir.path().join("sessions");
    let session_file = sessions.join("same-session.jsonl");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();

    let argv_file = dir.path().join("argv.json");
    let config = fake_config()
        .with_cwd(&cwd)
        .with_agent_dir(&agent)
        .with_session_dir(&sessions)
        .with_session_file(&session_file)
        .with_extra_args(vec!["--fake-argv-file".to_owned(), argv_file.to_string_lossy().into_owned()]);
    let session = PiSession::new(config);
    let response = session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap();
    let data = response.data_or_null();

    let args: Vec<String> =
        data["fakeArgv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
    assert_eq!(arg_after(&args, "--agent-dir").map(PathBuf::from), Some(agent.clone()));
    assert_eq!(arg_after(&args, "--session-dir").map(PathBuf::from), Some(sessions.clone()));
    assert_eq!(arg_after(&args, "--session").map(PathBuf::from), Some(session_file.clone()));
    assert!(args.iter().any(|a| a == "--fake-argv-file"));
    assert_eq!(
        std::fs::canonicalize(data["fakeCwd"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&cwd).unwrap()
    );
    assert_eq!(data["sessionFile"].as_str().unwrap(), session_file.to_string_lossy());
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn concurrent_requests_correlate_by_unique_id_out_of_order() {
    let session = PiSession::new(fake_config());
    let slow = session.request(json!({"type": "echo", "value": "slow", "delayMs": 300})).unwrap();
    let fast = session.request(json!({"type": "echo", "value": "fast", "delayMs": 10})).unwrap();
    assert_ne!(slow.id(), fast.id());
    assert!(slow.id().starts_with("just-pi-"));

    // slow 先发、fast 先回：按 id 对应，不能按到达顺序。
    let fast_resp = fast.wait(Duration::from_secs(5)).unwrap();
    assert_eq!(fast_resp.data_or_null()["echo"], "fast");
    assert_eq!(fast_resp.data_or_null()["requestId"], fast.id());
    let slow_resp = slow.wait(Duration::from_secs(5)).unwrap();
    assert_eq!(slow_resp.data_or_null()["echo"], "slow");
    assert_eq!(slow_resp.data_or_null()["requestId"], slow.id());

    let handles: Vec<_> =
        (0..20).map(|i| session.request(json!({"type": "echo", "value": i})).unwrap()).collect();
    let ids: HashSet<&str> = handles.iter().map(|h| h.id()).collect();
    assert_eq!(ids.len(), 20, "每个请求 id 必须唯一");
    for handle in &handles {
        let resp = handle.wait(Duration::from_secs(5)).unwrap();
        assert_eq!(resp.data_or_null()["requestId"], handle.id());
        assert_eq!(
            resp.data_or_null()["echo"],
            json!(handles.iter().position(|h| h.id() == handle.id()).unwrap())
        );
    }
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn request_timeout_is_a_structured_error_and_session_stays_alive() {
    let session = PiSession::new(fake_config());
    let never = session.request(json!({"type": "__never"})).unwrap();
    let err = never.wait(Duration::from_millis(100)).unwrap_err();
    match err {
        PiError::Timeout { request_id, waited_ms } => {
            assert_eq!(request_id, never.id());
            assert_eq!(waited_ms, 100);
        }
        other => panic!("expected Timeout, got {other:?}"),
    }
    // 超时只影响这个请求；会话仍然可用。
    assert!(session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn u2028_and_u2029_inside_strings_do_not_split_records() {
    let session = PiSession::new(fake_config());
    let raw_line = "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"a\u{2028}b\u{2029}c\"}}\n".to_owned();
    let handle = session.request(json!({"type": "__raw", "chunks": [raw_line]})).unwrap();
    let event = wait_event(&session, Duration::from_secs(10), |e| {
        matches!(e.kind, PiEventKind::MessageDelta(MessageDelta::Text { .. }))
    })
    .expect("应收到 U+2028 所在的那一条消息事件");
    match event.kind {
        PiEventKind::MessageDelta(MessageDelta::Text { delta, .. }) => {
            assert_eq!(delta, "a\u{2028}b\u{2029}c");
        }
        other => panic!("{other:?}"),
    }
    assert!(handle.wait(Duration::from_secs(5)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn fragmented_and_glued_json_records_are_reassembled() {
    let session = PiSession::new(fake_config());
    let line1 = serde_json::to_string(&json!({
        "type": "message_update",
        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "fragment"}
    }))
    .unwrap()
        + "\n";
    let line2 = "{\"type\":\"agent_settled\",\"aborted\":false}\n";
    let full = format!("{line1}{line2}");
    let chunks: Vec<String> =
        full.as_bytes().chunks(3).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect();
    let handle = session.request(json!({"type": "__raw", "chunks": chunks, "delayMs": 1})).unwrap();
    let delta = wait_event(&session, Duration::from_secs(10), |e| {
        matches!(e.kind, PiEventKind::MessageDelta(MessageDelta::Text { .. }))
    })
    .unwrap();
    match delta.kind {
        PiEventKind::MessageDelta(MessageDelta::Text { delta, .. }) => {
            assert_eq!(delta, "fragment")
        }
        other => panic!("{other:?}"),
    }
    let settled = wait_event(&session, Duration::from_secs(10), |e| e.is_run_terminal()).unwrap();
    assert!(matches!(settled.kind, PiEventKind::RunState(RunState::AgentSettled { .. })));
    assert!(handle.wait(Duration::from_secs(5)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn large_message_roundtrips_without_loss() {
    let session = PiSession::new(fake_config());
    let payload = "a".repeat(4 * 1024 * 1024);
    let command = json!({
        "type": "__emit",
        "events": [
            {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": payload}},
            {"type": "agent_settled", "aborted": false}
        ]
    });
    let handle = session.request(command).unwrap();
    let event = wait_event(&session, Duration::from_secs(30), |e| {
        matches!(e.kind, PiEventKind::MessageDelta(MessageDelta::Text { .. }))
    })
    .expect("4MiB 大消息应完好到达");
    match event.kind {
        PiEventKind::MessageDelta(MessageDelta::Text { delta, .. }) => {
            assert_eq!(delta.len(), 4 * 1024 * 1024);
            assert!(delta.bytes().all(|b| b == b'a'));
        }
        other => panic!("{other:?}"),
    }
    assert!(wait_event(&session, Duration::from_secs(10), |e| e.is_run_terminal()).is_some());
    assert!(handle.wait(Duration::from_secs(20)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn stderr_noise_is_bounded_and_does_not_affect_protocol() {
    let mut config = fake_config();
    config.stderr_ring_bytes = 1024;
    let session = PiSession::new(config);
    let response = session
        .request(json!({"type": "__stderr", "count": 100, "size": 200}))
        .unwrap()
        .wait(Duration::from_secs(10))
        .unwrap();
    assert!(response.success);
    assert!(wait_until(Duration::from_secs(5), || session.stderr_snapshot().total_bytes >= 20_000));
    let snap = session.stderr_snapshot();
    assert_eq!(snap.bytes, 1024);
    assert!(snap.truncated);
    assert!(snap.total_bytes >= 20_000);
    assert!(snap.text.bytes().all(|b| b == b'E' || b == b'\n'));
    // 协议仍正常
    assert!(session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn backpressure_never_drops_and_coalesces_deltas() {
    let mut config = fake_config();
    config.event_capacity = 2;
    let session = PiSession::new(config);
    let count = 300usize;
    let size = 1024usize;
    let handle = session.request(json!({"type": "__flood", "count": count, "size": size})).unwrap();
    assert!(handle.wait(Duration::from_secs(10)).unwrap().success);
    // 故意不读一会儿，让有界事件队列 + OS 管道被灌满，reader 应该被背压。
    std::thread::sleep(Duration::from_millis(50));

    let mut total = 0usize;
    let mut deltas = 0usize;
    let mut saw_settled = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !saw_settled {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "背压后消费超时");
        match session.next_event(left) {
            Ok(event) => match event.kind {
                PiEventKind::MessageDelta(MessageDelta::Text { delta, .. }) => {
                    total += delta.len();
                    deltas += 1;
                }
                PiEventKind::RunState(RunState::AgentSettled { .. }) => saw_settled = true,
                _ => {}
            },
            Err(other) => panic!("next_event: {other:?}"),
        }
    }
    assert_eq!(total, count * size, "背压不能丢数据");
    assert!(deltas < count, "相邻文本 delta 应合帧：deltas={deltas} < count={count}");
    assert!(deltas >= 1);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn all_required_command_wrappers_roundtrip() {
    let session = PiSession::new(fake_config());
    let requests = vec![
        ("prompt", session.prompt("hello").unwrap()),
        ("steer", session.steer("hello").unwrap()),
        ("follow_up", session.follow_up("hello").unwrap()),
        ("abort", session.abort().unwrap()),
        ("set_model", session.set_model("openai", "gpt-test").unwrap()),
        ("set_thinking_level", session.set_thinking_level("high").unwrap()),
        ("get_state", session.get_state().unwrap()),
        ("get_messages", session.get_messages().unwrap()),
        ("get_session_stats", session.get_session_stats().unwrap()),
        ("get_entries", session.get_entries(None).unwrap()),
        ("get_tree", session.get_tree().unwrap()),
        ("new_session", session.new_session().unwrap()),
        ("fork", session.fork("entry-1").unwrap()),
        ("clone", session.clone_session().unwrap()),
    ];
    for (name, handle) in requests {
        let response = handle.wait(Duration::from_secs(10)).unwrap();
        assert!(response.success, "wrapper {name} failed: {response:?}");
        assert_eq!(response.command.as_deref(), Some(name));
    }
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn suspend_then_ensure_started_reopens() {
    let session = PiSession::new(fake_config());
    assert!(session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap().success);
    let report = session.suspend(Duration::from_secs(5)).unwrap();
    assert!(!report.forced);
    assert_eq!(session.state(), SessionState::Stopped);
    session.ensure_started().unwrap();
    assert_eq!(session.state(), SessionState::Running);
    assert!(session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}
#[test]
fn session_stats_and_entries_cover_real_pi_1_12_0_fields() {
    let session = PiSession::new(fake_config());
    let stats = session.get_session_stats().unwrap().wait(Duration::from_secs(10)).unwrap();
    assert!(stats.success);
    let data = stats.data_or_null();
    assert_eq!(data["sessionId"], "fake-session-1");
    for field in ["userMessages", "assistantMessages", "toolCalls", "toolResults", "totalMessages"] {
        assert!(data[field].as_u64().is_some(), "缺少计数字段 {field}: {data}");
    }
    let tokens = &data["tokens"];
    for field in ["input", "output", "cacheRead", "cacheWrite", "total"] {
        assert!(tokens[field].as_u64().is_some(), "缺少 tokens.{field}: {data}");
    }
    assert_eq!(tokens["total"].as_u64().unwrap(), 175);
    assert!(data["cost"].as_f64().is_some());
    // 真实 pi 1.12.0 的可选 contextUsage：{tokens, contextWindow, percent}，tokens/percent 可为 null。
    let context = &data["contextUsage"];
    assert_eq!(context["tokens"].as_u64(), Some(1200));
    assert_eq!(context["contextWindow"].as_u64(), Some(128000));
    assert!(context["percent"].as_f64().is_some());
    assert!(context["percent"].as_f64().unwrap() > 0.0);

    let entries = session.get_entries(None).unwrap().wait(Duration::from_secs(10)).unwrap();
    assert!(entries.success);
    let entries_data = entries.data_or_null();
    assert!(entries_data["entries"].is_array());
    assert!(entries_data.get("leafId").is_some(), "get_entries 返回 {{entries, leafId}}: {entries_data}");
    let _ = session.shutdown(Duration::from_secs(5));
}
