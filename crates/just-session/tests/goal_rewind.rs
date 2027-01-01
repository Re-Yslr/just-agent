//! JA-30 集成测试：Goal 目标引擎（创建/编辑/暂停/恢复/完成/清空、自动续跑、上限、失败/等待/停止、
//! 重启恢复、隔离）与 Rewind 对话回退（真实 pi fork 上下文撤回、append-only 遮蔽、运行中中断、
//! 文件检查点预览/恢复/路径安全/100 上限）。全部使用 fake pi + 临时库 + 临时工作区，无外网。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use just_contracts::{
    ConversationOrigin, ConversationStatus, GoalActivation, GoalOperation, GoalPhase, GoalView,
    RewindFileAction, RewindGhostRound, RewindMode,
};
use just_pi::{InteractionResponse, PiConfig};
use just_session::{
    EntryStatus, GoalHistoryEntry, PiSupervisor, RewindHistory, RewindState, SessionEvent, SessionEventKind,
    SessionOrchestrator, StopStatus, TranscriptEntry, TurnOutcome,
};
use just_settings::SettingsService;
use just_store::{FileCheckpointEntry, SqliteStore};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(15);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

struct Harness {
    temp: TempDir,
    data_dir: PathBuf,
    orchestrator: SessionOrchestrator,
    workspace_id: String,
    workspace_path: PathBuf,
}

impl Harness {
    fn new() -> Self {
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
        Self { temp, data_dir, orchestrator, workspace_id: workspace.id, workspace_path }
    }

    fn open_orchestrator(data_dir: &Path) -> SessionOrchestrator {
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        SessionOrchestrator::new(store, settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2))
    }

    fn new_conversation(&self) -> String {
        self.orchestrator
            .create_conversation(Some(&self.workspace_id), "测试对话")
            .expect("create conversation")
            .id
    }

    fn new_conversation_no_workspace(&self) -> String {
        self.orchestrator.create_conversation(None, "无工作区对话").expect("create conversation").id
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.orchestrator.close_all();
    }
}

fn wait_until<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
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

fn wait_goal(
    orchestrator: &SessionOrchestrator,
    conversation_id: &str,
    mut predicate: impl FnMut(&GoalView) -> bool,
) -> GoalView {
    wait_until(WAIT, || {
        let goal = orchestrator.goal(conversation_id).ok().flatten()?;
        predicate(&goal).then_some(goal)
    })
}

fn user_entries(entries: &[TranscriptEntry]) -> Vec<(String, String)> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            TranscriptEntry::User { id, text, .. } => Some((id.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

fn drain(receiver: &std::sync::mpsc::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        out.push(event);
    }
    out
}

fn goal_ops(history: &[GoalHistoryEntry]) -> Vec<GoalOperation> {
    history.iter().map(|entry| entry.operation).collect()
}

// ---------------------------------------------------------------------------
// Goal：CRUD / 状态机 / CAS / 审计 / 持久化
// ---------------------------------------------------------------------------

#[test]
fn goal_crud_state_machine_cas_and_events() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    // 归档会话不驱动自动续跑，便于精确验证状态机（归档也会停用已 armed 的目标）。
    orchestrator.set_conversation_archived(&conv, true).unwrap();
    let sub = orchestrator.subscribe();
    assert!(orchestrator.goal(&conv).unwrap().is_none());
    assert!(orchestrator.snapshot(&conv).unwrap().goal.is_none());
    assert!(orchestrator.goal_history(&conv).unwrap().is_empty());

    let created = orchestrator.create_goal(&conv, "  完成迁移  ", None).unwrap();
    assert_eq!(created.goal.objective, "完成迁移");
    assert_eq!(created.goal.phase, GoalPhase::Active);
    assert_eq!(created.goal.revision, 1);
    assert_eq!(created.goal.rounds_started, 0);
    assert_eq!(created.goal.max_rounds, 32);
    assert_eq!(created.remaining_rounds, 32);
    assert_eq!(created.rounds_label(), "0/32");
    assert_eq!(created.activation, GoalActivation::Armed);
    assert!(created.is_drivable());
    assert_eq!(
        orchestrator.snapshot(&conv).unwrap().goal.as_ref().map(|view| view.goal.id.clone()),
        Some(created.goal.id.clone())
    );

    let duplicate = orchestrator.create_goal(&conv, "第二个目标", None).unwrap_err();
    assert_eq!(duplicate.code(), "conflict");
    assert!(duplicate.message().contains("GOAL_ALREADY_EXISTS"));

    let stale = orchestrator.edit_goal(&conv, 99, Some("x"), None).unwrap_err();
    assert_eq!(stale.code(), "conflict");
    assert!(stale.message().contains("GOAL_STALE_REVISION"));
    assert!(orchestrator
        .edit_goal(&conv, 1, None, None)
        .unwrap_err()
        .message()
        .contains("GOAL_INVALID_EDIT"));
    assert!(orchestrator
        .edit_goal(&conv, 1, Some("x"), Some(0))
        .unwrap_err()
        .message()
        .contains("GOAL_INVALID_MAX_ROUNDS"));
    assert!(orchestrator.edit_goal(&conv, 1, Some("x"), Some(257)).is_err());
    let edited = orchestrator.edit_goal(&conv, 1, Some("  新目标  "), Some(8)).unwrap();
    assert_eq!(edited.goal.objective, "新目标");
    assert_eq!(edited.goal.max_rounds, 8);
    assert_eq!(edited.goal.revision, 2);
    assert_eq!(edited.goal.phase, GoalPhase::Active);
    assert_eq!(edited.activation, GoalActivation::Armed);
    let edited2 = orchestrator.edit_goal(&conv, 2, None, Some(6)).unwrap();
    assert_eq!(edited2.goal.max_rounds, 6);
    assert_eq!(edited2.goal.revision, 3);

    let paused = orchestrator.pause_goal(&conv, 3).unwrap();
    assert_eq!(paused.goal.phase, GoalPhase::Paused);
    assert_eq!(paused.goal.revision, 4);
    assert_eq!(paused.activation, GoalActivation::Disarmed);
    assert_eq!(paused.goal.stop_reason.as_deref(), Some("user-stopped"));
    assert!(paused.can_resume);
    assert!(orchestrator.pause_goal(&conv, 4).unwrap_err().message().contains("GOAL_INVALID_TRANSITION"));

    let resumed = orchestrator.resume_goal(&conv, 4).unwrap();
    assert_eq!(resumed.goal.phase, GoalPhase::Active);
    assert_eq!(resumed.goal.revision, 5);
    assert_eq!(resumed.activation, GoalActivation::Armed);
    assert!(resumed.goal.stop_reason.is_none());
    assert!(!resumed.can_resume);
    assert!(orchestrator.resume_goal(&conv, 5).unwrap_err().message().contains("GOAL_INVALID_TRANSITION"));

    let completed = orchestrator.complete_goal(&conv, 5).unwrap();
    assert_eq!(completed.goal.phase, GoalPhase::Complete);
    assert_eq!(completed.goal.revision, 6);
    assert_eq!(completed.activation, GoalActivation::Disarmed);
    assert_eq!(completed.goal.stop_reason.as_deref(), Some("user-completed"));
    assert!(orchestrator.complete_goal(&conv, 6).is_err());
    assert!(orchestrator.resume_goal(&conv, 6).is_err());
    assert!(orchestrator.pause_goal(&conv, 6).is_err());
    assert!(orchestrator.block_goal(&conv, 6, "policy", "阻塞").is_err());
    // complete 后仍可 edit（phase 不变）；完成后可直接创建新目标替换。
    let edited_complete = orchestrator.edit_goal(&conv, 6, Some("完成后编辑"), None).unwrap();
    assert_eq!(edited_complete.goal.phase, GoalPhase::Complete);
    assert_eq!(edited_complete.goal.revision, 7);
    let replaced = orchestrator.create_goal(&conv, "替换目标", Some(4)).unwrap();
    assert_ne!(replaced.goal.id, completed.goal.id);
    assert_eq!(replaced.goal.revision, 1);
    assert_eq!(replaced.goal.phase, GoalPhase::Active);
    assert_eq!(replaced.goal.max_rounds, 4);
    assert_eq!(replaced.activation, GoalActivation::Armed);

    let clear_stale = orchestrator.clear_goal(&conv, 99).unwrap_err();
    assert_eq!(clear_stale.code(), "conflict");
    assert!(clear_stale.message().contains("GOAL_STALE_REVISION"));
    orchestrator.clear_goal(&conv, 1).unwrap();
    assert!(orchestrator.goal(&conv).unwrap().is_none());
    let missing = orchestrator.clear_goal(&conv, 1).unwrap_err();
    assert_eq!(missing.code(), "not_found");
    assert!(missing.message().contains("GOAL_NOT_FOUND"));

    let history = orchestrator.goal_history(&conv).unwrap();
    assert_eq!(
        goal_ops(&history),
        vec![
            GoalOperation::Create,
            GoalOperation::Edit,
            GoalOperation::Edit,
            GoalOperation::Pause,
            GoalOperation::Resume,
            GoalOperation::Complete,
            GoalOperation::Edit,
            GoalOperation::Create,
            GoalOperation::Clear,
        ]
    );
    let tombstone = history.last().unwrap();
    assert_eq!(tombstone.operation, GoalOperation::Clear);
    assert_eq!(tombstone.goal_id, replaced.goal.id);
    assert_eq!(tombstone.revision, 2);
    assert!(tombstone.goal.is_none());
    assert_eq!(history[0].revision, 1);
    assert_eq!(history[0].goal.as_ref().unwrap().objective, "完成迁移");

    // 清空后重新创建即可；归档会话仍不会自动发回合。
    let recreated = orchestrator.create_goal(&conv, "清空后再建", Some(2)).unwrap();
    assert_eq!(recreated.goal.revision, 1);
    assert_eq!(recreated.goal.rounds_started, 0);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(orchestrator.snapshot(&conv).unwrap().entries.len(), 0);

    let events = drain(&sub);
    let goal_events: Vec<GoalOperation> = events
        .iter()
        .filter_map(|event| match &event.kind {
            SessionEventKind::GoalChanged { operation, .. } => Some(*operation),
            _ => None,
        })
        .collect();
    assert!(goal_events.contains(&GoalOperation::Create));
    assert!(goal_events.contains(&GoalOperation::Edit));
    assert!(goal_events.contains(&GoalOperation::Pause));
    assert!(goal_events.contains(&GoalOperation::Resume));
    assert!(goal_events.contains(&GoalOperation::Complete));
    assert!(goal_events.contains(&GoalOperation::Clear));
    let clear_event = events
        .iter()
        .find(|event| {
            matches!(&event.kind, SessionEventKind::GoalChanged { operation: GoalOperation::Clear, .. })
        })
        .unwrap();
    assert!(matches!(&clear_event.kind, SessionEventKind::GoalChanged { goal: None, .. }));
}

