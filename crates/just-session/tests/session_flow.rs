//! JA-10 fake pi 驱动的会话纵切集成测试（不访问网络、不调用真实模型）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use just_contracts::{ConversationStatus, PermissionPreset, PromptPreset, ThinkingLevel};
use just_pi::PiConfig;
use just_session::{
    EntryStatus, PiSupervisor, SessionEvent, SessionEventKind, SessionOrchestrator, SessionSnapshot,
    StopStatus, ToolStatus, TranscriptEntry, TurnOutcome,
};
use just_settings::SettingsService;
use just_store::SqliteStore;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(8);

pub fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

pub struct Harness {
    pub temp: TempDir,
    pub data_dir: PathBuf,
    pub orchestrator: SessionOrchestrator,
    pub workspace_id: String,
}

#[allow(clippy::new_without_default)]
impl Harness {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let workspace_path = temp.path().join("workspace");
        fs::create_dir_all(&workspace_path).expect("workspace dir");
        let orchestrator = Self::open_orchestrator(&data_dir);
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_path.to_string_lossy().as_ref(), "测试工作区", true)
            .expect("workspace");
        Self { temp, data_dir, orchestrator, workspace_id: workspace.id }
    }

    pub fn open_orchestrator(data_dir: &Path) -> SessionOrchestrator {
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        SessionOrchestrator::new(store, settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2))
    }

    pub fn new_conversation(&self) -> String {
        self.orchestrator
            .create_conversation(Some(&self.workspace_id), "测试对话")
            .expect("create conversation")
            .id
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.orchestrator.close_all();
    }
}

pub fn wait_until<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("等待条件超时（{} ms）", timeout.as_millis());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn snapshot(orch: &SessionOrchestrator, conv: &str) -> SessionSnapshot {
    orch.snapshot(conv).expect("snapshot")
}

fn find_entry<'a>(entries: &'a [TranscriptEntry], needle: &str) -> Option<&'a TranscriptEntry> {
    entries.iter().find(|entry| match entry {
        TranscriptEntry::Assistant { text, .. } | TranscriptEntry::Thinking { text, .. } => {
            text.contains(needle)
        }
        TranscriptEntry::ToolCall { summary, .. } => summary.contains(needle),
        TranscriptEntry::Notice { text, .. } => text.contains(needle),
        TranscriptEntry::User { text, .. } => text.contains(needle),
    })
}

fn drain(receiver: &std::sync::mpsc::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        out.push(event);
    }
    out
}

