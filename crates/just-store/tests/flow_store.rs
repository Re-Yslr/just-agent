#![allow(clippy::bool_assert_comparison)]

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use just_contracts::{Clock, Timestamp};
use just_flow_core::SCHEMA_VERSION as GRAPH_SCHEMA_VERSION;
use just_flow_core::*;
use just_store::SCHEMA_VERSION;
use just_store::*;
use rusqlite::Connection;
use serde_json::json;

struct TestClock {
    now: AtomicI64,
}

impl TestClock {
    fn new(ms: i64) -> Self {
        Self { now: AtomicI64::new(ms) }
    }
    fn set(&self, ms: i64) {
        self.now.store(ms, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> Timestamp {
        self.now.load(Ordering::SeqCst)
    }
}

fn demo_graph() -> WorkflowDocument {
    let mut graph = WorkflowDocument::new();
    graph.nodes = vec![
        FlowNode::new("leader", "首领", NodeKind::agent("conv-leader")).with_position(Point::new(1.0, 2.0)),
        FlowNode::new("dispatch", "分发", NodeKind::dispatch(["研究员"])),
        FlowNode::new("role", "研究员", NodeKind::agent("conv-role")),
        FlowNode::new("merge", "汇合", NodeKind::merge()),
    ];
    graph.edges = vec![
        FlowEdge::new("e1", PortRef::new("leader", "output"), PortRef::new("dispatch", "input")),
        FlowEdge::new("e2", PortRef::new("dispatch", "研究员"), PortRef::new("role", "input")),
        FlowEdge::new("e3", PortRef::new("role", "output"), PortRef::new("merge", "input")),
        FlowEdge::new("e4", PortRef::new("merge", "output"), PortRef::new("leader", "input")),
    ];
    graph.set_leader("leader");
    graph.viewport = Some(Viewport { x: 10.0, y: 20.0, zoom: 1.25 });
    graph
}

#[test]
fn fresh_database_runs_workflow_migration_and_exposes_required_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fresh.db");
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    let migrations = store.list_schema_migrations().unwrap();
    assert_eq!(
        migrations.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        vec![
            "initial_schema",
            "seed_builtin_prompt_preset",
            "workflow_persistence",
            "rebrand_builtin_prompt_preset",
            "session_platform_metadata",
            "goal_rewind_backend",
            "thinking_level_max",
            "subagents",
            "task_timeline",
            "mcp_tool_permissions",
        ]
    );
    drop(store);
    let conn = Connection::open(&path).unwrap();
    for table in ["flow_maps", "flow_runs", "flow_checkpoints", "flow_deliveries", "flow_node_attempts"] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "missing table {table}");
    }
    for index in [
        "ux_flow_runs_active_workspace",
        "ux_flow_checkpoints_attempt_kind",
        "ux_flow_deliveries_target",
        "ux_flow_deliveries_edge",
        "ux_flow_deliveries_attempt",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [index],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "missing index {index}");
    }
    drop(conn);
    let reopened = SqliteStore::open(&path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(reopened.list_schema_migrations().unwrap().len(), 10);
}