#[test]
fn goal_persists_across_restart_and_is_disarmed_until_resume() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let data_dir = harness.data_dir.clone();
    let created = harness.orchestrator.create_goal(&conv, "GOAL_ASK 持久目标", Some(4)).unwrap();
    wait_until(WAIT, || {
        let goal = harness.orchestrator.goal(&conv).unwrap().unwrap();
        (goal.goal.rounds_started == 1
            && !harness.orchestrator.snapshot(&conv).unwrap().pending_interactions.is_empty())
        .then_some(())
    });
    // 模拟应用退出：关闭所有会话（等待交互的回合被中断，目标回合中止；持久状态保留）。
    drop(harness);

    let orchestrator = Harness::open_orchestrator(&data_dir);
    let loaded = orchestrator.goal(&conv).unwrap().unwrap();
    assert_eq!(loaded.goal.id, created.goal.id);
    assert_eq!(loaded.goal.objective, "GOAL_ASK 持久目标");
    assert_eq!(loaded.goal.rounds_started, 1);
    assert_eq!(loaded.goal.max_rounds, 4);
    assert_eq!(loaded.activation, GoalActivation::Disarmed);
    assert_eq!(orchestrator.snapshot(&conv).unwrap().goal.unwrap().activation, GoalActivation::Disarmed);
    // 重启后不能瞬间自动续跑。
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    assert!(orchestrator.snapshot(&conv).unwrap().pending_interactions.is_empty());
    // 显式 resume 后继续推进并保持原计数。
    let resumed = orchestrator.resume_goal(&conv, loaded.goal.revision).unwrap();
    assert_eq!(resumed.activation, GoalActivation::Armed);
    let next = wait_goal(&orchestrator, &conv, |goal| goal.goal.rounds_started == 2);
    assert_eq!(next.goal.max_rounds, 4);
    assert_eq!(
        orchestrator.goal_history(&conv).unwrap().last().unwrap().goal.as_ref().unwrap().rounds_started,
        2
    );
    let _ = orchestrator.close_all();
}

// ---------------------------------------------------------------------------
// Goal：自动续跑 / 终止检测 / 上限 / 失败 / 等待 / 停止 / 重启上限 / 隔离
// ---------------------------------------------------------------------------

#[test]
fn goal_auto_continues_until_round_limit_then_blocks() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    let sub = orchestrator.subscribe();
    let created = orchestrator.create_goal(&conv, "持续工作直到上限", Some(3)).unwrap();
    assert_eq!(created.goal.max_rounds, 3);
    let blocked = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 3);
    assert_eq!(blocked.goal.revision, 2);
    assert_eq!(blocked.activation, GoalActivation::Disarmed);
    let reason = blocked.goal.blocked_reason.clone().unwrap();
    assert_eq!(reason.code, "round-limit");
    assert!(reason.message.contains("3 轮"), "{}", reason.message);
    assert_eq!(blocked.goal.stop_reason.as_deref(), Some("round-limit"));
    assert!(!blocked.is_drivable());

    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let users = user_entries(&snapshot.entries);
    assert_eq!(users.len(), 3);
    for (index, (_, text)) in users.iter().enumerate() {
        assert!(text.starts_with("<goal_round>"), "{text}");
        assert!(text.contains("持续工作直到上限"));
        assert!(text.contains(&format!("Round: {}/3", index + 1)));
        assert!(text.contains("<goal_status>complete</goal_status>"));
    }
    let last_turn = snapshot.last_turn.clone().unwrap();
    assert_eq!(last_turn.turn_id, 3);
    assert_eq!(last_turn.outcome, TurnOutcome::Completed);
    // 已达到上限：不再产生第 4 轮。
    std::thread::sleep(Duration::from_millis(250));
    let stable = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(stable.entries.len(), snapshot.entries.len());
    assert_eq!(stable.goal.unwrap().goal.rounds_started, 3);

    let history = orchestrator.goal_history(&conv).unwrap();
    assert_eq!(
        goal_ops(&history),
        vec![
            GoalOperation::Create,
            GoalOperation::RoundStarted,
            GoalOperation::RoundStarted,
            GoalOperation::RoundStarted,
            GoalOperation::Block,
        ]
    );
    let events = drain(&sub);
    let ops: Vec<GoalOperation> = events
        .iter()
        .filter_map(|event| match &event.kind {
            SessionEventKind::GoalChanged { operation, .. } => Some(*operation),
            _ => None,
        })
        .collect();
    assert_eq!(ops.iter().filter(|op| **op == GoalOperation::RoundStarted).count(), 3);
    assert!(ops.contains(&GoalOperation::Block));
    let blocked_event = events.iter().find_map(|event| match &event.kind {
        SessionEventKind::GoalChanged { operation: GoalOperation::Block, goal: Some(view) } => {
            Some(view.clone())
        }
        _ => None,
    });
    assert_eq!(blocked_event.unwrap().goal.rounds_started, 3);

    // 阻塞态可由用户显式完成（不会重置/绕过计数）。
    let completed = orchestrator.complete_goal(&conv, blocked.goal.revision).unwrap();
    assert_eq!(completed.goal.phase, GoalPhase::Complete);
    assert_eq!(completed.goal.rounds_started, 3);
}

#[test]
fn goal_model_complete_marker_stops_auto_chain() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_COMPLETE 完成目标", Some(5)).unwrap();
    let complete = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Complete);
    assert_eq!(complete.goal.rounds_started, 1);
    assert_eq!(complete.goal.revision, 2);
    assert_eq!(complete.activation, GoalActivation::Disarmed);
    assert_eq!(complete.goal.stop_reason.as_deref(), Some("model-completed"));
    assert!(complete.goal.blocked_reason.is_none());
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let assistants: Vec<String> = snapshot
        .entries
        .iter()
        .filter_map(|entry| match entry {
            TranscriptEntry::Assistant { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(assistants.len(), 1);
    assert!(assistants[0].lines().last().unwrap().trim() == "<goal_status>complete</goal_status>");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len(), 1);
    assert_eq!(
        goal_ops(&orchestrator.goal_history(&conv).unwrap()),
        vec![GoalOperation::Create, GoalOperation::RoundStarted, GoalOperation::Complete]
    );
}

#[test]
fn goal_model_blocked_marker_requires_three_consecutive_rounds() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_BLOCK_3 受阻目标", Some(6)).unwrap();
    let blocked = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 3);
    assert_eq!(blocked.goal.revision, 2);
    let reason = blocked.goal.blocked_reason.clone().unwrap();
    assert_eq!(reason.code, "model-reported");
    assert_eq!(reason.message, "缺少依赖");
    assert_eq!(blocked.goal.stop_reason.as_deref(), Some("model-blocked"));
    assert_eq!(blocked.activation, GoalActivation::Disarmed);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 3);
    assert_eq!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len(), 3);
    assert_eq!(
        goal_ops(&orchestrator.goal_history(&conv).unwrap()),
        vec![
            GoalOperation::Create,
            GoalOperation::RoundStarted,
            GoalOperation::RoundStarted,
            GoalOperation::RoundStarted,
            GoalOperation::Block,
        ]
    );
}

