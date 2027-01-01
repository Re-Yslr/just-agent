mod common;

use std::time::{Duration, Instant};

use common::{fake_config, process_is_alive, wait_event, wait_until};
use just_pi::{CompactionEvent, MessageDelta, PiError, PiEventKind, PiSession, RunState, SessionState};
use serde_json::{json, Value};

#[test]
fn normal_shutdown_closes_stdin_first_and_exits_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let exit_file = dir.path().join("exit.json");
    let config = fake_config()
        .with_extra_args(vec!["--fake-exit-file".to_owned(), exit_file.to_string_lossy().into_owned()]);
    let session = PiSession::new(config);
    assert!(session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap().success);

    let report = session.shutdown(Duration::from_secs(5)).unwrap();
    assert!(!report.forced, "正常关闭不应需要强杀");
    assert!(!report.already_stopped);
    assert!(report.exit.as_ref().is_some_and(|e| e.success));
    assert_eq!(session.state(), SessionState::Stopped);

    let exit: Value = serde_json::from_str(&std::fs::read_to_string(&exit_file).unwrap()).unwrap();
    assert_eq!(exit["event"], "exit-0", "stdin 关闭让 fake-pi 自行退出");
}

#[test]
fn forced_shutdown_kills_the_whole_process_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("main.pid");
    let child_file = dir.path().join("child.json");
    let config = fake_config()
        .with_extra_args(vec!["--fake-pid-file".to_owned(), pid_file.to_string_lossy().into_owned()]);
    let session = PiSession::new(config);
    assert!(session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap().success);

    assert!(
        session.request(json!({"type": "__stubborn"})).unwrap().wait(Duration::from_secs(5)).unwrap().success
    );
    let spawn = session
        .request(json!({"type": "__spawn_child", "pidFile": child_file.to_string_lossy()}))
        .unwrap()
        .wait(Duration::from_secs(5))
        .unwrap();
    let child_pid = spawn.data_or_null()["childPid"].as_u64().unwrap() as u32;
    let main_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(wait_until(Duration::from_secs(5), || process_is_alive(child_pid)));
    assert!(process_is_alive(main_pid));

    let start = Instant::now();
    let report = session.shutdown(Duration::from_millis(200)).unwrap();
    assert!(report.forced, "stubborn 的 fake-pi 不理会 stdin EOF，必须超时强杀");
    assert!(start.elapsed() >= Duration::from_millis(200));
    assert!(report.exit.as_ref().is_some_and(|e| !e.success));
    assert!(wait_until(Duration::from_secs(5), || !process_is_alive(child_pid)), "子进程不能残留");
    assert!(!process_is_alive(main_pid), "pi 主进程不能残留");
}

#[test]
fn abnormal_exit_is_structured_and_restart_reopens_same_session_file() {
    let dir = tempfile::tempdir().unwrap();
    let session_file = dir.path().join("same-session.jsonl");
    let config = fake_config().with_session_file(&session_file);
    let session = PiSession::new(config);

    let state = session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap();
    assert_eq!(state.data_or_null()["sessionFile"], session_file.to_string_lossy().as_ref());

    let crash = session.request(json!({"type": "__crash", "code": 7})).unwrap();
    let err = crash.wait(Duration::from_secs(5)).unwrap_err();
    match err {
        PiError::ProcessExited(exit) => {
            assert_eq!(exit.code, Some(7));
            assert!(!exit.success);
        }
        other => panic!("expected ProcessExited, got {other:?}"),
    }
    assert_eq!(session.state(), SessionState::Stopped);
    let exit_event =
        wait_event(&session, Duration::from_secs(5), |e| matches!(e.kind, PiEventKind::ProcessExited(_)))
            .expect("应收到结构化 ProcessExited 事件");
    match exit_event.kind {
        PiEventKind::ProcessExited(exit) => assert_eq!(exit.code, Some(7)),
        other => panic!("{other:?}"),
    }
    assert_eq!(session.exit_info().and_then(|e| e.code), Some(7));

    // 同一会话文件重开：ensure_started 用相同 config（同一 session_file）再 spawn。
    session.ensure_started().unwrap();
    assert_eq!(session.state(), SessionState::Running);
    let state2 = session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap();
    assert_eq!(state2.data_or_null()["sessionFile"], session_file.to_string_lossy().as_ref());
    assert!(state2.success);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn drop_releases_the_child_process() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid.txt");
    let config = fake_config()
        .with_extra_args(vec!["--fake-pid-file".to_owned(), pid_file.to_string_lossy().into_owned()]);
    let session = PiSession::new(config);
    assert!(session.get_state().unwrap().wait(Duration::from_secs(10)).unwrap().success);
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(process_is_alive(pid));
    drop(session);
    assert!(wait_until(Duration::from_secs(5), || !process_is_alive(pid)));
}

