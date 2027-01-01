//! JA-25 store 层测试：工作区外观/目录/注册删除、会话未读/状态点/移动。

use std::fs;

use just_contracts::{ConversationOrigin, TaskStatus, TurnOutcome};
use just_store::SqliteStore;

fn memory_store() -> SqliteStore {
    SqliteStore::open(":memory:").expect("open in-memory store")
}

#[test]
fn workspace_color_icon_validate_normalize_and_reset() {
    let store = memory_store();
    let ws = store.create_workspace("D:/work/appearance", "外观", true).unwrap();
    assert_eq!(ws.color, None);
    assert_eq!(ws.icon, None);

    let colored = store.set_workspace_color(&ws.id, Some("#0a1b2c")).unwrap();
    assert_eq!(colored.color.as_deref(), Some("#0A1B2C"));
    let icon = store.set_workspace_icon(&ws.id, Some("folder-open")).unwrap();
    assert_eq!(icon.icon.as_deref(), Some("folder-open"));
    assert_eq!(icon.color.as_deref(), Some("#0A1B2C"));

    let err = store.set_workspace_color(&ws.id, Some("red")).unwrap_err();
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(store.get_workspace(&ws.id).unwrap().color.as_deref(), Some("#0A1B2C"));
    for bad in ["Upper", "with space", "under_score", "emoji😀"] {
        let err = store.set_workspace_icon(&ws.id, Some(bad)).unwrap_err();
        assert_eq!(err.code(), "invalid_input", "{bad}");
    }
    let too_long = "a".repeat(65);
    assert_eq!(store.set_workspace_icon(&ws.id, Some(&too_long)).unwrap_err().code(), "invalid_input");
    assert_eq!(store.get_workspace(&ws.id).unwrap().icon.as_deref(), Some("folder-open"));

    // 空串图标归一为 None；None 颜色清除。
    let cleared_icon = store.set_workspace_icon(&ws.id, Some("   ")).unwrap();
    assert_eq!(cleared_icon.icon, None);
    let cleared_color = store.set_workspace_color(&ws.id, None).unwrap();
    assert_eq!(cleared_color.color, None);
    assert_eq!(cleared_color.icon, None);

    store.set_workspace_color(&ws.id, Some("#ABCDEF")).unwrap();
    store.set_workspace_icon(&ws.id, Some("bot")).unwrap();
    let reset = store.reset_workspace_appearance(&ws.id).unwrap();
    assert_eq!(reset.color, None);
    assert_eq!(reset.icon, None);
    assert_eq!(reset.display_name, "外观");
    assert_eq!(store.reset_workspace_appearance("missing").unwrap_err().code(), "not_found");

    // 全量更新也会规范化/校验。
    let mut full = store.get_workspace(&ws.id).unwrap();
    full.color = Some("# ff00aa".replace(" ", ""));
    full.icon = Some("Camera".to_owned());
    assert_eq!(store.update_workspace(&full).unwrap_err().code(), "invalid_input");
    full.icon = Some("camera".to_owned());
    let updated = store.update_workspace(&full).unwrap();
    assert_eq!(updated.color.as_deref(), Some("#FF00AA"));
    assert_eq!(updated.icon.as_deref(), Some("camera"));
}