#[test]
fn goal_start_failure_rolls_back_round_and_blocks_queue_failed() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_FAIL 启动失败", Some(5)).unwrap();
    let blocked = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 0);
    assert_eq!(blocked.goal.revision, 2);
    let reason = blocked.goal.blocked_reason.clone().unwrap();
    assert_eq!(reason.code, "queue-failed");
    assert!(reason.message.contains("目标回合启动失败"), "{}", reason.message);
    assert_eq!(blocked.goal.stop_reason.as_deref(), Some("queue-failed"));
    assert_eq!(blocked.activation, GoalActivation::Disarmed);
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let last_turn = snapshot.last_turn.clone().unwrap();
    assert_eq!(last_turn.outcome, TurnOutcome::Failed);
    assert!(last_turn.error.unwrap().contains("目标回合启动失败"));
    assert!(user_entries(&snapshot.entries).is_empty());
    assert_eq!(
        goal_ops(&orchestrator.goal_history(&conv).unwrap()),
        vec![
            GoalOperation::Create,
            GoalOperation::RoundStarted,
            GoalOperation::RoundRolledBack,
            GoalOperation::Block,
        ]
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 0);
}

#[test]
fn goal_waiting_for_interaction_does_not_auto_continue_until_completed() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_ASK 询问目标", Some(5)).unwrap();
    let waiting = wait_until(WAIT, || {
        let goal = orchestrator.goal(&conv).ok().flatten()?;
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (goal.goal.rounds_started == 1 && !snapshot.pending_interactions.is_empty())
            .then_some((goal, snapshot))
    });
    let (goal, snapshot) = waiting;
    assert_eq!(goal.activation, GoalActivation::Armed);
    assert_eq!(snapshot.status, ConversationStatus::WaitingApproval);
    assert_eq!(snapshot.last_turn.as_ref().unwrap().outcome, TurnOutcome::WaitingForInteraction);
    assert_eq!(snapshot.pending_interactions.len(), 1);
    assert!(!snapshot.pending_interactions[0].is_approval());
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    assert_eq!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len(), 1);

    let interaction_id = snapshot.pending_interactions[0].interaction_id.clone();
    orchestrator
        .respond_interaction(&conv, &interaction_id, InteractionResponse::Value("补充信息".into()))
        .unwrap();
    // 等待解除 → 回合完成 → 自动进入第 2 轮（再次等待交互）。
    let second = wait_until(WAIT, || {
        let goal = orchestrator.goal(&conv).ok().flatten()?;
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (goal.goal.rounds_started == 2 && !snapshot.pending_interactions.is_empty()).then_some(goal)
    });
    assert_eq!(second.activation, GoalActivation::Armed);
    assert_eq!(second.goal.rounds_started, 2);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 2);
}

#[test]
fn goal_user_stop_pauses_goal_round_and_disarms_normal_turn() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    // A：目标回合运行中被用户停止 → 目标暂停、停用续跑、不自动继续。
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_SLOW 慢目标", Some(3)).unwrap();
    wait_until(WAIT, || {
        let goal = orchestrator.goal(&conv).ok().flatten()?;
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (goal.goal.rounds_started == 1 && snapshot.status == ConversationStatus::Running).then_some(())
    });
    let stopped = orchestrator.stop(&conv).unwrap();
    assert!(matches!(stopped, StopStatus::Requested { .. }));
    let paused = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Paused);
    assert_eq!(paused.activation, GoalActivation::Disarmed);
    assert_eq!(paused.goal.rounds_started, 1);
    assert_eq!(paused.goal.stop_reason.as_deref(), Some("user-stopped"));
    std::thread::sleep(Duration::from_millis(300));
    let still = orchestrator.goal(&conv).unwrap().unwrap();
    assert_eq!(still.goal.phase, GoalPhase::Paused);
    assert_eq!(still.goal.rounds_started, 1);
    // 可以显式恢复：继续第 2 轮。
    let resumed = orchestrator.resume_goal(&conv, paused.goal.revision).unwrap();
    assert_eq!(resumed.activation, GoalActivation::Armed);
    wait_goal(orchestrator, &conv, |goal| goal.goal.rounds_started == 2);
    orchestrator.stop(&conv).unwrap();
    let paused2 = wait_goal(orchestrator, &conv, |goal| {
        goal.goal.phase == GoalPhase::Paused && goal.goal.rounds_started == 2
    });
    assert_eq!(paused2.activation, GoalActivation::Disarmed);

    // B：普通用户回合运行中被用户停止 → 只停用续跑（phase 仍 active），恢复后继续并到上限阻塞。
    let conv2 = harness.new_conversation();
    orchestrator.send(&conv2, "slow").unwrap();
    wait_until(WAIT, || {
        (orchestrator.status(&conv2).ok() == Some(ConversationStatus::Running)).then_some(())
    });
    let created = orchestrator.create_goal(&conv2, "普通停止后恢复", Some(2)).unwrap();
    assert_eq!(created.goal.rounds_started, 0);
    assert_eq!(created.activation, GoalActivation::Armed);
    orchestrator.stop(&conv2).unwrap();
    let disarmed = wait_goal(orchestrator, &conv2, |goal| goal.activation == GoalActivation::Disarmed);
    assert_eq!(disarmed.goal.phase, GoalPhase::Active);
    assert_eq!(disarmed.goal.stop_reason.as_deref(), Some("user-stopped"));
    assert_eq!(disarmed.goal.rounds_started, 0);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(orchestrator.goal(&conv2).unwrap().unwrap().goal.rounds_started, 0);
    orchestrator.resume_goal(&conv2, disarmed.goal.revision).unwrap();
    let blocked = wait_goal(orchestrator, &conv2, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 2);
    assert_eq!(blocked.goal.max_rounds, 2);
    assert_eq!(blocked.goal.blocked_reason.unwrap().code, "round-limit");
}

#[test]
fn goal_restart_preserves_counts_and_never_exceeds_limit() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let workspace_path = temp.path().join("workspace");
    fs::create_dir_all(&workspace_path).unwrap();
    let orchestrator = Harness::open_orchestrator(&data_dir);
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_path.to_string_lossy().as_ref(), "重启工作区", true)
        .unwrap();
    let conv = orchestrator.create_conversation(Some(&workspace.id), "重启目标").unwrap().id;
    let created = orchestrator.create_goal(&conv, "GOAL_SLOW 重启计数", Some(3)).unwrap();
    wait_until(WAIT, || {
        let goal = orchestrator.goal(&conv).ok().flatten()?;
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (goal.goal.rounds_started == 1 && snapshot.status == ConversationStatus::Running).then_some(())
    });
    // 关闭会话（进程退出/关停）→ 回合中断；目标保留 active 但停用续跑。
    orchestrator.close_all().unwrap();
    drop(orchestrator);

    let reopened = Harness::open_orchestrator(&data_dir);
    let loaded = reopened.goal(&conv).unwrap().unwrap();
    assert_eq!(loaded.goal.id, created.goal.id);
    assert_eq!(loaded.goal.phase, GoalPhase::Active);
    assert_eq!(loaded.activation, GoalActivation::Disarmed);
    assert_eq!(loaded.goal.rounds_started, 1);
    assert_eq!(loaded.goal.max_rounds, 3);
    assert_eq!(reopened.snapshot(&conv).unwrap().goal.unwrap().activation, GoalActivation::Disarmed);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(reopened.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    // 恢复后继续到上限即阻塞，绝不越过上限（3 轮）。
    let resumed = reopened.resume_goal(&conv, loaded.goal.revision).unwrap();
    assert_eq!(resumed.activation, GoalActivation::Armed);
    let blocked = wait_goal(&reopened, &conv, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 3);
    assert_eq!(blocked.goal.max_rounds, 3);
    assert_eq!(blocked.goal.blocked_reason.unwrap().code, "round-limit");
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(reopened.goal(&conv).unwrap().unwrap().goal.rounds_started, 3);
    let _ = reopened.close_all();
}

#[test]
fn goal_is_not_driven_for_side_subagent_archived_or_paused_conversations() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let main = harness.new_conversation();
    let side = orchestrator
        .store()
        .new_conversation(
            Some(&harness.workspace_id),
            "侧边对话",
            ConversationOrigin::Side { origin_conversation_id: main.clone(), after_entry_id: None },
        )
        .unwrap()
        .id;
    let subagent = orchestrator
        .store()
        .new_conversation(Some(&harness.workspace_id), "子代理对话", ConversationOrigin::Subagent)
        .unwrap()
        .id;
    let side_goal = orchestrator.create_goal(&side, "侧边目标不驱动", Some(2)).unwrap();
    let sub_goal = orchestrator.create_goal(&subagent, "子代理目标不驱动", Some(2)).unwrap();
    assert_eq!(side_goal.activation, GoalActivation::Armed);
    assert_eq!(sub_goal.activation, GoalActivation::Armed);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(orchestrator.goal(&side).unwrap().unwrap().goal.rounds_started, 0);
    assert_eq!(orchestrator.goal(&subagent).unwrap().unwrap().goal.rounds_started, 0);
    assert!(orchestrator.snapshot(&side).unwrap().entries.is_empty());
    assert!(orchestrator.snapshot(&subagent).unwrap().entries.is_empty());
    assert!(orchestrator.snapshot(&main).unwrap().entries.is_empty());

    // 归档会话：运行中的普通回合里创建并 armed 目标 → 归档停用续跑 → 回合完成也不自动继续。
    let conv = harness.new_conversation();
    orchestrator.send(&conv, "slow").unwrap();
    wait_until(WAIT, || (orchestrator.status(&conv).ok() == Some(ConversationStatus::Running)).then_some(()));
    let created = orchestrator.create_goal(&conv, "归档目标", Some(2)).unwrap();
    assert_eq!(created.activation, GoalActivation::Armed);
    let archived = orchestrator.set_conversation_archived(&conv, true).unwrap();
    assert!(archived.archived);
    let disarmed = wait_goal(orchestrator, &conv, |goal| goal.activation == GoalActivation::Disarmed);
    assert_eq!(disarmed.goal.phase, GoalPhase::Active);
    assert_eq!(disarmed.goal.stop_reason.as_deref(), Some("archived"));
    wait_until(WAIT, || (orchestrator.status(&conv).ok() == Some(ConversationStatus::Idle)).then_some(()));
    std::thread::sleep(Duration::from_millis(300));
    let after = orchestrator.goal(&conv).unwrap().unwrap();
    assert_eq!(after.goal.rounds_started, 0);
    let users = user_entries(&orchestrator.snapshot(&conv).unwrap().entries);
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].1, "slow");

    // 暂停的目标不继续（即使 armed 状态保存于其他会话）。
    let conv2 = harness.new_conversation();
    orchestrator.create_goal(&conv2, "GOAL_ASK 暂停不继续", Some(3)).unwrap();
    let goal = wait_goal(orchestrator, &conv2, |goal| goal.goal.rounds_started == 1);
    orchestrator.pause_goal(&conv2, goal.goal.revision).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(orchestrator.goal(&conv2).unwrap().unwrap().goal.rounds_started, 1);
}