#[test]
fn vertical_slice_stream_reopen_history_and_continue() {
    let harness = Harness::new();
    let sub_a = harness.orchestrator.subscribe();
    let sub_b = harness.orchestrator.subscribe();
    let conv = harness.new_conversation();
    let meta = harness.orchestrator.get_conversation(&conv).expect("meta");
    assert_eq!(meta.permission, PermissionPreset::FullAccess);
    assert!(meta.session_path.as_deref().is_some_and(|path| path.ends_with(".jsonl")));

    let initial = harness.orchestrator.open_conversation(&conv).expect("open");
    assert!(initial.entries.is_empty());
    assert!(!initial.process_running);
    assert_eq!(initial.status, ConversationStatus::Idle);

    let report = harness.orchestrator.send_and_wait(&conv, "stream", WAIT).expect("stream turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.outcome.is_success());
    assert!(report.assistant_text.contains("你好，世界。我是 Just Agent。"));
    assert!(report.pending_interactions.is_empty());
    assert!(report.error.is_none());

    let snap = snapshot(&harness.orchestrator, &conv);
    assert_eq!(snap.status, ConversationStatus::Idle);
    assert!(snap.process_running);
    let thinking = find_entry(&snap.entries, "答案很简单").expect("thinking entry");
    match thinking {
        TranscriptEntry::Thinking { text, status, .. } => {
            assert_eq!(text, "先想一想：答案很简单。");
            assert_eq!(*status, EntryStatus::Complete);
        }
        other => panic!("unexpected entry: {other:?}"),
    }
    let assistant = find_entry(&snap.entries, "你好，世界。我是 Just Agent。").expect("assistant");
    assert!(matches!(assistant, TranscriptEntry::Assistant { status: EntryStatus::Complete, .. }));

    let events_a = drain(&sub_a);
    let events_b = drain(&sub_b);
    assert!(!events_a.is_empty());
    assert_eq!(events_a.len(), events_b.len());
    assert!(events_a.iter().all(|event| event.conversation_id == conv));
    assert!(events_a.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::EntryUpserted {
            entry: TranscriptEntry::Assistant { text, status: EntryStatus::Streaming, .. },
        } if text.contains("你好")
    )));
    assert!(events_a.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::TurnChanged { turn } if turn.outcome == TurnOutcome::Completed
    )));
    let seqs: Vec<u64> = events_a.iter().map(|event| event.seq).collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
    let replay = harness.orchestrator.events_since(&conv, 0).expect("replay");
    assert_eq!(replay.len(), events_a.len());
    let last_seq = replay.last().expect("last").seq;
    assert!(harness.orchestrator.events_since(&conv, last_seq).expect("since").is_empty());

    harness.orchestrator.close_conversation(&conv).expect("close");
    let reopened = harness.orchestrator.open_conversation(&conv).expect("reopen");
    assert_eq!(reopened.entries.len(), snap.entries.len());
    assert!(!reopened.process_running);
    assert!(reopened.last_turn.as_ref().is_some_and(|turn| turn.outcome == TurnOutcome::Completed));
    let report2 = harness.orchestrator.send_and_wait(&conv, "继续", WAIT).expect("continue");
    assert_eq!(report2.outcome, TurnOutcome::Completed);
    assert_eq!(report2.assistant_text, "回复：继续");
    let messages = harness.orchestrator.messages(&conv).expect("messages");
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0].text, "stream");
    assert_eq!(messages[2].text, "继续");

    let session_path = meta.session_path.clone().expect("session path");
    let fake_jsonl = fs::read_to_string(&session_path).expect("fake session file");
    assert!(fake_jsonl.contains("stream"));
    harness.orchestrator.close_all().expect("close all");
    let restarted = Harness::open_orchestrator(&harness.data_dir);
    let restored = restarted.open_conversation(&conv).expect("restored");
    assert_eq!(restored.entries.len(), reopened.entries.len() + 2);
    assert_eq!(restored.conversation.permission, PermissionPreset::FullAccess);
    assert_eq!(restored.conversation.session_path.as_deref(), Some(session_path.as_str()));
    let report3 = restarted.send_and_wait(&conv, "重启后继续", WAIT).expect("restart continue");
    assert_eq!(report3.outcome, TurnOutcome::Completed);
    assert!(report3.assistant_text.contains("重启后继续"));
    let restored_messages = restarted.messages(&conv).expect("messages after restart");
    assert!(restored_messages.iter().any(|message| message.text == "重启后继续"));
    restarted.close_all().expect("close restarted");
}

#[test]
fn streaming_thinking_tool_cards_and_only_settled_is_terminal() {
    let harness = Harness::new();
    let conv = harness.new_conversation();

    let report = harness.orchestrator.send_and_wait(&conv, "tool", WAIT).expect("tool turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("我来运行工具。"));
    assert!(report.assistant_text.contains("完成：hi"));
    let snap = snapshot(&harness.orchestrator, &conv);
    let tool = snap
        .entries
        .iter()
        .find_map(|entry| match entry {
            TranscriptEntry::ToolCall {
                name,
                summary,
                status,
                result_text,
                error,
                duration_ms,
                arguments,
                ..
            } => Some((name, summary, status, result_text, error, duration_ms, arguments)),
            _ => None,
        })
        .expect("tool card");
    assert_eq!(tool.0, "bash");
    assert_eq!(tool.1, "echo hi");
    assert_eq!(*tool.2, ToolStatus::Succeeded);
    assert!(tool.3.as_deref().is_some_and(|text| text.contains("hi")));
    assert!(tool.4.is_none());
    assert_eq!(*tool.5, Some(24));
    assert_eq!(tool.6["command"], "echo hi");
    let thinking = find_entry(&snap.entries, "需要执行 echo hi").expect("thinking");
    assert!(matches!(thinking, TranscriptEntry::Thinking { status: EntryStatus::Complete, .. }));
    let replay = harness.orchestrator.events_since(&conv, 0).expect("events");
    assert!(replay.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::EntryUpserted {
            entry: TranscriptEntry::ToolCall { status: ToolStatus::Running, .. },
        }
    )));
    assert!(replay.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::EntryUpserted {
            entry: TranscriptEntry::ToolCall { status: ToolStatus::Succeeded, .. },
        }
    )));

    let turn_id = harness.orchestrator.send(&conv, "retry").expect("send retry");
    let mid = wait_until(WAIT, || {
        let snap = snapshot(&harness.orchestrator, &conv);
        let noticed = snap.entries.iter().any(|entry| {
            matches!(
                entry,
                TranscriptEntry::Notice { text, .. } if text.contains("自动重试")
            )
        });
        noticed.then_some(snap)
    });
    let mid_turn = mid.last_turn.as_ref().expect("mid turn");
    assert_eq!(mid_turn.turn_id, turn_id);
    assert_eq!(mid_turn.outcome, TurnOutcome::Running, "agent_end 不能提前成为终态");
    assert_eq!(mid.status, ConversationStatus::Running);
    let final_report = harness.orchestrator.wait_turn(&conv, turn_id, WAIT).expect("wait retry");
    assert_eq!(final_report.outcome, TurnOutcome::Completed);
    assert!(final_report.assistant_text.contains("重试后恢复"));
    let final_snap = snapshot(&harness.orchestrator, &conv);
    assert!(final_snap.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice { text, .. } if text.contains("压缩上下文")
    )));
    let events = harness.orchestrator.events_since(&conv, 0).expect("events");
    let completed_events = events
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                SessionEventKind::TurnChanged { turn }
                    if turn.turn_id == turn_id && turn.outcome == TurnOutcome::Completed
            )
        })
        .count();
    assert_eq!(completed_events, 1);
}

