//! JA-30 store 层测试：Goal 持久化/CAS/审计、Rewind append-only 标记、文件检查点 100 上限与 blob 清理。

use just_contracts::{
    ConversationOrigin, Goal, GoalBlockReason, GoalOperation, GoalPhase, RewindFileReport, RewindMarker,
    RewindMode,
};
use just_store::{FileBaseline, FileCheckpointEntry, SqliteStore};

fn memory_store() -> SqliteStore {
    SqliteStore::open(":memory:").expect("open in-memory store")
}

fn new_conversation(store: &SqliteStore, title: &str) -> String {
    store.new_conversation(None, title, ConversationOrigin::Main).expect("conversation").id
}

fn sample_goal(conversation_id: &str) -> Goal {
    Goal {
        id: "goal-1".into(),
        conversation_id: conversation_id.into(),
        objective: "完成迁移".into(),
        phase: GoalPhase::Active,
        revision: 1,
        rounds_started: 0,
        max_rounds: 32,
        blocked_reason: None,
        last_error: None,
        stop_reason: None,
        created_at: 10,
        updated_at: 10,
    }
}

fn sample_marker(id: u64, conversation_id: &str, target: &str) -> RewindMarker {
    RewindMarker {
        id,
        conversation_id: conversation_id.into(),
        target_user_entry_id: target.into(),
        target_pi_entry_id: Some(format!("pi-{target}")),
        target_round_index: 2,
        target_text: "原始消息".into(),
        mode: RewindMode::ConversationAndFiles,
        hidden_entry_ids: vec![target.into(), "assistant-9".into()],
        hidden_turn_ids: vec![2, 3],
        files: RewindFileReport {
            applied: true,
            available: true,
            reason_zh: None,
            restored: vec!["src/a.rs".into()],
            deleted: vec!["tmp/b.txt".into()],
            unchanged: vec!["c.txt".into()],
            skipped: Vec::new(),
            failed: Vec::new(),
        },
        session_path_before: Some("old.jsonl".into()),
        session_path_after: Some("new.jsonl".into()),
        created_at: 99,
    }
}

#[test]
fn goal_crud_enforces_single_row_cas_and_audit() {
    let store = memory_store();
    let conversation_id = new_conversation(&store, "目标会话");
    assert!(store.get_goal(&conversation_id).unwrap().is_none());

    let goal = sample_goal(&conversation_id);
    let inserted = store.insert_goal(&goal).unwrap();
    assert_eq!(inserted, goal);
    assert_eq!(store.get_goal(&conversation_id).unwrap(), Some(goal.clone()));

    // 每会话唯一：已有目标时再次插入为 Conflict。
    let mut duplicate = goal.clone();
    duplicate.id = "goal-2".into();
    let err = store.insert_goal(&duplicate).unwrap_err();
    assert_eq!(err.code(), "conflict");
    assert!(err.message().contains("GOAL_ALREADY_EXISTS"));

    // 修订号 CAS：跳号/旧修订被拒绝。
    let mut edited = goal.clone();
    edited.objective = "新目标".into();
    edited.revision = 3;
    edited.updated_at = 20;
    assert!(store
        .replace_goal(&edited, GoalOperation::Edit)
        .unwrap_err()
        .message()
        .contains("GOAL_STALE_REVISION"));
    edited.revision = 2;
    let stored = store.replace_goal(&edited, GoalOperation::Edit).unwrap();
    assert_eq!(stored.objective, "新目标");
    assert_eq!(stored.revision, 2);

    // 回合计数更新不改 revision。
    let advanced =
        store.set_goal_rounds(&conversation_id, &goal.id, 2, 1, 30, GoalOperation::RoundStarted).unwrap();
    assert_eq!(advanced.rounds_started, 1);
    assert_eq!(advanced.revision, 2);
    let err = store
        .set_goal_rounds(&conversation_id, &goal.id, 2, 33, 30, GoalOperation::RoundStarted)
        .unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    let rolled =
        store.set_goal_rounds(&conversation_id, &goal.id, 2, 0, 31, GoalOperation::RoundRolledBack).unwrap();
    assert_eq!(rolled.rounds_started, 0);
    assert!(store
        .set_goal_rounds(&conversation_id, "goal-other", 2, 0, 32, GoalOperation::RoundStarted)
        .unwrap_err()
        .message()
        .contains("GOAL_STALE_REVISION"));

    // 停止信息不改 revision。
    let stopped = store
        .set_goal_stop_info(&conversation_id, &goal.id, 2, Some("turn-failed"), Some("出错了"), 33)
        .unwrap();
    assert_eq!(stopped.stop_reason.as_deref(), Some("turn-failed"));
    assert_eq!(stopped.last_error.as_deref(), Some("出错了"));
    assert_eq!(stopped.revision, 2);

    // blocked 必须带原因（SQL CHECK 与结构体一致）。
    let mut blocked = stopped.clone();
    blocked.phase = GoalPhase::Blocked;
    blocked.revision = 3;
    blocked.updated_at = 40;
    blocked.blocked_reason =
        Some(GoalBlockReason { code: "round-limit".into(), message: "达到上限".into() });
    blocked.stop_reason = Some("round-limit".into());
    let stored_blocked = store.replace_goal(&blocked, GoalOperation::Block).unwrap();
    assert_eq!(stored_blocked.blocked_reason.as_ref().unwrap().code, "round-limit");
    let got = store.get_goal(&conversation_id).unwrap().unwrap();
    assert_eq!(got.phase, GoalPhase::Blocked);
    assert_eq!(got.blocked_reason, blocked.blocked_reason);

    // clear 需要 CAS 并写入墓碑审计。
    assert!(store
        .clear_goal(&conversation_id, &goal.id, 2, 50)
        .unwrap_err()
        .message()
        .contains("GOAL_STALE_REVISION"));
    store.clear_goal(&conversation_id, &goal.id, 3, 50).unwrap();
    assert!(store.get_goal(&conversation_id).unwrap().is_none());
    let history = store.list_goal_history(&conversation_id).unwrap();
    let ops: Vec<GoalOperation> = history.iter().map(|entry| entry.operation).collect();
    assert_eq!(
        ops,
        vec![
            GoalOperation::Create,
            GoalOperation::Edit,
            GoalOperation::RoundStarted,
            GoalOperation::RoundRolledBack,
            GoalOperation::Block,
            GoalOperation::Clear,
        ]
    );
    let tombstone = history.last().unwrap();
    assert_eq!(tombstone.goal_id, goal.id);
    assert_eq!(tombstone.revision, 4);
    assert!(tombstone.goal.is_none());
    assert_eq!(tombstone.created_at, 50);
    assert_eq!(history[0].revision, 1);
    assert_eq!(history[0].goal.as_ref().unwrap().objective, "完成迁移");
    assert_eq!(history[1].goal.as_ref().unwrap().objective, "新目标");

    // 清空后可以新建（新 id）；修订从 1 开始。
    let mut recreated = sample_goal(&conversation_id);
    recreated.id = "goal-2".into();
    store.insert_goal(&recreated).unwrap();
    assert_eq!(store.get_goal(&conversation_id).unwrap().unwrap().id, "goal-2");
}