// ---------------------------------------------------------------------------
// Rewind：对话回退（真实 pi fork 上下文撤回 / append-only / 目标原文 / 重启 / 重复）
// ---------------------------------------------------------------------------

#[test]
fn rewind_conversation_switches_pi_context_append_only_and_survives_restart() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    let sub = orchestrator.subscribe();
    for text in ["第一问：hello", "第二问：world", "第三问：again"] {
        let report = orchestrator.send_and_wait(&conv, text, WAIT).unwrap();
        assert_eq!(report.outcome, TurnOutcome::Completed);
    }
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let users = user_entries(&snapshot.entries);
    assert_eq!(users.len(), 3);
    let u1 = users[0].0.clone();
    let u2 = users[1].0.clone();
    let u3 = users[2].0.clone();
    let old_path = snapshot.conversation.session_path.clone().unwrap();
    assert!(Path::new(&old_path).exists());

    let preview = orchestrator.rewind_preview(&conv, &u2, RewindMode::Conversation).unwrap();
    assert_eq!(preview.conversation_id, conv);
    assert_eq!(preview.target_user_entry_id, u2);
    assert_eq!(preview.target_round_index, 2);
    assert_eq!(preview.target_text, "第二问：world");
    let expected_hidden: Vec<String> =
        snapshot.entries[2..].iter().map(|entry| entry.id().to_owned()).collect();
    assert_eq!(preview.hidden_entry_ids, expected_hidden);
    assert_eq!(preview.hidden_count, expected_hidden.len() as u32);
    assert_eq!(preview.hidden_turn_ids, vec![2, 3]);
    assert_eq!(preview.last_visible_entry_id.as_deref(), Some(snapshot.entries[1].id()));
    assert!(!preview.is_running);
    assert!(!preview.requires_interrupt);
    assert!(!preview.requires_confirmation);
    assert!(preview.files.reason_zh.as_deref().unwrap().contains("仅回退对话"));
    // 预览无副作用。
    assert_eq!(orchestrator.snapshot(&conv).unwrap(), snapshot);
    // 非用户消息/不存在目标返回结构化错误。
    let assistant_id = snapshot
        .entries
        .iter()
        .find(|entry| matches!(entry, TranscriptEntry::Assistant { turn_id: 1, .. }))
        .unwrap()
        .id()
        .to_owned();
    let not_user = orchestrator.rewind_preview(&conv, &assistant_id, RewindMode::Conversation).unwrap_err();
    assert_eq!(not_user.code(), "invalid_input");
    assert!(not_user.message().contains("不是用户消息"));
    assert_eq!(
        orchestrator.rewind_preview(&conv, "missing-entry", RewindMode::Conversation).unwrap_err().code(),
        "not_found"
    );

    let result = orchestrator.rewind_conversation(&conv, &u2, RewindMode::Conversation).unwrap();
    assert_eq!(result.conversation_id, conv);
    assert_eq!(result.target_user_entry_id, u2);
    assert_eq!(result.target_text, "第二问：world");
    assert_eq!(result.target_round_index, 2);
    assert_eq!(result.target_pi_entry_id.as_deref(), Some("e3"));
    assert_eq!(result.mode, RewindMode::Conversation);
    assert_eq!(result.hidden_entry_ids, expected_hidden);
    assert_eq!(result.hidden_count, expected_hidden.len() as u32);
    assert_eq!(result.interrupted_turn_id, None);
    assert!(!result.files.applied);
    assert!(!result.files.available);
    let new_path = result.session_path_after.clone().unwrap();
    assert_eq!(result.session_path_before.as_deref(), Some(old_path.as_str()));
    assert_ne!(new_path, old_path);
    assert_eq!(
        orchestrator.get_conversation(&conv).unwrap().session_path.as_deref(),
        Some(new_path.as_str())
    );
    // 原 pi 会话文件保留为完整历史归档（append-only，不删改）；新文件只含目标之前的内容。
    let old_text = fs::read_to_string(&old_path).unwrap();
    assert!(old_text.contains("第二问：world") && old_text.contains("第三问：again"));
    let new_text = fs::read_to_string(&new_path).unwrap();
    assert!(new_text.contains("第一问：hello"));
    assert!(!new_text.contains("第二问：world"));
    assert!(!new_text.contains("第三问：again"));

    let after = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(after.conversation.id, conv);
    assert_eq!(after.entries, snapshot.entries[..2]);
    assert_eq!(after.entries.len(), 2);
    assert_eq!(after.conversation.session_path.as_deref(), Some(new_path.as_str()));
    let messages = orchestrator.messages(&conv).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text, "第一问：hello");
    let state = orchestrator.rewind_state(&conv).unwrap();
    assert_eq!(state.reverted_entry_ids, expected_hidden);
    assert_eq!(state.marker_count, 1);
    assert!(state.full_history_available);
    assert_eq!(
        state.ghost_rounds,
        vec![
            RewindGhostRound { round_index: 2, entry_id: u2.clone(), step_count: 1 },
            RewindGhostRound { round_index: 3, entry_id: u3.clone(), step_count: 1 },
        ]
    );
    let history = orchestrator.rewind_history(&conv).unwrap();
    assert_eq!(history.entries, snapshot.entries);
    assert_eq!(history.hidden_entry_ids, expected_hidden);
    assert_eq!(history.markers.len(), 1);
    assert_eq!(history.markers[0].target_pi_entry_id.as_deref(), Some("e3"));
    assert_eq!(history.markers[0].session_path_before.as_deref(), Some(old_path.as_str()));
    assert_eq!(history.markers[0].session_path_after.as_deref(), Some(new_path.as_str()));
    assert_eq!(history.markers[0].files, result.files);
    assert_eq!(history.markers[0].mode, RewindMode::Conversation);

    let events = drain(&sub);
    let removed: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.kind {
            SessionEventKind::EntryRemoved { entry_id } => Some(entry_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(removed, expected_hidden);
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::ConversationUpdated { conversation }
            if conversation.session_path.as_deref() == Some(new_path.as_str())
    )));
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::RewindApplied { result: applied }
            if applied.marker_id == result.marker_id && applied.target_text == "第二问：world"
    )));

    // 同一目标重复回退 → 结构化冲突，无副作用。
    let repeated = orchestrator.rewind_conversation(&conv, &u2, RewindMode::Conversation).unwrap_err();
    assert_eq!(repeated.code(), "conflict");
    assert!(repeated.message().contains("REWIND_ALREADY_APPLIED"));
    assert_eq!(orchestrator.snapshot(&conv).unwrap().entries.len(), 2);

    // 回退后继续在同一个会话 ID 下发送：走正常新回合，模型上下文基于新 pi 会话文件。
    let report = orchestrator.send_and_wait(&conv, "第四问：after", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let after_send = orchestrator.snapshot(&conv).unwrap();
    let users_after = user_entries(&after_send.entries);
    assert_eq!(users_after.len(), 2);
    assert_eq!(users_after[0].0, u1);
    assert_eq!(users_after[1].1, "第四问：after");
    let file_text = fs::read_to_string(&new_path).unwrap();
    assert!(file_text.contains("第一问：hello"));
    assert!(file_text.contains("第四问：after"));
    assert!(!file_text.contains("第二问：world"));
    assert!(!file_text.contains("第三问：again"));

    // 重启持久：关闭全部会话后用同一数据目录新开编排器，回退状态、条目与 session_path 稳定。
    orchestrator.close_all().unwrap();
    let reopened = Harness::open_orchestrator(&harness.data_dir);
    let reopened_snapshot = reopened.snapshot(&conv).unwrap();
    assert_eq!(reopened_snapshot.entries, after_send.entries);
    assert_eq!(reopened_snapshot.conversation.session_path.as_deref(), Some(new_path.as_str()));
    let reopened_state = reopened.rewind_state(&conv).unwrap();
    assert_eq!(reopened_state.marker_count, 1);
    assert_eq!(reopened_state.reverted_entry_ids, expected_hidden);
    assert_eq!(reopened.rewind_history(&conv).unwrap().markers.len(), 1);

    // 二次回退到最早的消息：目标及之后所有当前可见条目（含回退后新增）一并隐藏。
    let visible_now: Vec<String> =
        reopened_snapshot.entries.iter().map(|entry| entry.id().to_owned()).collect();
    let preview2 = reopened.rewind_preview(&conv, &u1, RewindMode::Conversation).unwrap();
    assert_eq!(preview2.hidden_entry_ids, visible_now);
    let result2 = reopened.rewind_conversation(&conv, &u1, RewindMode::Conversation).unwrap();
    assert_eq!(result2.hidden_entry_ids.len(), 4);
    assert_eq!(result2.target_pi_entry_id.as_deref(), Some("e1"));
    let final_snapshot = reopened.snapshot(&conv).unwrap();
    assert!(final_snapshot.entries.is_empty());
    assert_eq!(final_snapshot.conversation.id, conv);
    assert_ne!(final_snapshot.conversation.session_path.as_deref(), Some(new_path.as_str()));
    let state3: RewindState = reopened.rewind_state(&conv).unwrap();
    assert_eq!(state3.marker_count, 2);
    assert_eq!(state3.reverted_entry_ids.len(), 8);
    let rounds: Vec<u32> = state3.ghost_rounds.iter().map(|round| round.round_index).collect();
    assert_eq!(rounds, vec![1, 2, 3, 4]);
    let history3: RewindHistory = reopened.rewind_history(&conv).unwrap();
    // 完整历史保留：首轮 6 条 + 回退后新增的 2 条 = 8 条（其中 8 条均被隐藏）。
    assert_eq!(history3.entries.len(), snapshot.entries.len() + 2);
    assert_eq!(history3.markers.len(), 2);
    assert_eq!(history3.hidden_entry_ids.len(), 8);
    let _ = reopened.close_all();
}

