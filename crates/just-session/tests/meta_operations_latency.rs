use std::time::Instant;

use just_session::{KernelSupervisor, SessionOrchestrator};
use just_settings::SettingsService;
use just_store::SqliteStore;

#[test]
fn metadata_operations_stay_fast_with_large_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(dir.path().join("db.sqlite")).unwrap();
    let settings = SettingsService::new(store.clone());
    let supervisor = KernelSupervisor::new(store.clone(), settings.clone(), dir.path());
    let orchestrator = SessionOrchestrator::new_native(store.clone(), settings, supervisor);
    let workspace =
        store.create_workspace(dir.path().join("ws").to_string_lossy().as_ref(), "ws", true).unwrap();
    let conversation = orchestrator.create_conversation(Some(&workspace.id), "c1").unwrap();

    // 构造大体积持久化会话状态：2MB 正文 + 2000 条原始事件。
    let entries: Vec<serde_json::Value> = (0..200)
        .map(|i| {
            serde_json::json!({
                "kind": "user",
                "id": format!("u{i}"),
                "turn_id": i,
                "text": "x".repeat(10_000),
                "at_ms": 1
            })
        })
        .collect();
    let timeline_events: Vec<serde_json::Value> =
        (0..2000).map(|i| serde_json::json!({"at_ms": i, "raw": {"payload": "y".repeat(500)}})).collect();
    let persisted = serde_json::json!({
        "entries": entries,
        "next_entry_seq": 200,
        "next_turn_seq": 200,
        "next_event_seq": 2000,
        "journal": [],
        "reports": [],
        "timeline_events": timeline_events,
        "updated_at": 1
    });
    store
        .set_app_setting_versioned(&format!("session.state.{}", conversation.id), &persisted.to_string(), 1)
        .unwrap();
    // 触发 ensure_session 加载，模拟已打开过的会话。
    let _ = orchestrator.snapshot(&conversation.id).unwrap();

    let started = Instant::now();
    orchestrator.set_conversation_pinned(&conversation.id, true).unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    assert!(elapsed_ms < 80, "置顶不应重写整份会话状态，实际耗时 {elapsed_ms}ms");
    orchestrator.set_conversation_pinned(&conversation.id, false).unwrap();

    let started = Instant::now();
    orchestrator.set_conversation_archived(&conversation.id, true).unwrap();
    let archive_elapsed_ms = started.elapsed().as_millis();
    assert!(archive_elapsed_ms < 80, "归档不应重写整份会话状态，实际耗时 {archive_elapsed_ms}ms");
    orchestrator.set_conversation_archived(&conversation.id, false).unwrap();

    let started = Instant::now();
    orchestrator.delete_conversation(&conversation.id).unwrap();
    let delete_elapsed_ms = started.elapsed().as_millis();
    assert!(delete_elapsed_ms < 250, "删除空闲会话不应长时间等待或重写历史，实际耗时 {delete_elapsed_ms}ms");
}
