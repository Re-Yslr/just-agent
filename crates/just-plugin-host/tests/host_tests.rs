mod common;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use just_plugin_host::{discover_plugins, HostConfig, HostError, HostEvent, PluginHost, PluginState};
use serde_json::json;

fn host_with_timeout(timeout: Duration) -> PluginHost {
    let catalog = discover_plugins(&common::fixtures_root());
    let host = PluginHost::new(HostConfig::default().with_request_timeout(timeout));
    host.add_plugins(catalog.plugins).expect("add fixture plugins");
    host
}

fn wait_for_event<F>(subscription: &just_plugin_host::EventSubscription, predicate: F) -> HostEvent
where
    F: Fn(&HostEvent) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            panic!("timed out waiting for the expected host event");
        }
        match subscription.recv_timeout(left) {
            Ok(event) if predicate(&event) => return event,
            Ok(_) => continue,
            Err(error) => panic!("event wait failed: {error}"),
        }
    }
}

#[cfg(windows)]
fn process_exists(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let output =
        std::process::Command::new("tasklist").args(["/FI", &filter, "/NH"]).output().expect("tasklist");
    String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
}

#[cfg(not(windows))]
fn process_exists(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn plugins_are_lazy_and_echo_answers_requests() {
    let host = host_with_timeout(Duration::from_secs(2));
    assert_eq!(host.state("echo"), Some(PluginState::NotStarted));
    assert!(host.pid("echo").is_none());
    assert!(host.list_plugins().iter().all(|info| info.state == PluginState::NotStarted));

    let reply = host.request("echo", "echo", json!({"text": "你好"})).unwrap();
    assert_eq!(reply, json!({"echo": "你好", "plugin": "echo"}));
    assert_eq!(host.state("echo"), Some(PluginState::Running));
    assert!(host.pid("echo").is_some());

    let contributions = host.get_contributions("echo").unwrap();
    assert!(contributions.iter().any(|item| item.id() == "echo.echo"));
    assert!(!contributions.is_empty());

    let unknown = host.request("missing", "echo", json!({})).unwrap_err();
    assert!(matches!(unknown, HostError::UnknownPlugin { .. }));

    host.shutdown();
    assert_eq!(host.state("echo"), Some(PluginState::Stopped));
}

#[test]
fn event_and_notification_are_delivered_to_subscribers() {
    let host = host_with_timeout(Duration::from_secs(2));
    let subscription = host.subscribe("echo").unwrap();

    let reply = host.request("echo", "emit", json!({"value": 42})).unwrap();
    assert_eq!(reply, json!({"emitted": true}));
    let event = wait_for_event(
        &subscription,
        |event| matches!(event, HostEvent::Event { event, .. } if event == "echo.emitted"),
    );
    match event {
        HostEvent::Event { plugin_id, params, .. } => {
            assert_eq!(plugin_id, "echo");
            assert_eq!(params["value"], json!(42));
        }
        _ => unreachable!(),
    }

    host.request("echo", "notify", json!({"value": 7})).unwrap();
    let notification = wait_for_event(
        &subscription,
        |event| matches!(event, HostEvent::Notification { method, .. } if method == "echo.notified"),
    );
    match notification {
        HostEvent::Notification { params, .. } => assert_eq!(params["value"], json!(7)),
        _ => unreachable!(),
    }
}

#[test]
fn concurrent_requests_are_correlated_by_id() {
    let host = host_with_timeout(Duration::from_secs(5));
    let mut handles = Vec::new();
    for index in 0..12u64 {
        let host = host.clone();
        handles.push(thread::spawn(move || {
            let text = format!("msg-{index}");
            let reply =
                host.request("echo", "echo", json!({"text": text, "delayMs": (12 - index) * 12})).unwrap();
            assert_eq!(reply["echo"], json!(text));
            assert_eq!(reply["plugin"], json!("echo"));
        }));
    }
    for handle in handles {
        handle.join().expect("concurrent request thread");
    }
    assert_eq!(host.state("echo"), Some(PluginState::Running));
    host.shutdown();
}

#[test]
fn timeout_marks_unhealthy_and_only_reload_restarts() {
    let host = host_with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let error = host.request_with_timeout("slow", "slow", json!({}), Duration::from_millis(250)).unwrap_err();
    let elapsed = started.elapsed();
    assert!(matches!(error, HostError::Timeout { timeout_ms: 250, .. }));
    assert!(elapsed >= Duration::from_millis(200), "did not wait for the timeout");
    assert!(elapsed < Duration::from_secs(3), "timeout was not controlled: {elapsed:?}");
    assert!(host.state("slow").unwrap().is_unhealthy());

    let again = host.request("slow", "echo", json!({"text": "x"})).unwrap_err();
    assert!(matches!(again, HostError::Unhealthy { .. }));
    assert!(host.state("slow").unwrap().is_unhealthy(), "no automatic restart");

    host.reload("slow").unwrap();
    let reply = host.request("slow", "echo", json!({"text": "again"})).unwrap();
    assert_eq!(reply["echo"], json!("again"));
    assert_eq!(host.state("slow"), Some(PluginState::Running));
    host.shutdown();
}

#[test]
fn async_request_handle_does_not_block_other_plugins() {
    let host = host_with_timeout(Duration::from_secs(5));
    let pending = host.request_async("slow", "slow", json!({}), Duration::from_millis(300)).unwrap();
    assert_eq!(pending.plugin_id(), "slow");
    assert_eq!(pending.method(), "slow");
    assert!(pending.id() > 0);

    let started = Instant::now();
    let echo = host.request("echo", "echo", json!({"text": "fast"})).unwrap();
    assert_eq!(echo["echo"], json!("fast"));
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "another plugin was blocked for {:?}",
        started.elapsed()
    );

    let error = pending.wait().unwrap_err();
    assert!(matches!(error, HostError::Timeout { timeout_ms: 300, .. }));
    assert!(host.state("slow").unwrap().is_unhealthy());
    host.shutdown();
}