#[test]
fn rewind_while_running_interrupts_turn_and_cleans_pending() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    // 运行中回合：真实 abort → Aborted 终态，然后回退。
    let conv = harness.new_conversation();
    let first = orchestrator.send_and_wait(&conv, "第一问", WAIT).unwrap();
    assert_eq!(first.outcome, TurnOutcome::Completed);
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let u1 = user_entries(&snapshot.entries)[0].0.clone();
    let running_turn = orchestrator.send(&conv, "slow").unwrap();
    wait_until(WAIT, || (orchestrator.status(&conv).ok() == Some(ConversationStatus::Running)).then_some(()));
    let preview = orchestrator.rewind_preview(&conv, &u1, RewindMode::Conversation).unwrap();
    assert!(preview.is_running);
    assert!(preview.requires_interrupt);
    assert_eq!(preview.active_turn_id, Some(running_turn));
    let result = orchestrator.rewind_conversation(&conv, &u1, RewindMode::Conversation).unwrap();
    assert_eq!(result.interrupted_turn_id, Some(running_turn));
    assert!(result.note_zh.as_deref().unwrap().contains(&format!("中断正在运行的回合 #{running_turn}")));
    let after = orchestrator.snapshot(&conv).unwrap();
    assert!(after.entries.is_empty());
    assert!(after.pending_interactions.is_empty());
    assert_eq!(after.last_turn.as_ref().unwrap().outcome, TurnOutcome::Aborted);
    let report = orchestrator.send_and_wait(&conv, "回退后的新回合", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let users = user_entries(&orchestrator.snapshot(&conv).unwrap().entries);
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].1, "回退后的新回合");
    let new_text = fs::read_to_string(after.conversation.session_path.as_ref().unwrap()).unwrap();
    assert!(new_text.contains("回退后的新回合"));
    assert!(!new_text.contains("第一问"));
    assert!(!new_text.contains("slow"));

    // 等待交互（pending）时回退：中断回合并清理 pending。
    let conv2 = harness.new_conversation();
    let waiting_turn = orchestrator.send(&conv2, "ask").unwrap();
    let waiting = wait_until(WAIT, || {
        let snapshot = orchestrator.snapshot(&conv2).ok()?;
        (snapshot.last_turn.as_ref().map(|turn| turn.outcome) == Some(TurnOutcome::WaitingForInteraction)
            && !snapshot.pending_interactions.is_empty())
        .then_some(snapshot)
    });
    let u = user_entries(&waiting.entries)[0].0.clone();
    let preview = orchestrator.rewind_preview(&conv2, &u, RewindMode::Conversation).unwrap();
    assert!(preview.is_running);
    assert!(preview.requires_interrupt);
    assert_eq!(preview.pending_interaction_count, 1);
    assert_eq!(preview.active_turn_id, Some(waiting_turn));
    let result = orchestrator.rewind_conversation(&conv2, &u, RewindMode::Conversation).unwrap();
    assert_eq!(result.interrupted_turn_id, Some(waiting_turn));
    let after2 = orchestrator.snapshot(&conv2).unwrap();
    assert!(after2.pending_interactions.is_empty());
    assert!(after2.entries.is_empty());
    assert_eq!(after2.last_turn.as_ref().unwrap().outcome, TurnOutcome::Aborted);
    let report = orchestrator.send_and_wait(&conv2, "普通新问题", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert_eq!(user_entries(&orchestrator.snapshot(&conv2).unwrap().entries).len(), 1);
}

// ---------------------------------------------------------------------------
// Rewind：文件检查点（预览/确认/恢复修改与删除/越界/无工作区/100 上限）
// ---------------------------------------------------------------------------

