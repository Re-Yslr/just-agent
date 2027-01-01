//! 工单 03 会话层集成测试：/compact、create_subagent_conversation、子代理自动拒绝审批（fake pi）。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use just_contracts::{ConversationOrigin, PermissionPreset, ThinkingLevel};
use just_pi::PiConfig;
use just_session::{
    PiSupervisor, SessionOrchestrator, SubagentPermissionDecision, SubagentPermissionGate, TranscriptEntry,
    TurnOutcome,
};
use just_settings::SettingsService;
use just_store::SqliteStore;
use serde_json::Value;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(8);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

struct Harness {
    temp: TempDir,
    orchestrator: SessionOrchestrator,
    workspace_id: String,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let workspace_path = temp.path().join("workspace");
        fs::create_dir_all(&workspace_path).unwrap();
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_path.to_string_lossy().as_ref(), "测试工作区", true)
            .unwrap();
        Self { temp, orchestrator, workspace_id: workspace.id }
    }

    fn main_conversation(&self) -> String {
        self.orchestrator.create_conversation(Some(&self.workspace_id), "主会话").unwrap().id
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.orchestrator.close_all();
        let _ = &self.temp;
    }
}

fn wait_until<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "等待条件超时");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn has_notice(orchestrator: &SessionOrchestrator, conversation_id: &str, needle: &str) -> bool {
    orchestrator.snapshot(conversation_id).unwrap().entries.iter().any(|entry| match entry {
        TranscriptEntry::Notice { text, .. } => text.contains(needle),
        TranscriptEntry::Assistant { text, .. } => text.contains(needle),
        TranscriptEntry::User { text, .. } => text.contains(needle),
        _ => false,
    })
}

struct AllowWrite;

impl SubagentPermissionGate for AllowWrite {
    fn decide(
        &self,
        _conversation_id: &str,
        _tool_name: &str,
        _path: Option<&str>,
        _command: Option<&str>,
    ) -> SubagentPermissionDecision {
        SubagentPermissionDecision::Allow
    }
}