#[test]
fn workspace_directory_update_keeps_conversations_tasks_maps_and_defaults() {
    let mut store = memory_store();
    let ws = store.create_workspace("D:/work/old-dir", "项目", true).unwrap();
    let conv = store.new_conversation(Some(&ws.id), "保留的对话", ConversationOrigin::Main).unwrap();
    store.create_task(&conv.id, None, "保留的任务", TaskStatus::Pending, 0, 0, "", "").unwrap();
    store.save_graph(&ws.id, 0, &just_flow_core::WorkflowDocument::new()).unwrap();
    store.set_app_setting("settings.prompts.workspace_default.test", "\"pi-default\"").unwrap();

    let moved = store.set_workspace_directory(&ws.id, "D:/work/new-dir").unwrap();
    assert_eq!(moved.path, "D:/work/new-dir");
    assert_eq!(moved.id, ws.id);
    assert_eq!(store.get_workspace(&ws.id).unwrap().path, "D:/work/new-dir");
    let kept_conv = store.get_conversation(&conv.id).unwrap();
    assert_eq!(kept_conv.workspace_id.as_deref(), Some(ws.id.as_str()));
    assert_eq!(kept_conv.title, "保留的对话");
    let tasks = store.list_tasks(&conv.id).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "保留的任务");
    assert_eq!(tasks[0].done, 0);
    let graph = store.load_graph(&ws.id).unwrap().expect("工作流地图保留");
    assert_eq!(graph.revision, 1);
    assert_eq!(
        store.get_app_setting_optional("settings.prompts.workspace_default.test").unwrap().unwrap().value,
        "\"pi-default\""
    );
    assert_eq!(store.list_main_conversations(Some(&ws.id)).unwrap().len(), 1);

    // 改成另一个已有工作区的路径：结构化 Conflict，且包含已有工作区信息。
    let other = store.create_workspace("D:/work/other-dir", "另一个", true).unwrap();
    let err = store.set_workspace_directory(&ws.id, "D:/work/other-dir").unwrap_err();
    assert_eq!(err.code(), "conflict");
    assert!(err.message().contains("另一个"), "unexpected: {err}");
    assert!(err.message().contains(&other.id), "unexpected: {err}");
    assert_eq!(store.get_workspace(&ws.id).unwrap().path, "D:/work/new-dir");
    // 同一工作区重复设置自己的路径是幂等的。
    assert_eq!(store.set_workspace_directory(&ws.id, "D:/work/new-dir").unwrap().path, "D:/work/new-dir");
    assert_eq!(store.set_workspace_directory(&ws.id, "  ").unwrap_err().code(), "invalid_input");
}

#[test]
fn workspace_directory_conflict_is_case_insensitive_on_windows() {
    if !cfg!(windows) {
        return;
    }
    let store = memory_store();
    let a = store.create_workspace("D:/Work/Proj", "A", true).unwrap();
    store.create_workspace("D:/Work/Other", "B", true).unwrap();
    let err = store.set_workspace_directory(&a.id, "d:/work/other").unwrap_err();
    assert_eq!(err.code(), "conflict");
}

#[test]
fn delete_workspace_registration_never_touches_disk_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project-dir");
    fs::create_dir_all(root.join("nested")).unwrap();
    fs::write(root.join("nested").join("keep.txt"), "保留").unwrap();
    let store = memory_store();
    let ws = store.create_workspace(root.to_string_lossy().as_ref(), "磁盘保护", true).unwrap();
    let conv = store.new_conversation(Some(&ws.id), "级联对话", ConversationOrigin::Main).unwrap();
    store.delete_workspace_registration(&ws.id).unwrap();
    assert_eq!(store.get_workspace(&ws.id).unwrap_err().code(), "not_found");
    assert_eq!(store.get_conversation(&conv.id).unwrap_err().code(), "not_found");
    assert_eq!(store.delete_workspace_registration(&ws.id).unwrap_err().code(), "not_found");
    assert!(root.is_dir(), "项目目录必须保留");
    assert_eq!(fs::read_to_string(root.join("nested").join("keep.txt")).unwrap(), "保留");
}

#[test]
fn conversation_unread_and_last_turn_outcome_persist_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.db");
    let ws_id;
    let conv_id;
    {
        let store = SqliteStore::open(&path).unwrap();
        let ws = store.create_workspace("D:/work/state", "状态", true).unwrap();
        ws_id = ws.id;
        let conv = store.new_conversation(Some(&ws_id), "状态点", ConversationOrigin::Main).unwrap();
        conv_id = conv.id;
        assert!(!conv.unread);
        assert_eq!(conv.last_turn_outcome, None);
        let unread = store.set_conversation_unread(&conv_id, true).unwrap();
        assert!(unread.unread);
        for outcome in [
            TurnOutcome::Completed,
            TurnOutcome::Failed,
            TurnOutcome::Interrupted,
            TurnOutcome::Aborted,
            TurnOutcome::WaitingForInteraction,
        ] {
            let updated = store.set_conversation_last_turn_outcome(&conv_id, Some(outcome)).unwrap();
            assert_eq!(updated.last_turn_outcome, Some(outcome));
            assert!(updated.unread, "改状态点不能清未读");
            assert_eq!(store.get_conversation(&conv_id).unwrap().last_turn_outcome, Some(outcome));
        }
        assert_eq!(
            store
                .set_conversation_last_turn_outcome(&conv_id, Some(TurnOutcome::Running))
                .unwrap_err()
                .code(),
            "invalid_input"
        );
        let cleared = store.set_conversation_last_turn_outcome(&conv_id, None).unwrap();
        assert_eq!(cleared.last_turn_outcome, None);
        store.set_conversation_last_turn_outcome(&conv_id, Some(TurnOutcome::Aborted)).unwrap();
    }
    let reopened = SqliteStore::open(&path).unwrap();
    let conv = reopened.get_conversation(&conv_id).unwrap();
    assert!(conv.unread);
    assert_eq!(conv.last_turn_outcome, Some(TurnOutcome::Aborted));
    assert!(!reopened.set_conversation_unread(&conv_id, false).unwrap().unread);
    let listed = reopened.list_main_conversations(Some(&ws_id)).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].last_turn_outcome, Some(TurnOutcome::Aborted));
    assert!(!listed[0].unread);
}