#[test]
fn rewind_files_preview_restore_modified_and_created_and_cancel_is_side_effect_free() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    let ws = harness.workspace_path.clone();

    assert_eq!(
        orchestrator.send_and_wait(&conv, "fs-write:notes/todo.txt:first", WAIT).unwrap().outcome,
        TurnOutcome::Completed
    );
    assert_eq!(fs::read_to_string(ws.join("notes/todo.txt")).unwrap(), "first");
    let snap1 = orchestrator.snapshot(&conv).unwrap();
    let u1 = user_entries(&snap1.entries)[0].0.clone();
    assert_eq!(
        orchestrator.send_and_wait(&conv, "fs-write:notes/todo.txt:second", WAIT).unwrap().outcome,
        TurnOutcome::Completed
    );
    let snap2 = orchestrator.snapshot(&conv).unwrap();
    let u2 = user_entries(&snap2.entries)[1].0.clone();
    assert_eq!(fs::read_to_string(ws.join("notes/todo.txt")).unwrap(), "second");
    assert_eq!(
        orchestrator.send_and_wait(&conv, "fs-write:tmp/created.txt:hello", WAIT).unwrap().outcome,
        TurnOutcome::Completed
    );
    assert_eq!(fs::read_to_string(ws.join("tmp/created.txt")).unwrap(), "hello");
    let snap3 = orchestrator.snapshot(&conv).unwrap();

    // 检查点按用户条目创建，首次触碰基线仅含被编辑工具改过的文件。
    let checkpoints = orchestrator.store().list_file_checkpoints(&conv).unwrap();
    assert_eq!(checkpoints.len(), 3);
    assert_eq!(checkpoints[0].user_entry_id, u1);
    assert_eq!(checkpoints[1].user_entry_id, u2);
    assert!(checkpoints[0].entries.is_empty());
    assert_eq!(checkpoints[1].entries.len(), 1);
    assert_eq!(checkpoints[1].entries[0].path, "notes/todo.txt");
    assert!(checkpoints[1].entries[0].exists);
    let baselines = orchestrator.store().get_file_baselines(&conv).unwrap();
    let baseline_paths: Vec<&str> = baselines.iter().map(|baseline| baseline.path.as_str()).collect();
    assert_eq!(baseline_paths, vec!["notes/todo.txt", "tmp/created.txt"]);
    assert!(baselines.iter().all(|baseline| !baseline.exists));

    let preview = orchestrator.rewind_preview(&conv, &u2, RewindMode::ConversationAndFiles).unwrap();
    assert!(preview.requires_confirmation);
    let expected_hidden: Vec<String> = snap3
        .entries
        .iter()
        .skip_while(|entry| entry.id() != u2)
        .map(|entry| entry.id().to_owned())
        .collect();
    assert_eq!(preview.hidden_entry_ids, expected_hidden);
    assert!(preview.files.available);
    assert!(preview.files.checkpoint_id.is_some());
    assert!(preview.files.reason_zh.is_none());
    assert_eq!(preview.files.changes.len(), 2);
    let todo = preview.files.changes.iter().find(|change| change.path == "notes/todo.txt").unwrap();
    assert_eq!(todo.action, RewindFileAction::Restore);
    assert!(todo.checkpoint_exists);
    assert!(todo.current_exists);
    assert_eq!(todo.checkpoint_bytes, Some(5));
    assert_eq!(todo.current_bytes, Some(6));
    assert!(todo.description_zh.contains("恢复为检查点内容"));
    let created = preview.files.changes.iter().find(|change| change.path == "tmp/created.txt").unwrap();
    assert_eq!(created.action, RewindFileAction::Delete);
    assert!(!created.checkpoint_exists);
    assert!(created.current_exists);
    assert_eq!(created.checkpoint_bytes, None);
    assert_eq!(created.current_bytes, Some(5));
    assert!(created.description_zh.contains("删除"));
    assert!(preview.files.skipped.is_empty());

    // 预览可重复且不改盘、不改会话（取消/未确认无副作用）。
    let again = orchestrator.rewind_preview(&conv, &u2, RewindMode::ConversationAndFiles).unwrap();
    assert_eq!(again, preview);
    assert_eq!(fs::read_to_string(ws.join("notes/todo.txt")).unwrap(), "second");
    assert_eq!(fs::read_to_string(ws.join("tmp/created.txt")).unwrap(), "hello");
    assert_eq!(orchestrator.snapshot(&conv).unwrap(), snap3);
    assert_eq!(orchestrator.rewind_state(&conv).unwrap().marker_count, 0);

    let result = orchestrator.rewind_conversation(&conv, &u2, RewindMode::ConversationAndFiles).unwrap();
    assert_eq!(result.mode, RewindMode::ConversationAndFiles);
    assert!(result.files.applied);
    assert!(result.files.available);
    assert!(result.files.reason_zh.is_none());
    assert_eq!(result.files.restored, vec!["notes/todo.txt"]);
    assert_eq!(result.files.deleted, vec!["tmp/created.txt"]);
    assert!(result.files.failed.is_empty());
    assert!(result.files.skipped.is_empty());
    assert_eq!(fs::read_to_string(ws.join("notes/todo.txt")).unwrap(), "first");
    assert!(!ws.join("tmp/created.txt").exists());
    // 未追踪文件不受影响。
    fs::write(ws.join("untracked.txt"), "keep").unwrap();
    // 恢复后只在会话内保留目标之前条目（同一会话 ID）。
    let after = orchestrator.snapshot(&conv).unwrap();
    let remaining_users = user_entries(&after.entries);
    assert_eq!(remaining_users.len(), 1);
    assert_eq!(remaining_users[0].0, u1);
    assert_eq!(after.conversation.id, conv);
    assert_eq!(fs::read_to_string(ws.join("untracked.txt")).unwrap(), "keep");
    let temp_leftovers: Vec<String> = fs::read_dir(ws.join("notes"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".just-rewind-"))
        .collect();
    assert!(temp_leftovers.is_empty(), "{temp_leftovers:?}");
    let history = orchestrator.rewind_history(&conv).unwrap();
    assert_eq!(history.markers[0].files.restored, vec!["notes/todo.txt"]);
    assert_eq!(history.markers[0].files.deleted, vec!["tmp/created.txt"]);
    assert_eq!(history.markers[0].mode, RewindMode::ConversationAndFiles);
    // 重复回退同一目标：冲突且不再次改盘。
    fs::write(ws.join("notes/todo.txt"), "changed-after").unwrap();
    let repeated =
        orchestrator.rewind_conversation(&conv, &u2, RewindMode::ConversationAndFiles).unwrap_err();
    assert_eq!(repeated.code(), "conflict");
    assert_eq!(fs::read_to_string(ws.join("notes/todo.txt")).unwrap(), "changed-after");

    // 仅 Conversation 模式即使有检查点也不改文件。
    let conv_conv = harness.new_conversation();
    orchestrator.send_and_wait(&conv_conv, "fs-write:only/conv.txt:v1", WAIT).unwrap();
    let conv_snap = orchestrator.snapshot(&conv_conv).unwrap();
    let conv_user = user_entries(&conv_snap.entries)[0].0.clone();
    orchestrator.send_and_wait(&conv_conv, "fs-write:only/conv.txt:v2", WAIT).unwrap();
    assert_eq!(fs::read_to_string(ws.join("only/conv.txt")).unwrap(), "v2");
    let preview_conv = orchestrator.rewind_preview(&conv_conv, &conv_user, RewindMode::Conversation).unwrap();
    assert!(!preview_conv.files.available);
    assert!(preview_conv.files.changes.is_empty());
    let res_conv =
        orchestrator.rewind_conversation(&conv_conv, &conv_user, RewindMode::Conversation).unwrap();
    assert!(!res_conv.files.applied);
    assert_eq!(fs::read_to_string(ws.join("only/conv.txt")).unwrap(), "v2");
    assert!(orchestrator.snapshot(&conv_conv).unwrap().entries.is_empty());
}

#[test]
fn rewind_files_rejects_outside_paths_and_handles_missing_workspace() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    // 越界路径：工具触碰被跳过并给出警告 Notice；不进入基线/检查点；不写到工作区外。
    let conv = harness.new_conversation();
    let report = orchestrator.send_and_wait(&conv, "fs-skip:../outside.txt:x", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(!harness.temp.path().join("outside.txt").exists());
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    let notice = snapshot.entries.iter().find_map(|entry| match entry {
        TranscriptEntry::Notice { text, .. } => Some(text.clone()),
        _ => None,
    });
    let notice = notice.expect("越界路径应产生检查点跳过通知");
    assert!(notice.contains("../outside.txt"), "{notice}");
    assert!(notice.contains("工作区"), "{notice}");
    assert!(orchestrator.store().get_file_baselines(&conv).unwrap().is_empty());
    let checkpoints = orchestrator.store().list_file_checkpoints(&conv).unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert!(checkpoints[0].entries.is_empty());
    let u = user_entries(&snapshot.entries)[0].0.clone();
    let files_preview = orchestrator.rewind_preview(&conv, &u, RewindMode::ConversationAndFiles).unwrap();
    assert!(files_preview.files.available);
    assert!(files_preview.files.changes.is_empty());
    assert!(files_preview.files.skipped.is_empty());
    assert!(files_preview.note_zh.as_deref().unwrap().contains("没有需要恢复的文件改动"));

    // 无工作区会话：对话可回退，文件模式明确不可用（不静默假装恢复）。
    let conv2 = harness.new_conversation_no_workspace();
    let report = orchestrator.send_and_wait(&conv2, "无工作区消息", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let snapshot2 = orchestrator.snapshot(&conv2).unwrap();
    let u2 = user_entries(&snapshot2.entries)[0].0.clone();
    let preview2 = orchestrator.rewind_preview(&conv2, &u2, RewindMode::ConversationAndFiles).unwrap();
    assert!(!preview2.files.available);
    assert!(preview2.files.reason_zh.as_deref().unwrap().contains("未绑定工作区"));
    let result2 = orchestrator.rewind_conversation(&conv2, &u2, RewindMode::ConversationAndFiles).unwrap();
    assert!(!result2.files.applied);
    assert!(!result2.files.available);
    assert!(result2.files.reason_zh.as_deref().unwrap().contains("未绑定工作区"));
    assert!(result2.note_zh.as_deref().unwrap().contains("文件未恢复"));
    assert!(orchestrator.snapshot(&conv2).unwrap().entries.is_empty());
    assert!(orchestrator.store().list_file_checkpoints(&conv2).unwrap().is_empty());
}

#[test]
fn rewind_file_checkpoints_retain_last_100_through_orchestrator() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.send_and_wait(&conv, "fs-write:a.txt:v1", WAIT).unwrap();
    let first = orchestrator.snapshot(&conv).unwrap();
    let u1 = user_entries(&first.entries)[0].0.clone();
    for index in 0..100 {
        let report = orchestrator.send_and_wait(&conv, &format!("turn-{index}"), WAIT).unwrap();
        assert_eq!(report.outcome, TurnOutcome::Completed);
    }
    let checkpoints = orchestrator.store().list_file_checkpoints(&conv).unwrap();
    assert_eq!(checkpoints.len(), 100);
    assert_eq!(checkpoints.first().unwrap().sequence, 2);
    assert_eq!(checkpoints.last().unwrap().sequence, 101);
    assert_ne!(checkpoints.first().unwrap().user_entry_id, u1);
    assert!(orchestrator.store().get_file_checkpoint_for_user_entry(&conv, &u1).unwrap().is_none());
    // 最早保留的检查点（第 2 回合）记录了 a.txt 的首版内容；blob 去重后只保留 1 份。
    let entry = checkpoints[0].entries.iter().find(|entry| entry.path == "a.txt").unwrap();
    assert!(entry.blob_hash.is_some());
    assert_eq!(orchestrator.store().count_file_blobs(&conv).unwrap(), 1);
    assert_eq!(fs::read_to_string(harness.workspace_path.join("a.txt")).unwrap(), "v1");
    // 回退到已淘汰的早期回合：文件检查点不可用并明确说明（对话仍可回退）。
    let preview = orchestrator.rewind_preview(&conv, &u1, RewindMode::ConversationAndFiles).unwrap();
    assert!(!preview.files.available);
    assert!(preview.files.reason_zh.as_deref().unwrap().contains("没有文件检查点"));
    let result = orchestrator.rewind_conversation(&conv, &u1, RewindMode::ConversationAndFiles).unwrap();
    assert!(!result.files.applied);
    assert!(result.note_zh.as_deref().unwrap().contains("文件未恢复"));
    assert!(orchestrator.snapshot(&conv).unwrap().entries.is_empty());
    assert_eq!(fs::read_to_string(harness.workspace_path.join("a.txt")).unwrap(), "v1");
}