#[test]
fn map_repository_roundtrip_optimistic_lock_isolation_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("maps.db");
    let clock = Arc::new(TestClock::new(1000));
    let mut store = SqliteStore::open_with_clock(&path, clock.clone()).unwrap();
    let ws_a = store.create_workspace("D:/a", "Alpha", true).unwrap();
    let ws_b = store.create_workspace("D:/b", "Beta", true).unwrap();

    assert!(store.load_flow_map(&ws_a.id).unwrap().is_none());
    assert_eq!(store.load_graph(&ws_a.id).unwrap(), None);

    let mut original = demo_graph();
    original.revision = 99;
    // 不存在地图时 expected_revision 必须按 0 处理
    let err = store.save_graph(&ws_a.id, 1, &original).unwrap_err();
    assert_eq!(err.code(), "conflict");
    assert!(store.load_flow_map(&ws_a.id).unwrap().is_none());

    // 传入 revision 被忽略，以 expected_revision + 1 持久化；不修改调用方文档
    let rev = FlowRepository::save_graph(&mut store, &ws_a.id, 0, &original).unwrap();
    assert_eq!(rev, 1);
    assert_eq!(original.revision, 99);
    let record = store.load_flow_map(&ws_a.id).unwrap().unwrap();
    assert_eq!(record.revision, 1);
    assert_eq!(record.document.revision, 1);
    assert_eq!(record.document.schema_version, GRAPH_SCHEMA_VERSION);
    assert_eq!(record.document.nodes, original.nodes);
    assert_eq!(record.document.edges, original.edges);
    assert_eq!(record.document.viewport, original.viewport);
    assert_eq!(record.created_at, 1000);
    assert_eq!(record.updated_at, 1000);
    let via_trait = FlowRepository::load_graph(&store, &ws_a.id).unwrap().unwrap();
    assert_eq!(via_trait, record.document);

    // 乐观锁冲突返回可读错误且不覆盖
    clock.set(2000);
    let mut changed = demo_graph();
    changed.nodes[0].name = "首领改名".into();
    let rev2 = store.save_graph(&ws_a.id, 1, &changed).unwrap();
    assert_eq!(rev2, 2);
    let current = store.load_flow_map(&ws_a.id).unwrap().unwrap();
    assert_eq!(current.document.nodes[0].name, "首领改名");
    assert_eq!(current.created_at, 1000);
    assert_eq!(current.updated_at, 2000);

    clock.set(3000);
    let stale_err = store.save_graph(&ws_a.id, 1, &original).unwrap_err();
    assert_eq!(stale_err.code(), "conflict");
    assert!(stale_err.message().contains("期望 1"));
    assert!(stale_err.message().contains("当前 2"));
    let untouched = store.load_flow_map(&ws_a.id).unwrap().unwrap();
    assert_eq!(untouched.revision, 2);
    assert_eq!(untouched.document.nodes[0].name, "首领改名");
    assert_eq!(untouched.updated_at, 2000);

    // 每个 workspace 独立一张地图，列表按 workspace_id 排序
    let ws_b_doc = demo_graph();
    assert_eq!(store.save_graph(&ws_b.id, 0, &ws_b_doc).unwrap(), 1);
    let mut expected_b = ws_b_doc.clone();
    expected_b.revision = 1;
    let maps = store.list_flow_maps().unwrap();
    assert_eq!(maps.len(), 2);
    let mut expected_ids = vec![ws_a.id.clone(), ws_b.id.clone()];
    expected_ids.sort();
    assert_eq!(maps.iter().map(|map| map.workspace_id.clone()).collect::<Vec<_>>(), expected_ids);
    assert_eq!(store.load_flow_map(&ws_a.id).unwrap().unwrap().revision, 2);
    assert_eq!(store.load_flow_map(&ws_b.id).unwrap().unwrap().revision, 1);

    // 删除地图：load None、再次删除 NotFound；之后从 0 重新创建
    store.delete_flow_map(&ws_a.id).unwrap();
    assert!(store.load_flow_map(&ws_a.id).unwrap().is_none());
    assert_eq!(store.delete_flow_map(&ws_a.id).unwrap_err().code(), "not_found");
    assert_eq!(store.save_graph(&ws_a.id, 0, &original).unwrap(), 1);

    // 未知 workspace 保存 NotFound；删除 workspace 级联地图
    let unknown = store.save_flow_map("no-such-workspace", 0, &original).unwrap_err();
    assert_eq!(unknown.code(), "not_found");
    let ws_c = store.create_workspace("D:/c", "Gamma", false).unwrap();
    store.save_flow_map(&ws_c.id, 0, &original).unwrap();
    store.delete_workspace(&ws_c.id).unwrap();
    assert!(store.load_flow_map(&ws_c.id).unwrap().is_none());
    assert_eq!(store.save_flow_map(&ws_c.id, 0, &original).unwrap_err().code(), "not_found");

    // 重开数据库读回同一图与 revision
    drop(store);
    let mut reopened = SqliteStore::open_with_clock(&path, clock).unwrap();
    let reloaded = reopened.load_flow_map(&ws_b.id).unwrap().unwrap();
    assert_eq!(reloaded.revision, 1);
    assert_eq!(reloaded.document, expected_b);
    assert_eq!(reopened.load_flow_map(&ws_a.id).unwrap().unwrap().revision, 1);
    // 无效 schema_version 拒绝且不写入
    let mut bad_version = demo_graph();
    bad_version.schema_version = GRAPH_SCHEMA_VERSION + 1;
    assert_eq!(reopened.save_flow_map(&ws_b.id, 1, &bad_version).unwrap_err().code(), "invalid_input");
    assert_eq!(reopened.load_flow_map(&ws_b.id).unwrap().unwrap().revision, 1);
}
#[test]
fn schema_version_and_corrupt_json_fail_closed_without_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schema.db");
    let mut store = SqliteStore::open(&path).unwrap();
    let ws = store.create_workspace("D:/schema", "Schema", true).unwrap();
    let mut bad = demo_graph();
    bad.schema_version = 0;
    assert_eq!(store.save_graph(&ws.id, 0, &bad).unwrap_err().code(), "invalid_input");
    let mut bad_run = Run::new("bad-run", &ws.id, bad.clone(), 1000);
    bad_run.snapshot = bad.clone();
    assert_eq!(store.create_run(bad_run).unwrap_err().code(), "invalid_input");
    assert!(store.list_runs().unwrap().is_empty());

    let good = demo_graph();
    store.save_graph(&ws.id, 0, &good).unwrap();
    let run = Run::new("run-schema", &ws.id, good, 1000);
    store.create_run(run.clone()).unwrap();
    drop(store);

    let raw = Connection::open(&path).unwrap();
    raw.execute(
        "UPDATE flow_maps SET document_json = ?1 WHERE workspace_id = ?2",
        rusqlite::params![r#"{"schema_version":999,"nodes":[],"edges":[]}"#, &ws.id],
    )
    .unwrap();
    let store = SqliteStore::open(&path).unwrap();
    let unsupported_version = store.load_flow_map(&ws.id).unwrap_err();
    assert_eq!(unsupported_version.code(), "invalid_input");
    assert!(unsupported_version.message().contains("999"));
    raw.execute(
        "UPDATE flow_maps SET document_json = ?1 WHERE workspace_id = ?2",
        rusqlite::params![r#"{"nodes":[],"edges":[]}"#, &ws.id],
    )
    .unwrap();
    let missing_version = store.load_flow_map(&ws.id).unwrap_err();
    assert_eq!(missing_version.code(), "invalid_input");
    assert!(missing_version.message().contains("schema_version"));
    raw.execute("UPDATE flow_maps SET document_json = 'not-json' WHERE workspace_id = ?1", [&ws.id]).unwrap();
    let invalid_json = store.load_flow_map(&ws.id).unwrap_err();
    assert_eq!(invalid_json.code(), "invalid_input");
    assert!(invalid_json.message().contains("JSON"));
    raw.execute(
        "UPDATE flow_runs SET snapshot_json = ?1 WHERE id = ?2",
        rusqlite::params![r#"{"schema_version":999,"nodes":[],"edges":[]}"#, run.id.as_str()],
    )
    .unwrap();
    let bad_snapshot = store.load_run(&run.id).unwrap_err();
    assert_eq!(bad_snapshot.code(), "invalid_input");
    assert!(bad_snapshot.message().contains("999"));
    raw.execute("UPDATE flow_runs SET snapshot_json = 'broken' WHERE id = ?1", [run.id.as_str()]).unwrap();
    let broken_snapshot = store.load_run(&run.id).unwrap_err();
    assert_eq!(broken_snapshot.code(), "invalid_input");
}

#[test]
fn run_lifecycle_snapshot_immutability_history_and_transitions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runs.db");
    let clock = Arc::new(TestClock::new(5000));
    let mut store = SqliteStore::open_with_clock(&path, clock.clone()).unwrap();
    let ws1 = store.create_workspace("D:/runs1", "Runs1", true).unwrap();
    let ws2 = store.create_workspace("D:/runs2", "Runs2", true).unwrap();
    let graph = demo_graph();

    let mut run = Run::new("run-1", &ws1.id, graph.clone(), 1000).with_max_rounds(8);
    run.round = 0;
    run.updated_at = 1000;
    FlowRepository::create_run(&mut store, run.clone()).unwrap();
    assert_eq!(store.load_run(&run.id).unwrap().unwrap(), run);
    assert_eq!(store.active_run(&ws1.id).unwrap().unwrap().id, run.id);
    assert_eq!(FlowRepository::active_run(&store, &ws1.id).unwrap().unwrap().id, run.id);

    // 同一地图/工作区第二个活跃 Run 被拒绝；另一工作区互不影响
    let second = Run::new("run-2", &ws1.id, graph.clone(), 1100);
    let busy = store.create_run(second).unwrap_err();
    assert_eq!(busy.code(), "conflict");
    assert!(busy.message().contains("run-1"));
    let other_ws_run = Run::new("run-w2", &ws2.id, graph.clone(), 1200);
    store.create_run(other_ws_run.clone()).unwrap();
    assert_eq!(store.active_run(&ws2.id).unwrap().unwrap().id, other_ws_run.id);

    // 合法状态转换并持久化 reason/round/finished_at
    let mut loaded = store.load_run(&run.id).unwrap().unwrap();
    loaded.status = RunStatus::WaitingForUser;
    loaded.reason = Some("等待审批".into());
    loaded.round = 1;
    loaded.updated_at = 2000;
    store.save_run(&loaded).unwrap();
    assert_eq!(store.load_run(&run.id).unwrap().unwrap(), loaded);
    loaded.status = RunStatus::Running;
    loaded.reason = None;
    loaded.updated_at = 2100;
    store.save_run(&loaded).unwrap();
    loaded.status = RunStatus::Paused;
    loaded.reason = Some("用户暂停".into());
    loaded.updated_at = 2200;
    store.save_run(&loaded).unwrap();
    loaded.status = RunStatus::Running;
    loaded.reason = None;
    loaded.updated_at = 2300;
    store.save_run(&loaded).unwrap();
    loaded.status = RunStatus::Interrupted;
    loaded.reason = Some("工具出错".into());
    loaded.updated_at = 2400;
    store.save_run(&loaded).unwrap();
    loaded.status = RunStatus::Running;
    loaded.reason = None;
    loaded.updated_at = 2500;
    store.save_run(&loaded).unwrap();

    // 快照、workspace_id、created_at 不可变：传入变更被忽略
    let original_snapshot = run.snapshot.clone();
    loaded.snapshot = WorkflowDocument::new();
    loaded.workspace_id = "other-workspace".into();
    loaded.created_at = 9999;
    loaded.updated_at = 2600;
    store.save_run(&loaded).unwrap();
    let after_stale = store.load_run(&run.id).unwrap().unwrap();
    assert_eq!(after_stale.snapshot, original_snapshot);
    assert_eq!(after_stale.workspace_id, ws1.id);
    assert_eq!(after_stale.created_at, 1000);
    assert_eq!(after_stale.updated_at, 2600);

    loaded.snapshot = original_snapshot.clone();
    loaded.workspace_id = ws1.id.clone();
    loaded.created_at = 1000;
    loaded.status = RunStatus::Completed;
    loaded.reason = Some("完成".into());
    loaded.finished_at = Some(3000);
    loaded.updated_at = 3000;
    store.save_run(&loaded).unwrap();
    let completed = store.load_run(&run.id).unwrap().unwrap();
    assert_eq!(completed.status, RunStatus::Completed);
    assert_eq!(completed.reason.as_deref(), Some("完成"));
    assert_eq!(completed.finished_at, Some(3000));
    assert!(store.active_run(&ws1.id).unwrap().is_none());

    // 终态不可回到活跃态；重名 Run 拒绝；不存在的 Run NotFound
    let mut illegal = completed.clone();
    illegal.status = RunStatus::Running;
    assert_eq!(store.save_run(&illegal).unwrap_err().code(), "conflict");
    let mut illegal_stop = completed.clone();
    illegal_stop.status = RunStatus::Stopped;
    assert_eq!(store.save_run(&illegal_stop).unwrap_err().code(), "conflict");
    assert_eq!(
        store.create_run(Run::new("run-1", &ws1.id, graph.clone(), 1400)).unwrap_err().code(),
        "conflict"
    );
    assert_eq!(store.load_run(&RunId::from("missing")).unwrap(), None);
    let mut missing = completed.clone();
    missing.id = RunId::from("missing");
    assert_eq!(store.save_run(&missing).unwrap_err().code(), "not_found");

    // 完成/停止后可创建新的 Run；一图多 Run 历史保留
    let third = Run::new("run-3", &ws1.id, graph.clone(), 4000);
    store.create_run(third.clone()).unwrap();
    let mut third_loaded = store.load_run(&third.id).unwrap().unwrap();
    third_loaded.status = RunStatus::Stopped;
    third_loaded.reason = Some("用户停止".into());
    third_loaded.finished_at = Some(4100);
    third_loaded.updated_at = 4100;
    store.save_run(&third_loaded).unwrap();
    assert!(store.active_run(&ws1.id).unwrap().is_none());

    let history = store.list_runs_for_workspace(&ws1.id).unwrap();
    assert_eq!(
        history.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        vec![RunId::from("run-3"), RunId::from("run-1")]
    );
    let completed_runs = store.list_runs_by_status(RunStatus::Completed).unwrap();
    assert_eq!(completed_runs.len(), 1);
    assert_eq!(completed_runs[0].id, run.id);
    assert_eq!(store.list_runs_by_status(RunStatus::Stopped).unwrap()[0].id, third.id);
    let filtered = store.list_runs_filtered(Some(&ws1.id), Some(RunStatus::Completed)).unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, run.id);
    assert_eq!(store.list_runs().unwrap().len(), 3);
    assert_eq!(store.list_runs_for_workspace("missing").unwrap_err().code(), "not_found");

    // 快照仍为启动时不可变图，Run 重启后 Completed 历史保持
    drop(store);
    clock.set(6000);
    let reopened = SqliteStore::open_with_clock(&path, clock).unwrap();
    let persisted = reopened.load_run(&run.id).unwrap().unwrap();
    assert_eq!(persisted, completed);
    assert_eq!(persisted.snapshot, original_snapshot);
    assert_eq!(reopened.list_runs_for_workspace(&ws1.id).unwrap().len(), 2);
    // 遗留 Running 的 ws2 Run 在重开时自动标为 Interrupted，快照不丢
    let recovered_ws2 = reopened.load_run(&other_ws_run.id).unwrap().unwrap();
    assert_eq!(recovered_ws2.status, RunStatus::Interrupted);
    assert!(recovered_ws2.reason.as_deref().unwrap_or("").contains("重启"));
    assert_eq!(recovered_ws2.snapshot, graph);
    assert_eq!(reopened.active_run(&ws2.id).unwrap().unwrap().id, other_ws_run.id);
}
#[test]
fn checkpoint_projection_deliveries_idempotency_and_atomic_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("checkpoints.db");
    let mut store = SqliteStore::open(&path).unwrap();
    let ws = store.create_workspace("D:/cp", "Checkpoints", true).unwrap();
    let graph = demo_graph();
    let run = Run::new("run-cp", &ws.id, graph, 1000);
    store.create_run(run.clone()).unwrap();
    let round1 = RoundId::from("round-1");
    let round2 = RoundId::from("round-2");

    // 节点尝试 Running -> Interrupted；随后成功检查点在同一事务内投影为 Completed
    let mut attempt_a1 = NodeAttempt::new("a1", run.id.clone(), "leader", 100);
    attempt_a1.round_id = Some(round1.clone());
    let saved_a1 = store.save_node_attempt(&attempt_a1).unwrap();
    assert_eq!(saved_a1, attempt_a1);
    let mut interrupted_a1 = attempt_a1.clone();
    interrupted_a1.status = NodeRunStatus::Interrupted;
    interrupted_a1.finished_at = Some(150);
    interrupted_a1.error = Some("等待继续".into());
    assert_eq!(store.save_node_attempt(&interrupted_a1).unwrap(), interrupted_a1);
    let states = store.list_node_states(&run.id).unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].status, NodeRunStatus::Interrupted);
    assert_eq!(states[0].detail.as_deref(), Some("等待继续"));

    let checkpoint_a1 =
        Checkpoint::new(run.id.clone(), 1, CheckpointKind::AgentTurn, json!({"output": "第一版"}), 200)
            .with_node("leader")
            .with_round(round1.clone())
            .with_attempt("a1");
    store.append_checkpoint(checkpoint_a1.clone()).unwrap();
    let checkpoints = store.load_checkpoints(&run.id).unwrap();
    assert_eq!(checkpoints, vec![checkpoint_a1.clone()]);
    let projected = store.load_node_attempt(&AttemptId::from("a1")).unwrap().unwrap();
    assert_eq!(projected.status, NodeRunStatus::Completed);
    assert_eq!(projected.started_at, 100);
    assert_eq!(projected.finished_at, Some(200));
    assert_eq!(projected.error, None);
    assert_eq!(
        store
            .load_checkpoint_for_attempt(&run.id, CheckpointKind::AgentTurn, &AttemptId::from("a1"))
            .unwrap(),
        Some(checkpoint_a1.clone())
    );

    // 重复 (run, kind, attempt) 幂等：不新增、不覆盖 payload/seq/时间/已完成投影
    let duplicate = Checkpoint::new(
        run.id.clone(),
        2,
        CheckpointKind::AgentTurn,
        json!({"output": "第二版不应覆盖"}),
        300,
    )
    .with_node("leader")
    .with_round(round1.clone())
    .with_attempt("a1");
    store.append_checkpoint(duplicate).unwrap();
    let after_dup = store.load_checkpoints(&run.id).unwrap();
    assert_eq!(after_dup, vec![checkpoint_a1.clone()]);
    let projected = store.load_node_attempt(&AttemptId::from("a1")).unwrap().unwrap();
    assert_eq!(projected.finished_at, Some(200));
    assert_eq!(projected.status, NodeRunStatus::Completed);

    // 序列冲突拒绝且不留下半写/投影
    let dup_seq = Checkpoint::new(run.id.clone(), 1, CheckpointKind::Merge, json!({"x": 1}), 310)
        .with_node("merge")
        .with_attempt("a-merge");
    assert_eq!(store.append_checkpoint(dup_seq).unwrap_err().code(), "conflict");
    assert!(store.load_node_attempt(&AttemptId::from("a-merge")).unwrap().is_none());
    assert_eq!(store.load_checkpoints(&run.id).unwrap().len(), 1);

    let checkpoint_a2 =
        Checkpoint::new(run.id.clone(), 2, CheckpointKind::PluginResult, json!({"outputs": []}), 320)
            .with_node("role")
            .with_round(round1.clone())
            .with_attempt("a2");
    store.append_checkpoint(checkpoint_a2.clone()).unwrap();
    let checkpoints = store.load_checkpoints(&run.id).unwrap();
    assert_eq!(checkpoints.iter().map(|c| c.sequence).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(
        store
            .load_checkpoint_for_attempt(&run.id, CheckpointKind::PluginResult, &AttemptId::from("a2"))
            .unwrap(),
        Some(checkpoint_a2)
    );
    assert_eq!(
        store
            .load_checkpoint_for_attempt(&run.id, CheckpointKind::PluginResult, &AttemptId::from("missing"))
            .unwrap(),
        None
    );

    // 投递唯一键：目标/边/attempt 各自按 (run, round) 幂等，第一笔不覆盖
    let target_delivery = FlowDelivery::dispatch(
        run.id.clone(),
        Some(round1.clone()),
        "研究员",
        json!({"prompt": "原始"}),
        400,
    );
    let saved_target = store.save_delivery(&target_delivery).unwrap();
    assert_eq!(saved_target, target_delivery);
    let duplicate_target = FlowDelivery::dispatch(
        run.id.clone(),
        Some(round1.clone()),
        "研究员",
        json!({"prompt": "覆盖尝试"}),
        500,
    );
    let existing_target = store.save_delivery(&duplicate_target).unwrap();
    assert_eq!(existing_target, saved_target);
    assert_eq!(existing_target.payload, json!({"prompt": "原始"}));
    // 同目标不同 round 允许
    store
        .save_delivery(&FlowDelivery::dispatch(
            run.id.clone(),
            Some(round2.clone()),
            "研究员",
            json!("r2"),
            510,
        ))
        .unwrap();
    store.save_delivery(&FlowDelivery::dispatch(run.id.clone(), None, "研究员", json!("root"), 520)).unwrap();
    // 边投递
    let edge_delivery =
        FlowDelivery::edge(run.id.clone(), Some(round1.clone()), "e1", json!({"signal": "value"}), 530);
    assert_eq!(store.save_delivery(&edge_delivery.clone()).unwrap(), edge_delivery);
    assert_eq!(
        store
            .save_delivery(&FlowDelivery::edge(run.id.clone(), Some(round1.clone()), "e1", json!("dup"), 540))
            .unwrap(),
        edge_delivery
    );
    store
        .save_delivery(&FlowDelivery::edge(run.id.clone(), Some(round2.clone()), "e1", json!("r2"), 550))
        .unwrap();
    // attempt 投递
    let attempt_delivery = FlowDelivery::attempt(
        run.id.clone(),
        Some(round1.clone()),
        "a1",
        Some(NodeId::from("leader")),
        json!({"output": "原始"}),
        560,
    );
    let saved_attempt = store.save_delivery(&attempt_delivery).unwrap();
    assert_eq!(saved_attempt, attempt_delivery);
    assert_eq!(
        store
            .save_delivery(&FlowDelivery::attempt(
                run.id.clone(),
                Some(round1.clone()),
                "a1",
                Some(NodeId::from("leader")),
                json!("dup"),
                570
            ))
            .unwrap(),
        saved_attempt
    );
    store
        .save_delivery(&FlowDelivery::attempt(
            run.id.clone(),
            Some(round1.clone()),
            "a2",
            Some(NodeId::from("role")),
            json!("a2"),
            580,
        ))
        .unwrap();
    let deliveries = store.list_deliveries(&run.id).unwrap();
    assert_eq!(deliveries.len(), 7);
    assert_eq!(deliveries.iter().filter(|d| d.target.as_deref() == Some("研究员")).count(), 3);
    assert_eq!(deliveries.iter().filter(|d| d.edge_id == Some(EdgeId::from("e1"))).count(), 2);
    assert_eq!(deliveries.iter().filter(|d| d.attempt_id == Some(AttemptId::from("a1"))).count(), 1);

    // 非法投递/未知 Run
    let no_key = FlowDelivery {
        run_id: run.id.clone(),
        round_id: None,
        target: None,
        edge_id: None,
        attempt_id: None,
        node_id: None,
        payload: json!(null),
        created_at: 600,
    };
    assert_eq!(store.save_delivery(&no_key).unwrap_err().code(), "invalid_input");
    let empty_target = FlowDelivery::dispatch(run.id.clone(), Some(round1.clone()), "  ", json!(null), 601);
    assert_eq!(store.save_delivery(&empty_target).unwrap_err().code(), "invalid_input");
    let unknown_run = FlowDelivery::dispatch("missing-run", Some(round1.clone()), "X", json!(null), 602);
    assert_eq!(store.save_delivery(&unknown_run).unwrap_err().code(), "not_found");

    // 检查点 + 投递同一事务成功；重复调用幂等不产生重复投递
    let dispatch_cp = Checkpoint::new(
        run.id.clone(),
        3,
        CheckpointKind::Dispatch,
        json!({"targets": ["研究员", "写作者"]}),
        610,
    )
    .with_node("dispatch")
    .with_round(round1.clone())
    .with_attempt("dispatch-1");
    let new_delivery =
        FlowDelivery::dispatch(run.id.clone(), Some(round1.clone()), "写作者", json!({"prompt": "写"}), 620);
    let duplicate_delivery = FlowDelivery::dispatch(
        run.id.clone(),
        Some(round1.clone()),
        "研究员",
        json!("should not overwrite"),
        621,
    );
    store
        .append_checkpoint_with_projections(
            dispatch_cp.clone(),
            vec![duplicate_delivery, new_delivery.clone()],
        )
        .unwrap();
    let dispatch_attempt = store.load_node_attempt(&AttemptId::from("dispatch-1")).unwrap().unwrap();
    assert_eq!(dispatch_attempt.status, NodeRunStatus::Completed);
    assert_eq!(dispatch_attempt.node_id, NodeId::from("dispatch"));
    let deliveries = store.list_deliveries(&run.id).unwrap();
    assert_eq!(deliveries.len(), 8);
    assert_eq!(
        deliveries.iter().find(|d| d.target.as_deref() == Some("写作者")).unwrap().payload,
        json!({"prompt": "写"})
    );
    assert_eq!(
        deliveries.iter().find(|d| d.target.as_deref() == Some("研究员")).unwrap().payload,
        json!({"prompt": "原始"})
    );
    store.append_checkpoint_with_projections(dispatch_cp, vec![new_delivery]).unwrap();
    assert_eq!(store.load_checkpoints(&run.id).unwrap().len(), 3);
    assert_eq!(store.list_deliveries(&run.id).unwrap().len(), 8);

    // 原子性：模拟节点尝试投影插入失败 -> 检查点也必须回滚
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER fail_node_projection BEFORE INSERT ON flow_node_attempts
         BEGIN SELECT RAISE(ABORT, 'simulated projection failure'); END;",
    )
    .unwrap();
    let fail_cp =
        Checkpoint::new(run.id.clone(), 4, CheckpointKind::AgentTurn, json!({"output": "rollback"}), 700)
            .with_node("leader")
            .with_attempt("rollback-attempt");
    assert!(store.append_checkpoint(fail_cp).is_err());
    assert_eq!(store.load_checkpoints(&run.id).unwrap().len(), 3);
    assert!(store.load_node_attempt(&AttemptId::from("rollback-attempt")).unwrap().is_none());
    raw.execute_batch("DROP TRIGGER fail_node_projection;").unwrap();

    // 原子性：检查点已写入后投递插入失败 -> 检查点/节点投影/投递全部回滚
    raw.execute_batch(
        "CREATE TRIGGER fail_delivery BEFORE INSERT ON flow_deliveries
         BEGIN SELECT RAISE(ABORT, 'simulated delivery failure'); END;",
    )
    .unwrap();
    let fail_delivery_cp =
        Checkpoint::new(run.id.clone(), 4, CheckpointKind::Dispatch, json!({"rollback": true}), 710)
            .with_node("dispatch")
            .with_round(round1.clone())
            .with_attempt("rollback-dispatch");
    let new_target =
        FlowDelivery::dispatch(run.id.clone(), Some(round1.clone()), "回滚目标", json!("x"), 711);
    assert!(store.append_checkpoint_with_projections(fail_delivery_cp, vec![new_target]).is_err());
    assert_eq!(store.load_checkpoints(&run.id).unwrap().len(), 3);
    assert!(store.load_node_attempt(&AttemptId::from("rollback-dispatch")).unwrap().is_none());
    assert!(store.list_deliveries(&run.id).unwrap().iter().all(|d| d.target.as_deref() != Some("回滚目标")));
    raw.execute_batch("DROP TRIGGER fail_delivery;").unwrap();

    // 不存在的 Run 查询
    let missing = RunId::from("missing-run");
    assert_eq!(store.load_checkpoints(&missing).unwrap_err().code(), "not_found");
    assert_eq!(store.list_deliveries(&missing).unwrap_err().code(), "not_found");
    assert_eq!(store.list_node_attempts(&missing).unwrap_err().code(), "not_found");
}
#[test]
fn restart_recovery_and_continue_reuse_completed_results_without_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recover.db");
    let clock = Arc::new(TestClock::new(1000));
    let mut store = SqliteStore::open_with_clock(&path, clock.clone()).unwrap();
    let ws = store.create_workspace("D:/recover", "Recover", true).unwrap();
    let graph = demo_graph();
    store.save_graph(&ws.id, 0, &graph).unwrap();
    let mut run = Run::new("run-recover", &ws.id, graph.clone(), 1000);
    run.round = 1;
    run.updated_at = 1100;
    store.create_run(run.clone()).unwrap();

    let round1 = RoundId::from("round-1");
    let done_cp = Checkpoint::new(
        run.id.clone(),
        1,
        CheckpointKind::AgentTurn,
        json!({"output": {"text": "已完成结果", "n": 1}}),
        1100,
    )
    .with_node("leader")
    .with_round(round1.clone())
    .with_attempt("done-before-crash");
    store.append_checkpoint(done_cp.clone()).unwrap();
    let completed_before = store.load_node_attempt(&AttemptId::from("done-before-crash")).unwrap().unwrap();
    assert_eq!(completed_before.status, NodeRunStatus::Completed);
    assert_eq!(completed_before.finished_at, Some(1100));

    let mut in_flight = NodeAttempt::new("in-flight", run.id.clone(), "role", 1200);
    in_flight.round_id = Some(round1.clone());
    store.save_node_attempt(&in_flight).unwrap();
    run.updated_at = 1200;
    store.save_run(&run).unwrap();
    assert_eq!(store.load_run(&run.id).unwrap().unwrap().status, RunStatus::Running);
    drop(store);

    // 模拟应用重启：遗留 Running Run 与 Running 节点尝试变为 Interrupted；已完成结果不动
    clock.set(2000);
    let mut reopened = SqliteStore::open_with_clock(&path, clock.clone()).unwrap();
    let recovered = reopened.load_run(&run.id).unwrap().unwrap();
    assert_eq!(recovered.status, RunStatus::Interrupted);
    assert_eq!(recovered.reason.as_deref(), Some(RESTART_INTERRUPTED_REASON));
    assert_eq!(recovered.updated_at, 2000);
    assert_eq!(recovered.finished_at, None);
    assert_eq!(recovered.snapshot, graph);
    assert_eq!(reopened.load_checkpoints(&run.id).unwrap(), vec![done_cp.clone()]);
    assert_eq!(
        reopened.load_node_attempt(&AttemptId::from("done-before-crash")).unwrap(),
        Some(completed_before.clone())
    );
    let interrupted_attempt = reopened.load_node_attempt(&AttemptId::from("in-flight")).unwrap().unwrap();
    assert_eq!(interrupted_attempt.status, NodeRunStatus::Interrupted);
    assert_eq!(interrupted_attempt.started_at, 1200);
    assert_eq!(interrupted_attempt.finished_at, Some(2000));
    assert!(interrupted_attempt.error.as_deref().unwrap_or("").contains("重启"));
    let states = reopened.list_node_states(&run.id).unwrap();
    assert_eq!(
        states.iter().find(|state| state.node_id.as_str() == "leader").unwrap().status,
        NodeRunStatus::Completed
    );
    let role_state = states.iter().find(|state| state.node_id.as_str() == "role").unwrap();
    assert_eq!(role_state.status, NodeRunStatus::Interrupted);
    assert_eq!(role_state.attempt_id, Some(AttemptId::from("in-flight")));
    assert_eq!(role_state.detail.as_deref().unwrap_or("").contains("重启"), true);
    assert_eq!(reopened.active_run(&ws.id).unwrap().unwrap().id, run.id);
    let blocked =
        reopened.create_run(Run::new("second-during-interrupt", &ws.id, graph.clone(), 2100)).unwrap_err();
    assert_eq!(blocked.code(), "conflict");

    // Continue：直接恢复 Running；已成功检查点按幂等键原样复用，重复写入不覆盖
    let mut continued = recovered.clone();
    continued.status = RunStatus::Running;
    continued.reason = None;
    continued.updated_at = 2500;
    reopened.save_run(&continued).unwrap();
    assert_eq!(reopened.active_run(&ws.id).unwrap().unwrap(), continued);
    assert_eq!(
        reopened
            .load_checkpoint_for_attempt(
                &run.id,
                CheckpointKind::AgentTurn,
                &AttemptId::from("done-before-crash")
            )
            .unwrap(),
        Some(done_cp.clone())
    );
    let overwrite_attempt =
        Checkpoint::new(run.id.clone(), 99, CheckpointKind::AgentTurn, json!({"output": "不应覆盖"}), 2600)
            .with_node("leader")
            .with_round(round1.clone())
            .with_attempt("done-before-crash");
    reopened.append_checkpoint(overwrite_attempt).unwrap();
    let checkpoints = reopened.load_checkpoints(&run.id).unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].payload, done_cp.payload);
    assert_eq!(checkpoints[0].sequence, 1);
    assert_eq!(checkpoints[0].created_at, 1100);
    assert_eq!(
        reopened.load_node_attempt(&AttemptId::from("done-before-crash")).unwrap().unwrap().finished_at,
        Some(1100)
    );

    // 被中断的同一 attempt 继续完成：新检查点写入，运行结果可完整取回
    let continued_cp = Checkpoint::new(
        run.id.clone(),
        2,
        CheckpointKind::AgentTurn,
        json!({"output": {"text": "继续完成"}}),
        2700,
    )
    .with_node("role")
    .with_round(round1.clone())
    .with_attempt("in-flight");
    reopened.append_checkpoint(continued_cp.clone()).unwrap();
    let role_attempt = reopened.load_node_attempt(&AttemptId::from("in-flight")).unwrap().unwrap();
    assert_eq!(role_attempt.status, NodeRunStatus::Completed);
    assert_eq!(role_attempt.started_at, 1200);
    assert_eq!(role_attempt.finished_at, Some(2700));
    assert_eq!(role_attempt.error, None);
    assert_eq!(reopened.load_checkpoints(&run.id).unwrap(), vec![done_cp.clone(), continued_cp.clone()]);

    let mut completed = continued.clone();
    completed.status = RunStatus::Completed;
    completed.reason = Some("完成".into());
    completed.finished_at = Some(2800);
    completed.updated_at = 2800;
    reopened.save_run(&completed).unwrap();
    assert_eq!(reopened.load_run(&run.id).unwrap().unwrap(), completed);
    assert!(reopened.active_run(&ws.id).unwrap().is_none());
    drop(reopened);

    // 再次重启：已完成 Run/检查点/快照与历史全部保持
    clock.set(3000);
    let reopened_again = SqliteStore::open_with_clock(&path, clock).unwrap();
    assert_eq!(reopened_again.load_run(&run.id).unwrap().unwrap(), completed);
    assert_eq!(reopened_again.load_checkpoints(&run.id).unwrap(), vec![done_cp.clone(), continued_cp]);
    assert_eq!(reopened_again.list_runs_for_workspace(&ws.id).unwrap().len(), 1);
    let stored_map = reopened_again.load_flow_map(&ws.id).unwrap().unwrap();
    assert_eq!(stored_map.revision, 1);
    assert_eq!(stored_map.document.revision, 1);
    assert_eq!(stored_map.document.nodes, graph.nodes);
}