#[test]
fn compact_reports_chinese_errors_and_succeeds_with_instructions() {
    let harness = Harness::new();
    let conv = harness.main_conversation();

    let empty = harness.orchestrator.compact(&conv, None).unwrap_err();
    assert_eq!(empty.code(), "invalid_input");
    assert!(empty.message().contains("没有可压缩的内容"), "{empty}");

    let report = harness.orchestrator.send_and_wait(&conv, "请回答普通问题", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    harness.orchestrator.compact(&conv, Some("保留关键决定")).expect("compact success");

    let session_path = harness.orchestrator.get_conversation(&conv).unwrap().session_path.unwrap();
    let log = format!("{session_path}.commands.jsonl");
    let commands = fs::read_to_string(&log).unwrap();
    let compact_cmd: Value = commands
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rev()
        .find(|value| value.get("type").and_then(Value::as_str) == Some("compact"))
        .expect("compact command recorded");
    assert_eq!(compact_cmd.get("customInstructions").and_then(Value::as_str), Some("保留关键决定"));
    wait_until(|| has_notice(&harness.orchestrator, &conv, "pi 上下文压缩完成").then_some(()));

    let already = harness.orchestrator.compact(&conv, Some("already-compacted")).unwrap_err();
    assert!(already.message().contains("上下文已是最新，无需重复压缩"), "{already}");
    let generic = harness.orchestrator.compact(&conv, Some("compact-fail")).unwrap_err();
    assert!(generic.message().contains("无法压缩上下文"), "{generic}");
}

#[test]
fn compact_is_rejected_while_a_turn_is_running() {
    let harness = Harness::new();
    let conv = harness.main_conversation();
    harness.orchestrator.send(&conv, "slow").expect("start slow turn");
    let refused = harness.orchestrator.compact(&conv, None).unwrap_err();
    assert_eq!(refused.code(), "conflict");
    assert_eq!(refused.message(), "会话正在运行，稍后再试");
    let _ = harness.orchestrator.stop(&conv);
    let _ = harness.orchestrator.close_conversation(&conv);
}

#[test]
fn create_subagent_conversation_writes_metadata_without_sidebar_or_map_events() {
    let harness = Harness::new();
    let root = harness.main_conversation();
    let events = harness.orchestrator.subscribe();
    let child = harness
        .orchestrator
        .create_subagent_conversation(
            &root,
            "explorer",
            "研究现有实现",
            1,
            None,
            Some("high"),
            None,
            PermissionPreset::WorkspaceWrite,
        )
        .unwrap();
    assert_eq!(child.origin, ConversationOrigin::Subagent);
    assert_eq!(child.title, "研究现有实现");
    assert_eq!(child.thinking.as_deref(), Some("high"));
    assert_eq!(child.permission, PermissionPreset::WorkspaceWrite);
    assert!(child.session_path.as_deref().is_some_and(|path| path.ends_with(".jsonl")));
    let record = harness.orchestrator.store().get_subagent(&child.id).unwrap();
    assert_eq!(record.parent_conversation_id, root);
    assert_eq!(record.root_conversation_id, root);
    assert_eq!(record.name, "explorer");
    assert_eq!(record.depth, 1);
    assert_eq!(record.description, "研究现有实现");
    let main = harness.orchestrator.list_conversations(None).unwrap();
    assert_eq!(main.len(), 1);
    assert_eq!(main[0].id, root);
    assert!(events.try_recv().is_err(), "创建子会话不应发布侧栏/地图会话事件");

    let grandchild = harness
        .orchestrator
        .create_subagent_conversation(
            &child.id,
            "worker",
            "第二层",
            2,
            None,
            None,
            None,
            PermissionPreset::ReadOnly,
        )
        .unwrap();
    assert_eq!(harness.orchestrator.store().get_subagent(&grandchild.id).unwrap().depth, 2);
    let wrong_depth = harness
        .orchestrator
        .create_subagent_conversation(
            &root,
            "wrong",
            "错误深度",
            2,
            None,
            None,
            None,
            PermissionPreset::FullAccess,
        )
        .unwrap_err();
    assert_eq!(wrong_depth.code(), "invalid_input");
    let side = harness
        .orchestrator
        .store()
        .new_conversation(
            Some(&harness.workspace_id),
            "侧边",
            ConversationOrigin::Side { origin_conversation_id: root.clone(), after_entry_id: None },
        )
        .unwrap();
    let side_err = harness
        .orchestrator
        .create_subagent_conversation(
            &side.id,
            "bad",
            "不允许",
            1,
            None,
            None,
            None,
            PermissionPreset::FullAccess,
        )
        .unwrap_err();
    assert_eq!(side_err.code(), "invalid_input");
    let _ = ThinkingLevel::High;
}

#[test]
fn subagent_permission_requests_are_auto_denied_without_parent_ui() {
    let harness = Harness::new();
    let root = harness.main_conversation();
    let child = harness
        .orchestrator
        .create_subagent_conversation(
            &root,
            "runner",
            "执行命令测试",
            1,
            None,
            None,
            None,
            PermissionPreset::ReadOnly,
        )
        .unwrap();
    let report = harness.orchestrator.send_and_wait(&child.id, "approval-bash", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let snapshot = harness.orchestrator.snapshot(&child.id).unwrap();
    assert!(snapshot.pending_interactions.is_empty(), "子代理不应留下待交互审批");
    assert!(snapshot.entries.iter().any(|entry| matches!(entry, TranscriptEntry::Notice { text, .. } if text.contains("子代理无法请求审批，已自动拒绝工具调用 bash"))));
    assert!(has_notice(&harness.orchestrator, &child.id, "操作已被拒绝"));
}

#[test]
fn subagent_permission_gate_can_allow_before_fallback_denial() {
    let harness = Harness::new();
    let root = harness.main_conversation();
    let child = harness
        .orchestrator
        .create_subagent_conversation(
            &root,
            "runner",
            "执行命令测试",
            1,
            None,
            None,
            None,
            PermissionPreset::ReadOnly,
        )
        .unwrap();
    harness.orchestrator.set_subagent_permission_gate(Some(Arc::new(AllowWrite)));
    let report = harness.orchestrator.send_and_wait(&child.id, "approval-bash", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成"), "{}", report.assistant_text);
    assert!(harness.orchestrator.snapshot(&child.id).unwrap().pending_interactions.is_empty());
}