#[test]
fn normal_run_sequence_ends_only_on_agent_settled() {
    let session = PiSession::new(fake_config());
    let handle = session.prompt("run-normal").unwrap();
    assert_eq!(handle.wait(Duration::from_secs(10)).unwrap().data_or_null()["disposition"], "started");

    let events = common::collect_until(&session, Duration::from_secs(20), |e| e.is_run_terminal());
    assert!(!events.is_empty());
    let last = events.last().unwrap();
    assert!(last.is_run_terminal());
    assert!(matches!(last.kind, PiEventKind::RunState(RunState::AgentSettled { aborted: false })));
    // agent_end 出现过，但在这之前都不是 terminal。
    let agent_end_pos = events
        .iter()
        .position(|e| matches!(e.kind, PiEventKind::RunState(RunState::AgentEnd { .. })))
        .expect("normal sequence 应含 agent_end");
    assert!(!events[agent_end_pos].is_run_terminal(), "agent_end 不是终态");
    for event in &events[..events.len() - 1] {
        assert!(!event.is_run_terminal());
    }

    let mut text = String::new();
    let mut saw_thinking = false;
    let mut saw_tool_start = false;
    let mut saw_tool_update = false;
    let mut saw_tool_end = false;
    let mut saw_autoretry = false;
    let mut saw_compaction = false;
    let mut saw_queue = false;
    for event in &events {
        match &event.kind {
            PiEventKind::MessageDelta(MessageDelta::Text { delta, .. }) => text.push_str(delta),
            PiEventKind::MessageDelta(MessageDelta::Thinking { .. }) => saw_thinking = true,
            PiEventKind::ToolStart { .. } => saw_tool_start = true,
            PiEventKind::ToolUpdate { .. } => saw_tool_update = true,
            PiEventKind::ToolEnd { .. } => saw_tool_end = true,
            PiEventKind::AutoRetry(_) => saw_autoretry = true,
            PiEventKind::Compaction(CompactionEvent::Start { .. }) => saw_compaction = true,
            PiEventKind::QueueUpdate(_) => saw_queue = true,
            _ => {}
        }
    }
    assert!(text.contains("Hello world\u{2028}line2!"), "text={text:?}");
    assert!(saw_thinking && saw_tool_start && saw_tool_update && saw_tool_end);
    assert!(saw_autoretry && saw_compaction && saw_queue);
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn malformed_stdout_line_is_surfaced_not_panicked() {
    let session = PiSession::new(fake_config());
    let handle = session.request(json!({"type": "__raw", "chunks": ["{not json}\n"]})).unwrap();
    let event = wait_event(&session, Duration::from_secs(10), |e| {
        matches!(e.kind, PiEventKind::MalformedRecord { .. })
    })
    .expect("坏记录应作为 MalformedRecord 事件暴露");
    match event.kind {
        PiEventKind::MalformedRecord { line, .. } => assert_eq!(line, "{not json}"),
        other => panic!("{other:?}"),
    }
    assert!(handle.wait(Duration::from_secs(5)).unwrap().success);
    assert!(session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap().success);
    let _ = session.shutdown(Duration::from_secs(5));
}