#[test]
fn large_snapshot_map_and_checkpoint_payload_roundtrip() {
    let mut store = SqliteStore::open(":memory:").unwrap();
    let ws = store.create_workspace("D:/large", "Large", true).unwrap();
    let mut graph = WorkflowDocument::new();
    for index in 0..120 {
        graph.nodes.push(FlowNode::new(format!("n{index}"), format!("节点{index}"), NodeKind::relay()));
    }
    for index in 0..200 {
        graph.edges.push(FlowEdge::new(
            format!("e{index}"),
            PortRef::new(format!("n{}", index % 120), "output"),
            PortRef::new(format!("n{}", (index + 1) % 120), "input"),
        ));
    }
    assert_eq!(store.save_flow_map(&ws.id, 0, &graph).unwrap(), 1);
    let saved_map = store.load_flow_map(&ws.id).unwrap().unwrap();
    assert_eq!(saved_map.document.nodes.len(), 120);
    assert_eq!(saved_map.document.edges.len(), 200);
    let run = Run::new("run-large", &ws.id, graph.clone(), 1000);
    store.create_run(run.clone()).unwrap();
    assert_eq!(store.load_run(&run.id).unwrap().unwrap(), run);
    let big_text = "x".repeat(600_000);
    let payload = json!({
        "value": {"text": big_text, "json": {"items": [1, 2, 3], "ok": true}},
        "signal": {"kind": "value"}
    });
    let checkpoint = Checkpoint::new(run.id.clone(), 1, CheckpointKind::AgentTurn, payload.clone(), 1100)
        .with_node("n0")
        .with_round("r1")
        .with_attempt("large-attempt");
    store.append_checkpoint(checkpoint.clone()).unwrap();
    let loaded = store.load_checkpoints(&run.id).unwrap();
    assert_eq!(loaded, vec![checkpoint]);
    assert_eq!(loaded[0].payload["value"]["text"].as_str().unwrap().len(), 600_000);
    let delivery = FlowDelivery::edge(run.id.clone(), Some(RoundId::from("r1")), "e0", payload, 1200);
    assert_eq!(store.save_delivery(&delivery).unwrap(), delivery);
    assert_eq!(store.list_deliveries(&run.id).unwrap(), vec![delivery]);
}