#[test]
fn try_recv_enforces_the_request_deadline() {
    let host = host_with_timeout(Duration::from_secs(5));
    let pending = host.request_async("slow", "slow", json!({}), Duration::from_millis(100)).unwrap();
    assert!(matches!(pending.try_recv(), Ok(None)), "not due yet");
    thread::sleep(Duration::from_millis(500));

    match pending.try_recv() {
        Ok(Some(Err(HostError::Timeout { timeout_ms: 100, .. }))) => {}
        other => panic!("expected Timeout from try_recv, got {other:?}"),
    }
    assert!(host.state("slow").unwrap().is_unhealthy());
    assert!(host.pid("slow").is_none(), "timed-out process was reaped");

    host.reload("slow").unwrap();
    let reply = host.request("slow", "echo", json!({"text": "again"})).unwrap();
    assert_eq!(reply["echo"], json!("again"));
    host.shutdown();
}

#[test]
fn first_requests_wait_for_initialize() {
    let host = host_with_timeout(Duration::from_secs(3));
    let mut handles = Vec::new();
    for index in 0..16u64 {
        let host = host.clone();
        handles.push(thread::spawn(move || {
            let reply = host.request("echo", "echo", json!({"text": format!("first-{index}")})).unwrap();
            assert_eq!(reply["echo"], json!(format!("first-{index}")));
        }));
    }
    for handle in handles {
        handle.join().expect("first-request thread");
    }
    let initialized = host.request("echo", "was_initialized", json!({})).unwrap();
    assert_eq!(initialized["initialized"], json!(true));
    host.shutdown();
}

