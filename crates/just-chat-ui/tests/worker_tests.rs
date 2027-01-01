//! 非阻塞 UI 边界回归：GPUI 回调使用的 `ChatWorker::submit` 必须立即返回；
//! 等待 prompt-ack 的阻塞 send 由后台线程承担，结果经事件与通知回填。

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use just_chat_ui::{ChatCommand, ChatWorker, ChatWorkerNotice, ComposerMode};
use just_pi::PiConfig;
use just_session::{PiSupervisor, SessionOrchestrator, TurnOutcome};
use just_settings::SettingsService;
use just_store::SqliteStore;

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("just-session")
        .join("tests")
        .join("fixtures")
        .join("fake-pi.mjs")
}

#[test]
fn worker_submit_returns_immediately_while_prompt_ack_blocks_in_background() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let workspace_path = temp.path().join("workspace");
    fs::create_dir_all(&workspace_path).expect("workspace");
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
    let settings = SettingsService::new(store.clone());
    let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_path.to_string_lossy().as_ref(), "worker 测试", true)
        .expect("workspace");
    let conversation =
        orchestrator.create_conversation(Some(&workspace.id), "后台发送测试").expect("conversation");

    let worker = ChatWorker::spawn(orchestrator.clone(), conversation.id.clone());
    // 初始加载在 worker 线程完成；主线程只是等通知（实际 GPUI 中由 pump 轮询）。
    match worker.recv_notice_timeout(Duration::from_secs(5)).expect("initial state notice") {
        ChatWorkerNotice::State { snapshot, options } => {
            assert_eq!(snapshot.conversation.id, conversation.id);
            assert!(snapshot.entries.is_empty());
            assert_eq!(options.effective_prompt_preset_id, "pi-default");
        }
        ChatWorkerNotice::Error { message } => panic!("unexpected initial error: {message}"),
        ChatWorkerNotice::Compacted { .. } => panic!("unexpected compact notice"),
    }

    // fake-pi 的 slow-ack 会延迟 1200ms 才返回 prompt response；旧实现直接在 UI 线程 send 会阻塞
    // 约 1.2 秒。这里 submit（相当于 GPUI 回车/点击回调）必须只做入队并立即返回。
    let enqueue_started = Instant::now();
    worker.submit(ChatCommand::Send { text: "slow-ack".to_owned() }).expect("enqueue send");
    let enqueue_elapsed = enqueue_started.elapsed();
    assert!(
        enqueue_elapsed < Duration::from_millis(250),
        "submit 必须在 UI 线程立即返回（实际 {enqueue_elapsed:?}）"
    );

    // 阻塞的 prompt-ack 等待在 worker 中完成；事件随后回填。
    let wait_started = Instant::now();
    let mut completed = None;
    while wait_started.elapsed() < Duration::from_secs(6) {
        match worker.recv_event_timeout(Duration::from_millis(200)) {
            Ok(event) => {
                if let just_session::SessionEventKind::TurnChanged { turn } = event.kind {
                    if turn.turn_id == 1 && turn.outcome == TurnOutcome::Completed {
                        completed = Some(turn);
                        break;
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let completed = completed.expect("worker turn should complete");
    assert_eq!(completed.assistant_text, "回复：slow-ack");
    let total_wait = wait_started.elapsed();
    assert!(
        total_wait >= Duration::from_millis(900),
        "fake pi 的延迟 prompt-ack 应确实由 worker 等待（实际 {total_wait:?}）"
    );
    assert!(enqueue_elapsed < total_wait, "UI 入队时间应远小于后台等待时间");

    // 失败命令不会在 UI 线程执行，也不会阻塞；错误经通知回填。
    let enqueue_started = Instant::now();
    worker
        .submit(ChatCommand::SetModel { model_ref: Some("missing-model".to_owned()) })
        .expect("enqueue set model");
    assert!(enqueue_started.elapsed() < Duration::from_millis(100));
    match worker.recv_notice_timeout(Duration::from_secs(5)).expect("error notice") {
        ChatWorkerNotice::Error { message } => {
            assert!(message.contains("切换模型失败"), "unexpected error: {message}");
        }
        ChatWorkerNotice::State { .. } => panic!("missing model must not produce a new state"),
        ChatWorkerNotice::Compacted { .. } => panic!("missing model must not produce compact notice"),
    }

    // 视图可先用 loading 模型渲染，不读取会话存储。
    let loading = just_chat_ui::model::ChatUiModel::loading("conv-loading");
    assert_eq!(loading.conversation_id, "conv-loading");
    assert!(loading.entries.is_empty());
    assert_eq!(loading.composer_mode(), ComposerMode::Normal);

    drop(worker);
    orchestrator.close_all().expect("close all");
}

#[test]
fn worker_compact_reports_success_and_readable_failure() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let workspace_path = temp.path().join("workspace");
    fs::create_dir_all(&workspace_path).expect("workspace");
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
    let settings = SettingsService::new(store.clone());
    let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_path.to_string_lossy().as_ref(), "压缩测试", true)
        .expect("workspace");
    let conversation =
        orchestrator.create_conversation(Some(&workspace.id), "压缩测试").expect("conversation");
    let report =
        orchestrator.send_and_wait(&conversation.id, "请回答普通问题", Duration::from_secs(8)).expect("turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);

    let worker = ChatWorker::spawn(orchestrator.clone(), conversation.id.clone());
    match worker.recv_notice_timeout(Duration::from_secs(5)).expect("initial state") {
        ChatWorkerNotice::State { snapshot, .. } => assert!(!snapshot.entries.is_empty()),
        other => panic!("unexpected initial notice: {other:?}"),
    }
    worker.submit(ChatCommand::Compact { instructions: None }).expect("enqueue compact");
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut compacted = None;
    while Instant::now() < deadline && compacted.is_none() {
        match worker.recv_notice_timeout(Duration::from_millis(200)) {
            Ok(ChatWorkerNotice::Compacted { message }) => compacted = Some(message),
            Ok(ChatWorkerNotice::State { .. }) => {}
            Ok(ChatWorkerNotice::Error { message }) => panic!("compact failed unexpectedly: {message}"),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert_eq!(compacted.as_deref(), Some("已压缩上下文"));

    worker
        .submit(ChatCommand::Compact { instructions: Some("already-compacted".to_owned()) })
        .expect("enqueue second compact");
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut error = None;
    while Instant::now() < deadline && error.is_none() {
        match worker.recv_notice_timeout(Duration::from_millis(200)) {
            Ok(ChatWorkerNotice::Error { message }) => error = Some(message),
            Ok(ChatWorkerNotice::State { .. }) => {}
            Ok(ChatWorkerNotice::Compacted { .. }) => panic!("second compact must not succeed"),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let error = error.expect("second compact error");
    assert!(error.starts_with("压缩失败："), "unexpected error: {error}");
    assert!(error.contains("上下文已是最新，无需重复压缩"), "unexpected error: {error}");

    drop(worker);
    orchestrator.close_all().expect("close all");
}