#[test]
fn rewind_markers_are_append_only_and_unique_per_target() {
    let store = memory_store();
    let conversation_id = new_conversation(&store, "回退会话");
    let first = store.insert_rewind_marker(&sample_marker(0, &conversation_id, "user-2")).unwrap();
    assert_eq!(first.id, 1);
    assert_eq!(first.target_user_entry_id, "user-2");
    let second = store.insert_rewind_marker(&sample_marker(0, &conversation_id, "user-1")).unwrap();
    assert_eq!(second.id, 2);
    // 同一目标重复回退：唯一约束 → Conflict（结构化 REWIND_ALREADY_APPLIED）。
    let err = store.insert_rewind_marker(&sample_marker(0, &conversation_id, "user-2")).unwrap_err();
    assert_eq!(err.code(), "conflict");
    assert!(err.message().contains("REWIND_ALREADY_APPLIED"));

    let markers = store.list_rewind_markers(&conversation_id).unwrap();
    assert_eq!(markers.len(), 2);
    assert_eq!(markers[0].id, 1);
    assert_eq!(markers[1].id, 2);
    assert_eq!(markers[0].hidden_entry_ids, vec!["user-2", "assistant-9"]);
    assert_eq!(markers[0].hidden_turn_ids, vec![2, 3]);
    assert_eq!(markers[0].mode, RewindMode::ConversationAndFiles);
    assert_eq!(markers[0].files.restored, vec!["src/a.rs"]);
    assert_eq!(markers[0].files.deleted, vec!["tmp/b.txt"]);
    assert_eq!(markers[0].files.unchanged, vec!["c.txt"]);
    assert_eq!(markers[0].target_pi_entry_id.as_deref(), Some("pi-user-2"));
    assert_eq!(markers[0].session_path_before.as_deref(), Some("old.jsonl"));
    assert_eq!(markers[0].session_path_after.as_deref(), Some("new.jsonl"));
    assert_eq!(markers[0].created_at, 99);
    // 另一会话互不影响。
    let other = new_conversation(&store, "另一会话");
    assert!(store.list_rewind_markers(&other).unwrap().is_empty());
}