// ---------------------------------------------------------------------------
// Goal × Rewind 交互：回退不重置目标计数，中断后暂停可恢复
// ---------------------------------------------------------------------------

#[test]
fn rewind_goal_round_pauses_goal_without_resetting_round_counter() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_ASK 回退目标", Some(5)).unwrap();
    let waiting = wait_until(WAIT, || {
        let goal = orchestrator.goal(&conv).ok().flatten()?;
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (goal.goal.rounds_started == 1 && !snapshot.pending_interactions.is_empty()).then_some(snapshot)
    });
    let goal_user = user_entries(&waiting.entries)[0].0.clone();
    let preview = orchestrator.rewind_preview(&conv, &goal_user, RewindMode::Conversation).unwrap();
    assert!(preview.is_running);
    assert!(preview.target_text.starts_with("<goal_round>"));
    let result = orchestrator.rewind_conversation(&conv, &goal_user, RewindMode::Conversation).unwrap();
    assert_eq!(result.target_text, preview.target_text);
    assert!(result.interrupted_turn_id.is_some());
    assert!(orchestrator.snapshot(&conv).unwrap().entries.is_empty());
    let goal = orchestrator.goal(&conv).unwrap().unwrap();
    assert_eq!(goal.goal.phase, GoalPhase::Paused);
    assert_eq!(goal.activation, GoalActivation::Disarmed);
    assert_eq!(goal.goal.rounds_started, 1);
    assert_eq!(goal.goal.max_rounds, 5);
    assert_eq!(goal.goal.stop_reason.as_deref(), Some("user-stopped"));
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    let resumed = orchestrator.resume_goal(&conv, goal.goal.revision).unwrap();
    assert_eq!(resumed.goal.phase, GoalPhase::Active);
    assert_eq!(resumed.activation, GoalActivation::Armed);
    assert_eq!(resumed.goal.rounds_started, 1);
    let next = wait_goal(orchestrator, &conv, |goal| goal.goal.rounds_started == 2);
    assert_eq!(next.goal.max_rounds, 5);
}

// ---------------------------------------------------------------------------
// 返修回归：回退后新增消息再次回退 / 模型错误不续跑 / 工作流会话隔离 / 文件恢复回滚
// ---------------------------------------------------------------------------

#[test]
fn rewind_then_new_message_can_be_rewound_again() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    for text in ["u1 第一问", "u2 第二问", "u3 第三问"] {
        let report = orchestrator.send_and_wait(&conv, text, WAIT).unwrap();
        assert_eq!(report.outcome, TurnOutcome::Completed);
    }
    let snap = orchestrator.snapshot(&conv).unwrap();
    let users = user_entries(&snap.entries);
    let u1 = users[0].0.clone();
    let u2 = users[1].0.clone();

    // u1,u2,u3 → 回退到 u2。
    let first = orchestrator.rewind_conversation(&conv, &u2, RewindMode::Conversation).unwrap();
    assert_eq!(first.target_round_index, 2);
    let after_first = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(user_entries(&after_first.entries).len(), 1);
    assert_eq!(after_first.entries[0].id(), u1);

    // 回退后发送新消息 u4：可见用户消息为 [u1, u4]，pi 活动分支同样只有这两条。
    let report = orchestrator.send_and_wait(&conv, "u4 回退后新增", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let after_send = orchestrator.snapshot(&conv).unwrap();
    let visible_users = user_entries(&after_send.entries);
    assert_eq!(visible_users.len(), 2);
    assert_eq!(visible_users[0].0, u1);
    let u4 = visible_users[1].0.clone();
    assert_eq!(visible_users[1].1, "u4 回退后新增");
    let pi_path = after_send.conversation.session_path.clone().unwrap();
    let pi_text = fs::read_to_string(&pi_path).unwrap();
    assert!(pi_text.contains("u1 第一问") && pi_text.contains("u4 回退后新增"));
    assert!(!pi_text.contains("u2 第二问") && !pi_text.contains("u3 第三问"));

    // 再次回退到回退后新增的 u4：稳定轮次序号为 4，但 pi 可见序号为 2，必须按可见序号对齐。
    let preview = orchestrator.rewind_preview(&conv, &u4, RewindMode::Conversation).unwrap();
    assert_eq!(preview.target_round_index, 4);
    assert_eq!(preview.target_text, "u4 回退后新增");
    assert_eq!(preview.hidden_entry_ids.len(), 2);
    assert_eq!(preview.hidden_entry_ids[0], u4);
    assert_eq!(preview.last_visible_entry_id.as_deref(), Some(after_send.entries[1].id()));
    let second = orchestrator.rewind_conversation(&conv, &u4, RewindMode::Conversation).unwrap();
    assert_eq!(second.target_round_index, 4);
    assert_eq!(second.target_text, "u4 回退后新增");
    assert_eq!(second.hidden_entry_ids, preview.hidden_entry_ids);
    assert_eq!(second.target_pi_entry_id.as_deref(), Some("e3"));
    assert_ne!(second.session_path_after.as_deref(), Some(pi_path.as_str()));
    let final_snap = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(final_snap.entries, after_send.entries[..2]);
    assert_eq!(final_snap.conversation.id, conv);
    let state = orchestrator.rewind_state(&conv).unwrap();
    assert_eq!(state.marker_count, 2);
    let ghost: Vec<(u32, String)> =
        state.ghost_rounds.iter().map(|round| (round.round_index, round.entry_id.clone())).collect();
    assert_eq!(ghost.iter().map(|(round, _)| *round).collect::<Vec<_>>(), vec![2, 3, 4]);
    assert_eq!(ghost[2].1, u4);
    let new_pi_text = fs::read_to_string(final_snap.conversation.session_path.as_ref().unwrap()).unwrap();
    assert!(new_pi_text.contains("u1 第一问"));
    assert!(!new_pi_text.contains("u4 回退后新增"));
    // 再次继续发送仍正常，且 pi 上下文不含被撤回内容。
    let report = orchestrator.send_and_wait(&conv, "u5 继续", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let continued = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(user_entries(&continued.entries).len(), 2);
    let pi_after = fs::read_to_string(continued.conversation.session_path.as_ref().unwrap()).unwrap();
    assert!(pi_after.contains("u1 第一问") && pi_after.contains("u5 继续"));
    assert!(!pi_after.contains("u4 回退后新增"));
}

#[test]
fn goal_model_error_round_is_failed_and_does_not_auto_continue() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_MODEL_ERROR 模型失败目标", Some(4)).unwrap();
    let disarmed = wait_goal(orchestrator, &conv, |goal| goal.activation == GoalActivation::Disarmed);
    assert_eq!(disarmed.goal.phase, GoalPhase::Active);
    assert_eq!(disarmed.goal.rounds_started, 1);
    assert_eq!(disarmed.goal.stop_reason.as_deref(), Some("turn-failed"));
    assert!(
        disarmed.goal.last_error.as_deref().unwrap_or("").contains("529 overloaded"),
        "{:?}",
        disarmed.goal.last_error
    );
    let snapshot = wait_until(WAIT, || {
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (snapshot.last_turn.as_ref().map(|turn| turn.outcome) == Some(TurnOutcome::Failed))
            .then_some(snapshot)
    });
    let last_turn = snapshot.last_turn.as_ref().unwrap();
    assert_eq!(last_turn.outcome, TurnOutcome::Failed);
    assert!(last_turn.error.as_deref().unwrap_or("").contains("529 overloaded"));
    assert_eq!(snapshot.status, ConversationStatus::Error);
    // 失败助手消息标记为 Error，而不是 Completed。
    assert!(snapshot
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::Assistant { status: EntryStatus::Error, .. })));
    assert!(!snapshot
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::Assistant { status: EntryStatus::Complete, .. })));
    // 不触发自动续跑：等待一段时间仍只有 1 轮、1 条用户消息。
    std::thread::sleep(Duration::from_millis(350));
    let stable = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(user_entries(&stable.entries).len(), 1);
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    // 停用续跑（disarm）不改变 revision、不写历史（沿用既有 set_goal_stop_info 语义）。
    assert_eq!(
        goal_ops(&orchestrator.goal_history(&conv).unwrap()),
        vec![GoalOperation::Create, GoalOperation::RoundStarted]
    );
    // 失败后可由用户显式 resume 重新驱动（计数保留，不绕过上限）。
    let resumed = orchestrator.resume_goal(&conv, disarmed.goal.revision).unwrap();
    assert_eq!(resumed.goal.phase, GoalPhase::Active);
    assert_eq!(resumed.activation, GoalActivation::Armed);
    let disarmed_again = wait_goal(orchestrator, &conv, |goal| {
        goal.goal.rounds_started == 2 && goal.activation == GoalActivation::Disarmed
    });
    assert_eq!(disarmed_again.goal.stop_reason.as_deref(), Some("turn-failed"));
}