#[test]
fn move_conversation_preserves_metadata_tasks_side_relations_and_flow_maps() {
    let mut store = memory_store();
    let source_ws = store.create_workspace("D:/work/source", "源", true).unwrap();
    let target_ws = store.create_workspace("D:/work/target", "目标", true).unwrap();
    let conv = store.new_conversation(Some(&source_ws.id), "要移动的会话", ConversationOrigin::Main).unwrap();
    store.set_conversation_pinned(&conv.id, true).unwrap();
    store.set_conversation_archived(&conv.id, true).unwrap();
    store.set_conversation_unread(&conv.id, true).unwrap();
    store.set_conversation_last_turn_outcome(&conv.id, Some(TurnOutcome::Completed)).unwrap();
    store.create_task(&conv.id, None, "跟着会话", TaskStatus::InProgress, 1, 2, "", "").unwrap();
    let side = store
        .new_conversation(
            Some(&source_ws.id),
            "侧边",
            ConversationOrigin::Side { origin_conversation_id: conv.id.clone(), after_entry_id: None },
        )
        .unwrap();
    store.save_graph(&source_ws.id, 0, &just_flow_core::WorkflowDocument::new()).unwrap();
    store.save_graph(&target_ws.id, 0, &just_flow_core::WorkflowDocument::new()).unwrap();
    store.set_app_setting(&format!("session.state.{}", conv.id), "\"persisted\"").unwrap();

    let moved = store.move_conversation_to_workspace(&conv.id, &target_ws.id).unwrap();
    assert_eq!(moved.workspace_id.as_deref(), Some(target_ws.id.as_str()));
    assert!(moved.pinned && moved.archived && moved.unread);
    assert_eq!(moved.last_turn_outcome, Some(TurnOutcome::Completed));
    assert_eq!(moved.origin, ConversationOrigin::Main);
    assert_eq!(moved.title, "要移动的会话");
    assert!(store.list_main_conversations(Some(&source_ws.id)).unwrap().is_empty());
    let listed = store.list_main_conversations(Some(&target_ws.id)).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, conv.id);
    assert_eq!(store.list_tasks(&conv.id).unwrap().len(), 1);
    assert_eq!(
        store.get_app_setting_optional(&format!("session.state.{}", conv.id)).unwrap().unwrap().value,
        "\"persisted\""
    );
    // 侧边对话关系仍按对话 id 解析，主对话行没有被替换。
    let side_after = store.get_conversation(&side.id).unwrap();
    match side_after.origin {
        ConversationOrigin::Side { origin_conversation_id, .. } => {
            assert_eq!(origin_conversation_id, conv.id)
        }
        other => panic!("unexpected origin: {other:?}"),
    }
    // 工作流地图两张都还在，不删任何图。
    assert!(store.load_graph(&source_ws.id).unwrap().is_some());
    assert!(store.load_graph(&target_ws.id).unwrap().is_some());

    // 目标工作区不存在 / 会话不存在 → 结构化 NotFound。
    assert_eq!(store.move_conversation_to_workspace(&conv.id, "ws-missing").unwrap_err().code(), "not_found");
    assert_eq!(
        store.move_conversation_to_workspace("conv-missing", &target_ws.id).unwrap_err().code(),
        "not_found"
    );
    assert_eq!(store.move_conversation_to_workspace(&conv.id, "  ").unwrap_err().code(), "invalid_input");
    assert_eq!(
        store.get_conversation(&conv.id).unwrap().workspace_id.as_deref(),
        Some(target_ws.id.as_str())
    );
}