#[test]
fn file_checkpoints_keep_last_100_and_prune_unreferenced_blobs() {
    let store = memory_store();
    let conversation_id = new_conversation(&store, "检查点会话");
    // 首次触碰基线引用的 blob 必须保留。
    let baseline_hash = "b".repeat(64);
    store.put_file_blob(&conversation_id, &baseline_hash, b"baseline", 1).unwrap();
    let inserted = store
        .insert_file_baseline_if_absent(
            &conversation_id,
            &FileBaseline {
                path: "base.txt".into(),
                exists: true,
                blob_hash: Some(baseline_hash.clone()),
                size: Some(8),
                first_touch_at: 1,
            },
        )
        .unwrap();
    assert!(inserted);
    // 重复插入保持首次基线（幂等）。
    let again = store
        .insert_file_baseline_if_absent(
            &conversation_id,
            &FileBaseline {
                path: "base.txt".into(),
                exists: false,
                blob_hash: None,
                size: None,
                first_touch_at: 2,
            },
        )
        .unwrap();
    assert!(!again);
    let baseline = store.get_file_baseline(&conversation_id, "base.txt").unwrap().unwrap();
    assert!(baseline.exists);
    assert_eq!(baseline.blob_hash.as_deref(), Some(baseline_hash.as_str()));
    assert_eq!(store.get_file_baselines(&conversation_id).unwrap().len(), 1);

    for index in 0..105_u64 {
        let hash = format!("{index:064x}");
        let content = format!("content-{index}");
        store.put_file_blob(&conversation_id, &hash, content.as_bytes(), index as i64).unwrap();
        let checkpoint = store
            .insert_file_checkpoint(
                &conversation_id,
                &format!("user-{index}"),
                index,
                index as i64,
                &[FileCheckpointEntry {
                    path: "src/a.txt".into(),
                    exists: true,
                    blob_hash: Some(hash),
                    size: Some(content.len() as u64),
                }],
            )
            .unwrap();
        assert_eq!(checkpoint.sequence, index + 1);
    }
    let checkpoints = store.list_file_checkpoints(&conversation_id).unwrap();
    assert_eq!(checkpoints.len(), 100);
    assert_eq!(checkpoints.first().unwrap().sequence, 6);
    assert_eq!(checkpoints.first().unwrap().user_entry_id, "user-5");
    assert_eq!(checkpoints.last().unwrap().sequence, 105);
    assert_eq!(checkpoints.last().unwrap().user_entry_id, "user-104");
    assert_eq!(checkpoints.last().unwrap().entries.len(), 1);
    assert_eq!(checkpoints.last().unwrap().entries[0].path, "src/a.txt");
    assert_eq!(checkpoints.last().unwrap().entries[0].size, Some("content-104".len() as u64));
    // 旧检查点被清理，最近 100 个可查。
    assert!(store.get_file_checkpoint_for_user_entry(&conversation_id, "user-4").unwrap().is_none());
    assert!(store.get_file_checkpoint_for_user_entry(&conversation_id, "user-5").unwrap().is_some());
    let latest = store.get_file_checkpoint_for_user_entry(&conversation_id, "user-104").unwrap().unwrap();
    assert_eq!(latest.turn_id, 104);
    // blob：基线 1 个 + 最近 100 个检查点引用的 100 个（0..5 被清理）。
    assert_eq!(store.count_file_blobs(&conversation_id).unwrap(), 101);
    assert!(store.get_file_blob(&conversation_id, &format!("{:064x}", 0)).unwrap().is_none());
    assert!(store.get_file_blob(&conversation_id, &format!("{:064x}", 6)).unwrap().is_some());
    assert_eq!(store.get_file_blob(&conversation_id, &baseline_hash).unwrap(), Some(b"baseline".to_vec()));
    // 同一用户条目重复捕获检查点 → Conflict。
    let dup = store.insert_file_checkpoint(&conversation_id, "user-104", 104, 9999, &[]).unwrap_err();
    assert_eq!(dup.code(), "conflict");
    // blob 哈希长度校验。
    assert!(store.put_file_blob(&conversation_id, "short", b"x", 1).is_err());

    // 删除会话级联清理 goal / 标记 / 检查点 / blob。
    let mut goal = sample_goal(&conversation_id);
    goal.id = "goal-cascade".into();
    store.insert_goal(&goal).unwrap();
    store.insert_rewind_marker(&sample_marker(0, &conversation_id, "user-1")).unwrap();
    store.delete_conversation(&conversation_id).unwrap();
    assert!(store.get_goal(&conversation_id).unwrap().is_none());
    assert!(store.list_rewind_markers(&conversation_id).unwrap().is_empty());
    assert!(store.list_file_checkpoints(&conversation_id).unwrap().is_empty());
    assert_eq!(store.count_file_blobs(&conversation_id).unwrap(), 0);
    assert!(store.get_file_baselines(&conversation_id).unwrap().is_empty());
}

#[test]
fn deleting_unknown_or_other_conversation_does_not_affect_goal() {
    let store = memory_store();
    let keep = new_conversation(&store, "保留");
    let drop_conv = new_conversation(&store, "删除");
    let mut goal = sample_goal(&keep);
    goal.id = "goal-keep".into();
    store.insert_goal(&goal).unwrap();
    let mut removed_goal = sample_goal(&drop_conv);
    removed_goal.id = "goal-drop".into();
    store.insert_goal(&removed_goal).unwrap();
    store.delete_conversation(&drop_conv).unwrap();
    assert_eq!(store.get_goal(&keep).unwrap().unwrap().id, "goal-keep");
    assert!(store.get_goal(&drop_conv).unwrap().is_none());
}