#[test]
fn crash_is_isolated_and_other_plugins_still_work() {
    let host = host_with_timeout(Duration::from_secs(2));
    let started = Instant::now();
    let error = host.request("crash", "crash", json!({})).unwrap_err();
    assert!(matches!(error, HostError::Crashed { .. }), "got: {error:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(host.state("crash").unwrap().is_unhealthy());

    let blocked = host.request("crash", "echo", json!({"text": "x"})).unwrap_err();
    assert!(matches!(blocked, HostError::Unhealthy { .. }));

    // host and other plugins are still alive
    let echo = host.request("echo", "echo", json!({"text": "still here"})).unwrap();
    assert_eq!(echo["echo"], json!("still here"));

    host.reload("crash").unwrap();
    let revived = host.request("crash", "echo", json!({"text": "revived"})).unwrap();
    assert_eq!(revived["echo"], json!("revived"));
    host.shutdown();
}

#[test]
fn shutdown_reclaims_the_child_process() {
    let host = host_with_timeout(Duration::from_secs(2));
    host.request("echo", "echo", json!({"text": "hi"})).unwrap();
    let pid = host.pid("echo").expect("echo has a pid while running");
    assert!(process_exists(pid), "child process should exist before shutdown");

    host.shutdown();
    assert!(!process_exists(pid), "child process should be gone after shutdown");
    assert_eq!(host.state("echo"), Some(PluginState::Stopped));

    let after = host.request("echo", "echo", json!({})).unwrap_err();
    assert!(matches!(after, HostError::Stopped { .. }), "got: {after:?}");
}

#[test]
fn stderr_goes_to_the_diagnostic_ring_not_to_stdout_protocol() {
    let host = host_with_timeout(Duration::from_secs(2));
    host.request("echo", "stderr", json!({"note": "hello-ring"})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let lines = host.stderr_lines("echo");
        if lines.iter().any(|line| line.contains("hello-ring")) {
            break;
        }
        if Instant::now() > deadline {
            panic!("stderr line never reached the ring: {lines:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let state = host.state("echo").unwrap();
    assert_eq!(state, PluginState::Running, "stderr output must not break the plugin");
    host.shutdown();
}

#[test]
fn non_protocol_stdout_lines_are_reported_and_do_not_kill_the_plugin() {
    let host = host_with_timeout(Duration::from_secs(2));
    let subscription = host.subscribe("echo").unwrap();
    let reply = host.request("echo", "garbage", json!({})).unwrap();
    assert_eq!(reply, json!({"garbage": true}));
    let event = wait_for_event(&subscription, |event| matches!(event, HostEvent::ProtocolError { .. }));
    assert!(matches!(event, HostEvent::ProtocolError { .. }));
    assert_eq!(host.state("echo"), Some(PluginState::Running));
    assert_eq!(host.request("echo", "echo", json!({"text": "ok"})).unwrap()["echo"], json!("ok"));
    host.shutdown();
}

#[test]
fn plugin_request_to_host_is_answered() {
    let host = host_with_timeout(Duration::from_secs(2));
    let reply = host.request("echo", "ask_host", json!({})).unwrap();
    assert_eq!(reply["host"]["ok"], json!(true));
    host.shutdown();
}

#[test]
fn protocol_version_can_be_rejected_by_host_config() {
    let catalog = discover_plugins(&common::fixtures_root());
    let echo = catalog.find("echo").unwrap().clone();
    let host = PluginHost::new(HostConfig::default().with_supported_protocols([2]));
    let error = host.add_plugin(echo).unwrap_err();
    assert!(matches!(error, HostError::UnsupportedProtocol { protocol: 1, .. }));
}

#[test]
fn host_is_cloneable_and_can_be_shared_across_threads() {
    let host = Arc::new(host_with_timeout(Duration::from_secs(2)));
    let cloned = host.clone();
    let handle = thread::spawn(move || cloned.request("echo", "echo", json!({"text": "thread"})).unwrap());
    let reply = handle.join().unwrap();
    assert_eq!(reply["echo"], json!("thread"));
    host.shutdown();
}

#[test]
fn oversized_outgoing_request_is_rejected_before_starting_the_plugin() {
    let catalog = discover_plugins(&common::fixtures_root());
    let host = PluginHost::new(HostConfig::default().with_max_protocol_line_bytes(128));
    host.add_plugins(catalog.plugins).expect("add fixture plugins");
    let error = host.request("echo", "echo", json!({"text": "x".repeat(500)})).unwrap_err();
    assert!(matches!(error, HostError::Protocol { .. }), "got: {error:?}");
    assert!(error.to_string().contains("超过上限"), "got: {error}");
    assert_eq!(host.state("echo"), Some(PluginState::NotStarted));
    host.shutdown();
}

#[test]
fn oversized_outgoing_notification_is_rejected_before_starting_the_plugin() {
    let catalog = discover_plugins(&common::fixtures_root());
    let host = PluginHost::new(HostConfig::default().with_max_protocol_line_bytes(128));
    host.add_plugins(catalog.plugins).expect("add fixture plugins");
    let error = host.notify("echo", "log", json!({"text": "x".repeat(500)})).unwrap_err();
    assert!(matches!(error, HostError::Protocol { .. }), "got: {error:?}");
    assert!(error.to_string().contains("超过上限"), "got: {error}");
    assert_eq!(host.state("echo"), Some(PluginState::NotStarted));
    host.shutdown();
}