#[test]
fn concurrent_sessions_are_isolated_and_use_separate_pi_processes() {
    let harness = Harness::new();
    let conv_a = harness.new_conversation();
    let conv_b = harness.new_conversation();
    let path_a = harness.orchestrator.get_conversation(&conv_a).unwrap().session_path.unwrap();
    let path_b = harness.orchestrator.get_conversation(&conv_b).unwrap().session_path.unwrap();
    assert_ne!(path_a, path_b);

    let orch_a = harness.orchestrator.clone();
    let orch_b = harness.orchestrator.clone();
    let conv_a_for_thread = conv_a.clone();
    let conv_b_for_thread = conv_b.clone();
    let handle_a =
        std::thread::spawn(move || orch_a.send_and_wait(&conv_a_for_thread, "delay:180:甲会话", WAIT));
    let handle_b =
        std::thread::spawn(move || orch_b.send_and_wait(&conv_b_for_thread, "delay:80:乙会话", WAIT));
    let report_a = handle_a.join().expect("thread a").expect("report a");
    let report_b = handle_b.join().expect("thread b").expect("report b");
    assert_eq!(report_a.outcome, TurnOutcome::Completed);
    assert_eq!(report_b.outcome, TurnOutcome::Completed);
    assert_eq!(report_a.assistant_text, "处理中：甲会话");
    assert_eq!(report_b.assistant_text, "处理中：乙会话");
    assert_eq!(report_a.conversation_id, conv_a);
    assert_eq!(report_b.conversation_id, conv_b);

    let snap_a = snapshot(&harness.orchestrator, &conv_a);
    let snap_b = snapshot(&harness.orchestrator, &conv_b);
    assert!(!snap_a.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Assistant { text, .. } if text.contains("乙会话")
    )));
    assert!(!snap_b.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Assistant { text, .. } if text.contains("甲会话")
    )));
    let argv_a: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(format!("{path_a}.argv.json")).expect("argv a")).unwrap();
    let argv_b: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(format!("{path_b}.argv.json")).expect("argv b")).unwrap();
    assert_ne!(argv_a["pid"], argv_b["pid"]);
    let content_a = fs::read_to_string(&path_a).expect("session a");
    let content_b = fs::read_to_string(&path_b).expect("session b");
    assert!(content_a.contains("甲会话") && !content_a.contains("乙会话"));
    assert!(content_b.contains("乙会话") && !content_b.contains("甲会话"));
}