#[test]
fn goal_model_error_without_error_message_still_fails_on_stop_reason() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.create_goal(&conv, "GOAL_MODEL_ERROR_BARE 仅 stopReason", Some(3)).unwrap();
    let disarmed = wait_goal(orchestrator, &conv, |goal| goal.activation == GoalActivation::Disarmed);
    assert_eq!(disarmed.goal.phase, GoalPhase::Active);
    assert_eq!(disarmed.goal.rounds_started, 1);
    assert_eq!(disarmed.goal.stop_reason.as_deref(), Some("turn-failed"));
    assert!(disarmed.goal.last_error.as_deref().unwrap_or("").contains("stopReason=error"));
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(snapshot.last_turn.as_ref().unwrap().outcome, TurnOutcome::Failed);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 1);
    assert_eq!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len(), 1);
}

#[test]
fn normal_turn_model_error_disarms_goal_without_auto_continue() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    orchestrator.send(&conv, "model-error-slow").unwrap();
    wait_until(WAIT, || (orchestrator.status(&conv).ok() == Some(ConversationStatus::Running)).then_some(()));
    // 运行中创建目标：保持 Armed，但当前普通回合失败后必须停用且不自动续跑。
    let created = orchestrator.create_goal(&conv, "普通回合模型错误", Some(3)).unwrap();
    assert_eq!(created.activation, GoalActivation::Armed);
    assert_eq!(created.goal.rounds_started, 0);
    let failed = wait_until(WAIT, || {
        let snapshot = orchestrator.snapshot(&conv).ok()?;
        (snapshot.last_turn.as_ref().map(|turn| turn.outcome) == Some(TurnOutcome::Failed))
            .then_some(snapshot)
    });
    assert!(failed.last_turn.as_ref().unwrap().error.as_deref().unwrap_or("").contains("provider timeout"));
    let disarmed = wait_goal(orchestrator, &conv, |goal| goal.activation == GoalActivation::Disarmed);
    assert_eq!(disarmed.goal.phase, GoalPhase::Active);
    assert_eq!(disarmed.goal.rounds_started, 0);
    assert_eq!(disarmed.goal.stop_reason.as_deref(), Some("turn-failed"));
    assert!(disarmed.goal.last_error.as_deref().unwrap_or("").contains("provider timeout"));
    std::thread::sleep(Duration::from_millis(350));
    let stable = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(user_entries(&stable.entries).len(), 1);
    assert_eq!(stable.goal.unwrap().goal.rounds_started, 0);
    assert_eq!(goal_ops(&orchestrator.goal_history(&conv).unwrap()), vec![GoalOperation::Create]);
}

#[test]
fn goal_is_not_driven_for_workflow_conversations() {
    let harness = Harness::new();
    let orchestrator = &harness.orchestrator;
    let conv = harness.new_conversation();
    // 模拟 flow bridge 在工作流节点回合前注入的既有运行时选项（无需修改 flow bridge）。
    let options = just_session::ConversationRuntimeOptions::default()
        .with_env("JUST_FLOW_CONVERSATION_ID", conv.clone());
    orchestrator.set_conversation_runtime_options(&conv, options).unwrap();
    let created = orchestrator.create_goal(&conv, "工作流会话目标不驱动", Some(1)).unwrap();
    assert_eq!(created.activation, GoalActivation::Armed);
    assert_eq!(created.goal.rounds_started, 0);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 0);
    assert!(orchestrator.snapshot(&conv).unwrap().entries.is_empty());

    // 工作流回合（普通 send 模拟 bridge 调用）完成也不触发 Goal 自动续跑/不解析 Goal 标记。
    let report = orchestrator.send_and_wait(&conv, "工作流节点输入", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    std::thread::sleep(Duration::from_millis(350));
    let snapshot = orchestrator.snapshot(&conv).unwrap();
    assert_eq!(user_entries(&snapshot.entries).len(), 1);
    assert_eq!(user_entries(&snapshot.entries)[0].1, "工作流节点输入");
    let goal = orchestrator.goal(&conv).unwrap().unwrap();
    assert_eq!(goal.goal.rounds_started, 0);
    assert_eq!(goal.goal.phase, GoalPhase::Active);
    assert_eq!(goal.activation, GoalActivation::Armed);
    // 暂停后恢复也不能绕过隔离触发自动回合。
    let paused = orchestrator.pause_goal(&conv, goal.goal.revision).unwrap();
    assert_eq!(paused.goal.phase, GoalPhase::Paused);
    let resumed = orchestrator.resume_goal(&conv, paused.goal.revision).unwrap();
    assert_eq!(resumed.activation, GoalActivation::Armed);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(orchestrator.goal(&conv).unwrap().unwrap().goal.rounds_started, 0);
    assert_eq!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len(), 1);

    // 清除工作流运行时标记后，普通主会话的 Goal 驱动恢复（隔离不影响普通主会话）：
    // max_rounds=1 → 暂停再恢复后运行 1 轮并因达到上限 Blocked(round-limit)。
    orchestrator
        .set_conversation_runtime_options(&conv, just_session::ConversationRuntimeOptions::default())
        .unwrap();
    let paused_again = orchestrator.pause_goal(&conv, resumed.goal.revision).unwrap();
    let resumed_again = orchestrator.resume_goal(&conv, paused_again.goal.revision).unwrap();
    assert_eq!(resumed_again.activation, GoalActivation::Armed);
    let blocked = wait_goal(orchestrator, &conv, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(blocked.goal.rounds_started, 1);
    assert_eq!(blocked.goal.blocked_reason.as_ref().unwrap().code, "round-limit");
    assert!(user_entries(&orchestrator.snapshot(&conv).unwrap().entries).len() >= 2);

    // 普通主会话（无工作流标记）仍正常自动续跑到上限。
    let main = harness.new_conversation();
    orchestrator.create_goal(&main, "普通主会话继续", Some(2)).unwrap();
    let main_goal = wait_goal(orchestrator, &main, |goal| goal.goal.phase == GoalPhase::Blocked);
    assert_eq!(main_goal.goal.rounds_started, 2);
    assert_eq!(main_goal.goal.blocked_reason.as_ref().unwrap().code, "round-limit");
}

#[test]
fn rewind_files_failure_rolls_back_disk_and_cancels_rewind() {
    let harness = Harness::new();
    let ws = harness.workspace_path.clone();
    // 无工作区会话发送一条消息：不创建文件检查点；关闭后把会话移入工作区并手工写入检查点，
    // 其中 b.txt 引用不存在的 blob，用来确定性地触发恢复失败。
    let (conv, snapshot, u1, old_path) = {
        let orch = &harness.orchestrator;
        let conv = harness.new_conversation_no_workspace();
        assert_eq!(orch.send_and_wait(&conv, "目标消息", WAIT).unwrap().outcome, TurnOutcome::Completed);
        let snapshot = orch.snapshot(&conv).unwrap();
        let u1 = user_entries(&snapshot.entries)[0].0.clone();
        let old_path = snapshot.conversation.session_path.clone().unwrap();
        orch.close_all().unwrap();
        (conv, snapshot, u1, old_path)
    };
    let store = SqliteStore::open(harness.data_dir.join("just-agent.sqlite")).unwrap();
    store.move_conversation_to_workspace(&conv, &harness.workspace_id).unwrap();
    fs::write(ws.join("a.txt"), "current-a").unwrap();
    fs::write(ws.join("b.txt"), "current-b").unwrap();
    // a 的检查点 blob 真实存在（get_file_blob 按 hash 键读取）；b 引用不存在的 blob 触发恢复失败。
    let hash_a = "a".repeat(64);
    store.put_file_blob(&conv, &hash_a, b"old-a", 1).unwrap();
    let entries = vec![
        FileCheckpointEntry {
            path: "a.txt".to_owned(),
            exists: true,
            blob_hash: Some(hash_a),
            size: Some(5),
        },
        FileCheckpointEntry {
            path: "b.txt".to_owned(),
            exists: true,
            blob_hash: Some("f".repeat(64)),
            size: Some(5),
        },
    ];
    store.insert_file_checkpoint(&conv, &u1, 1, 10, &entries).unwrap();
    drop(store);

    let reopened = Harness::open_orchestrator(&harness.data_dir);
    let error = reopened.rewind_conversation(&conv, &u1, RewindMode::ConversationAndFiles).unwrap_err();
    assert_eq!(error.code(), "unavailable");
    assert!(error.message().contains("文件恢复失败"), "{}", error.message());
    assert!(error.message().contains("blob 不存在"), "{}", error.message());
    // a.txt 已写入的旧内容被补偿回滚为 current-a；b.txt 未被改动。
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "current-a");
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "current-b");
    // 整次回退被取消：会话条目、session_path、回退标记均未改变。
    let after = reopened.snapshot(&conv).unwrap();
    assert_eq!(after.entries, snapshot.entries);
    assert_eq!(after.conversation.session_path.as_deref(), Some(old_path.as_str()));
    let state = reopened.rewind_state(&conv).unwrap();
    assert_eq!(state.marker_count, 0);
    assert!(state.reverted_entry_ids.is_empty());
    assert_eq!(reopened.rewind_history(&conv).unwrap().markers.len(), 0);
    let leftovers: Vec<String> = fs::read_dir(&ws)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".just-rewind-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let _ = reopened.close_all();
}