#[test]
fn deleting_workspace_cascades_workflow_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cascade.db");
    let mut store = SqliteStore::open(&path).unwrap();
    let ws = store.create_workspace("D:/cascade", "Cascade", true).unwrap();
    let graph = demo_graph();
    store.save_graph(&ws.id, 0, &graph).unwrap();
    let run = Run::new("run-cascade", &ws.id, graph, 1000);
    store.create_run(run.clone()).unwrap();
    let checkpoint =
        Checkpoint::new(run.id.clone(), 1, CheckpointKind::Dispatch, json!({"targets": ["研究员"]}), 1100)
            .with_node("dispatch")
            .with_round("r1")
            .with_attempt("dispatch-attempt");
    let delivery = FlowDelivery::dispatch(
        run.id.clone(),
        Some(RoundId::from("r1")),
        "研究员",
        json!({"prompt": "go"}),
        1100,
    );
    store.append_checkpoint_with_projections(checkpoint, vec![delivery]).unwrap();
    store.delete_workspace(&ws.id).unwrap();
    assert!(store.load_flow_map(&ws.id).unwrap().is_none());
    assert!(store.load_run(&run.id).unwrap().is_none());
    assert!(store.list_runs().unwrap().is_empty());
    assert_eq!(store.load_checkpoints(&run.id).unwrap_err().code(), "not_found");
    assert_eq!(store.list_deliveries(&run.id).unwrap_err().code(), "not_found");
    assert_eq!(store.list_node_attempts(&run.id).unwrap_err().code(), "not_found");
    drop(store);
    let conn = Connection::open(&path).unwrap();
    for table in ["flow_maps", "flow_runs", "flow_checkpoints", "flow_deliveries", "flow_node_attempts"] {
        let count: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0, "table {table} should be empty after cascade");
    }
}