#[test]
fn stop_abort_crash_and_close_are_distinct() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    assert_eq!(harness.orchestrator.stop(&conv).expect("stop idle"), StopStatus::NoActiveTurn);

    let turn_id = harness.orchestrator.send(&conv, "slow").expect("send slow");
    wait_until(WAIT, || {
        let snap = snapshot(&harness.orchestrator, &conv);
        snap.entries
            .iter()
            .any(|entry| matches!(
                entry,
                TranscriptEntry::Assistant { text, status: EntryStatus::Streaming, .. } if !text.is_empty()
            ))
            .then_some(())
    });
    let receipt = harness.orchestrator.stop(&conv).expect("stop");
    assert_eq!(receipt, StopStatus::Requested { turn_id });
    let report = harness.orchestrator.wait_turn(&conv, turn_id, WAIT).expect("wait stopped");
    assert_eq!(report.outcome, TurnOutcome::Aborted);
    assert!(report.outcome.is_terminal());
    assert!(!report.outcome.is_success());
    assert!(report.assistant_text.contains("片段"));
    assert!(report.error.is_none());
    let snap = snapshot(&harness.orchestrator, &conv);
    assert_eq!(snap.status, ConversationStatus::Idle);
    assert!(snap
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::Assistant { status: EntryStatus::Cancelled, .. })));
    let events = harness.orchestrator.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::StatusChanged { status: ConversationStatus::Stopping }
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::ProcessExited { interrupted_turn: Some(_), .. }
    )));
    assert_eq!(harness.orchestrator.stop(&conv).expect("stop again"), StopStatus::NoActiveTurn);

    let crash_turn = harness.orchestrator.send(&conv, "crash").expect("send crash");
    let crash_report = harness.orchestrator.wait_turn(&conv, crash_turn, WAIT).expect("wait crash");
    assert_eq!(crash_report.outcome, TurnOutcome::Interrupted);
    assert!(!crash_report.outcome.is_success());
    assert!(crash_report.error.as_deref().is_some_and(|text| text.contains("退出") && text.contains("7")));
    let crash_snap = snapshot(&harness.orchestrator, &conv);
    assert_eq!(crash_snap.status, ConversationStatus::Error);
    assert!(!crash_snap.process_running);
    assert!(crash_snap
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::Assistant { status: EntryStatus::Interrupted, .. })));
    let events = harness.orchestrator.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::ProcessExited { success: false, interrupted_turn: Some(id), .. } if *id == crash_turn
    )));
    let recovered = harness.orchestrator.send_and_wait(&conv, "恢复后继续", WAIT).expect("recover");
    assert_eq!(recovered.outcome, TurnOutcome::Completed);
    assert_eq!(recovered.assistant_text, "回复：恢复后继续");

    let closing_turn = harness.orchestrator.send(&conv, "slow").expect("send closing");
    wait_until(WAIT, || {
        let snap = snapshot(&harness.orchestrator, &conv);
        let current = snap.last_turn.as_ref().is_some_and(|turn| turn.turn_id == closing_turn);
        let streaming = snap.entries.iter().any(|entry| {
            matches!(
                entry,
                TranscriptEntry::Assistant { text, status: EntryStatus::Streaming, .. } if !text.is_empty()
            )
        });
        (current && streaming).then_some(())
    });
    harness.orchestrator.close_conversation(&conv).expect("close active");
    let after_close = snapshot(&harness.orchestrator, &conv);
    assert!(!after_close.process_running);
    assert_eq!(after_close.last_turn.as_ref().unwrap().outcome, TurnOutcome::Interrupted);
    assert!(after_close
        .last_turn
        .as_ref()
        .unwrap()
        .error
        .as_deref()
        .is_some_and(|text| text.contains("关闭")));
    assert!(after_close
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::Assistant { status: EntryStatus::Interrupted, .. })));
    let continued =
        harness.orchestrator.send_and_wait(&conv, "关闭后继续", WAIT).expect("continue after close");
    assert_eq!(continued.outcome, TurnOutcome::Completed);
}

#[test]
fn no_provider_or_api_key_is_safe_and_failed_prompt_rolls_back() {
    let harness = Harness::new();
    let options_before = harness.orchestrator.session_options("placeholder").ok();
    assert!(options_before.is_none());
    let conv = harness.new_conversation();
    let options = harness.orchestrator.session_options(&conv).expect("options");
    assert!(options.models.is_empty());
    assert_eq!(options.selected_model, None);
    assert_eq!(options.resolved_prompt_preset_id, just_contracts::PI_DEFAULT_PROMPT_PRESET_ID);
    assert_eq!(options.default_permission, PermissionPreset::FullAccess);
    assert!(options
        .prompt_presets
        .iter()
        .any(|preset: &PromptPreset| preset.id == just_contracts::PI_DEFAULT_PROMPT_PRESET_ID));

    let err =
        harness.orchestrator.send_and_wait(&conv, "failprompt", WAIT).expect_err("failprompt must fail");
    assert!(err.to_string().contains("没有可用模型"), "unexpected error: {err}");
    let failed = snapshot(&harness.orchestrator, &conv);
    assert!(failed.entries.is_empty(), "发送失败应回滚用户气泡: {:?}", failed.entries);
    let last = failed.last_turn.as_ref().expect("failed turn report");
    assert_eq!(last.outcome, TurnOutcome::Failed);
    assert!(last.error.as_deref().is_some_and(|text| text.contains("没有可用模型")));
    assert_eq!(failed.status, ConversationStatus::Error);
    assert!(failed.pending_interactions.is_empty());

    let ok = harness.orchestrator.send_and_wait(&conv, "无 key 也能继续", WAIT).expect("later turn");
    assert_eq!(ok.outcome, TurnOutcome::Completed);
    assert_eq!(ok.assistant_text, "回复：无 key 也能继续");
    let messages = harness.orchestrator.messages(&conv).expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text, "无 key 也能继续");
    let _ = ThinkingLevel::ALL.len();
}