#[test]
fn all_checkpoint_kinds_roundtrip_and_delivery_helpers_accept_id_refs() {
    let mut store = SqliteStore::open(":memory:").unwrap();
    let ws = store.create_workspace("D:/kinds", "Kinds", true).unwrap();
    let run = Run::new("run-kinds", &ws.id, demo_graph(), 1000);
    store.create_run(run.clone()).unwrap();
    let kinds = [
        CheckpointKind::AgentTurn,
        CheckpointKind::Dispatch,
        CheckpointKind::PromptDelivery,
        CheckpointKind::Merge,
        CheckpointKind::Judge,
        CheckpointKind::LoaderContribution,
        CheckpointKind::PluginResult,
    ];
    let mut expected = Vec::new();
    for (index, kind) in kinds.iter().enumerate() {
        let checkpoint = Checkpoint::new(
            run.id.clone(),
            (index + 1) as u64,
            *kind,
            json!({"index": index}),
            1000 + index as i64,
        )
        .with_node("leader")
        .with_round("r1")
        .with_attempt(format!("attempt-{index}"));
        store.append_checkpoint(checkpoint.clone()).unwrap();
        expected.push(checkpoint);
    }
    assert_eq!(store.load_checkpoints(&run.id).unwrap(), expected);
    for (index, kind) in kinds.iter().enumerate() {
        let found = store
            .load_checkpoint_for_attempt(&run.id, *kind, &AttemptId::from(format!("attempt-{index}")))
            .unwrap()
            .unwrap();
        assert_eq!(found.kind, *kind);
        assert_eq!(found.payload["index"], json!(index));
    }
    let states = store.list_node_states(&run.id).unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].status, NodeRunStatus::Completed);
    assert_eq!(states[0].attempt_id, Some(AttemptId::from(format!("attempt-{}", kinds.len() - 1))));

    let d = FlowDelivery::dispatch(&run.id, Some(RoundId::from("r1")), "A", json!("x"), 2000);
    assert_eq!(d.run_id, run.id);
    let e = FlowDelivery::edge(&run.id, Some(RoundId::from("r1")), "e1", json!("x"), 2001);
    assert_eq!(e.edge_id, Some(EdgeId::from("e1")));
    let a = FlowDelivery::attempt(
        &run.id,
        Some(RoundId::from("r1")),
        "a1",
        Some(NodeId::from("leader")),
        json!("x"),
        2002,
    );
    assert_eq!(a.attempt_id, Some(AttemptId::from("a1")));
    store.save_delivery(&d).unwrap();
    store.save_delivery(&e).unwrap();
    store.save_delivery(&a).unwrap();
    assert_eq!(store.list_deliveries(&run.id).unwrap().len(), 3);
}

#[test]
fn flow_repository_trait_object_exercises_all_port_methods() {
    let store = SqliteStore::open(":memory:").unwrap();
    let ws = store.create_workspace("D:/trait", "Trait", true).unwrap();
    let mut repo: Box<dyn FlowRepository> = Box::new(store);
    let graph = demo_graph();
    assert_eq!(repo.save_graph(&ws.id, 0, &graph).unwrap(), 1);
    assert_eq!(repo.load_graph(&ws.id).unwrap().unwrap().revision, 1);
    let run = Run::new("run-trait", &ws.id, graph, 1000);
    repo.create_run(run.clone()).unwrap();
    assert_eq!(repo.load_run(&run.id).unwrap().unwrap(), run);
    assert_eq!(repo.active_run(&ws.id).unwrap().unwrap().id, run.id);
    let mut paused = run.clone();
    paused.status = RunStatus::Paused;
    paused.reason = Some("暂停".into());
    paused.updated_at = 1100;
    repo.save_run(&paused).unwrap();
    assert_eq!(repo.load_run(&run.id).unwrap().unwrap().status, RunStatus::Paused);
    let checkpoint =
        Checkpoint::new(run.id.clone(), 1, CheckpointKind::AgentTurn, json!({"output": "trait"}), 1200)
            .with_node("leader")
            .with_attempt("trait-attempt");
    repo.append_checkpoint(checkpoint.clone()).unwrap();
    assert_eq!(repo.load_checkpoints(&run.id).unwrap(), vec![checkpoint]);
}
