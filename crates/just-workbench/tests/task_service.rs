use just_contracts::{ConversationMeta, ServiceError, Task, TaskStatus};
use just_store::SqliteStore;
use just_workbench::{
    NewTask, ParentChange, TaskEventKind, TaskPatch, TaskProgress, TaskService, build_task_forest,
    summarize_tasks, would_create_cycle,
};
use serde_json::Value;

fn memory_store() -> SqliteStore {
    SqliteStore::open(":memory:").expect("open in-memory store")
}

fn main_conversation(store: &SqliteStore, title: &str) -> ConversationMeta {
    store.new_conversation(None, title, Default::default()).expect("create main conversation")
}

#[test]
fn task_crud_publishes_subscribable_change_events() {
    let store = memory_store();
    let conversation = main_conversation(&store, "任务事件");
    let service = TaskService::new(store);
    let events = service.subscribe();

    let root = service
        .create(NewTask::new(&conversation.id, "准备发布").with_progress(0, 3).with_note("初始"))
        .expect("create root");
    assert_eq!(root.conversation_id, conversation.id);
    assert_eq!(root.status, TaskStatus::Pending);
    assert_eq!(root.created_at, root.updated_at);
    let event = events.try_recv().expect("created event");
    assert_eq!(event.kind, TaskEventKind::Created);
    assert_eq!(event.task_id, root.id);
    assert_eq!(event.previous_status, None);
    assert_eq!(event.new_status, Some(TaskStatus::Pending));
    assert!(event.status_changed);
    assert_eq!(event.at_ms, root.updated_at);
    assert_eq!(event.task, root);

    let child = service
        .create(
            NewTask::new(&conversation.id, "写测试")
                .with_parent(&root.id)
                .with_status(TaskStatus::InProgress)
                .with_progress(1, 2)
                .with_details("覆盖任务事件"),
        )
        .expect("create child");
    assert_eq!(child.parent_id.as_deref(), Some(root.id.as_str()));
    let event = events.try_recv().expect("child created event");
    assert_eq!(event.kind, TaskEventKind::Created);
    assert_eq!(event.new_status, Some(TaskStatus::InProgress));

    let updated = service
        .update(&child.id, TaskPatch::new().status(TaskStatus::Done).progress(2, 2).note("完成"))
        .expect("update child");
    assert_eq!(updated.status, TaskStatus::Done);
    assert_eq!(updated.done, 2);
    assert_eq!(updated.total, 2);
    assert_eq!(updated.note, "完成");
    let event = events.try_recv().expect("updated event");
    assert_eq!(event.kind, TaskEventKind::Updated);
    assert_eq!(event.previous_status, Some(TaskStatus::InProgress));
    assert_eq!(event.new_status, Some(TaskStatus::Done));
    assert!(event.status_changed);
    assert_eq!(event.task, updated);
    assert_eq!(event.at_ms, updated.updated_at);

    let note_only = service.update(&child.id, TaskPatch::new().note("补充说明")).expect("update note");
    assert_eq!(note_only.status, TaskStatus::Done);
    let event = events.try_recv().expect("note updated event");
    assert!(!event.status_changed);
    assert_eq!(event.previous_status, Some(TaskStatus::Done));
    assert_eq!(event.new_status, Some(TaskStatus::Done));

    let listed = service.list(&conversation.id).expect("list");
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|task| task.id == root.id));
    assert!(listed.iter().any(|task| task.id == child.id));
    assert_eq!(service.list_all().expect("list all").len(), 2);
    assert_eq!(service.get(&root.id).expect("get root").title, "准备发布");

    service.delete(&root.id).expect("delete root");
    let event = events.try_recv().expect("deleted event");
    assert_eq!(event.kind, TaskEventKind::Deleted);
    assert_eq!(event.previous_status, Some(TaskStatus::Pending));
    assert_eq!(event.new_status, None);
    assert!(event.status_changed);
    assert_eq!(event.task.id, root.id);
    let child_event = events.try_recv().expect("cascade child deleted event");
    assert_eq!(child_event.kind, TaskEventKind::Deleted);
    assert_eq!(child_event.task_id, child.id);
    assert_eq!(child_event.task.parent_id.as_deref(), Some(root.id.as_str()));
    assert_eq!(child_event.previous_status, Some(TaskStatus::Done));
    assert_eq!(child_event.new_status, None);
    assert!(child_event.status_changed);
    assert!(matches!(service.get(&root.id).unwrap_err(), ServiceError::NotFound { .. }));
    assert!(service.get(&child.id).is_err(), "child must cascade with root");
    assert!(service.list(&conversation.id).unwrap().is_empty());
}

#[test]
fn cycle_and_cross_conversation_parent_are_rejected_without_corrupting_tree() {
    let store = memory_store();
    let conversation = main_conversation(&store, "环检测");
    let other_conversation = main_conversation(&store, "另一个对话");
    let service = TaskService::new(store);

    let root = service.create(NewTask::new(&conversation.id, "根")).expect("root");
    let child = service.create(NewTask::new(&conversation.id, "子").with_parent(&root.id)).expect("child");
    let grandchild =
        service.create(NewTask::new(&conversation.id, "孙").with_parent(&child.id)).expect("grandchild");

    let tasks = service.list(&conversation.id).expect("list tasks");
    assert!(would_create_cycle(&tasks, &root.id, Some(&grandchild.id)));
    assert!(would_create_cycle(&tasks, &child.id, Some(&child.id)));
    assert!(!would_create_cycle(&tasks, &grandchild.id, Some(&root.id)));
    assert!(!would_create_cycle(&tasks, &grandchild.id, None));

    let error = service
        .update(&root.id, TaskPatch::new().parent(ParentChange::Set(grandchild.id.clone())))
        .unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(error.message().contains("成环"));
    assert_eq!(service.get(&root.id).unwrap().parent_id, None);

    let error =
        service.update(&child.id, TaskPatch::new().parent(ParentChange::Set(child.id.clone()))).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(error.message().contains("成环"));

    let other = service.create(NewTask::new(&other_conversation.id, "其他对话任务")).expect("other task");
    let error =
        service.update(&grandchild.id, TaskPatch::new().parent(ParentChange::Set(other.id))).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert_eq!(service.get(&grandchild.id).unwrap().parent_id.as_deref(), Some(child.id.as_str()));

    let moved = service
        .update(&grandchild.id, TaskPatch::new().parent(ParentChange::Set(root.id.clone())))
        .expect("cycle-free reparent");
    assert_eq!(moved.parent_id.as_deref(), Some(root.id.as_str()));
}

#[test]
fn task_tree_rolls_up_progress_including_nested_children() {
    let store = memory_store();
    let conversation = main_conversation(&store, "进度汇总");
    let service = TaskService::new(store);

    let root = service.create(NewTask::new(&conversation.id, "根").with_progress(1, 2)).expect("root");
    let child_a = service
        .create(
            NewTask::new(&conversation.id, "子 A")
                .with_parent(&root.id)
                .with_status(TaskStatus::InProgress)
                .with_progress(1, 3),
        )
        .expect("child a");
    let child_b = service
        .create(
            NewTask::new(&conversation.id, "子 B")
                .with_parent(&root.id)
                .with_status(TaskStatus::Done)
                .with_progress(1, 1),
        )
        .expect("child b");
    service
        .create(NewTask::new(&conversation.id, "孙").with_parent(&child_a.id).with_progress(2, 3))
        .expect("grandchild");

    let forest = service.tree(&conversation.id).expect("tree");
    assert_eq!(forest.len(), 1);
    let root_node = &forest[0];
    assert_eq!(root_node.task.id, root.id);
    assert_eq!(root_node.children.len(), 2);
    assert_eq!(root_node.children[0].task.id, child_a.id);
    assert_eq!(root_node.children[0].children.len(), 1);
    assert_eq!(root_node.children[1].task.id, child_b.id);
    assert_eq!(
        root_node.progress,
        TaskProgress { done: 5, total: 9, percent: 55, tasks: 4, completed_tasks: 1 }
    );
    assert_eq!(
        root_node.children[0].progress,
        TaskProgress { done: 3, total: 6, percent: 50, tasks: 2, completed_tasks: 0 }
    );
    assert_eq!(service.summary(&conversation.id).unwrap(), root_node.progress);
}

#[test]
fn fixture_tasks_build_a_valid_tree_and_are_deterministic() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/tasks.json")).unwrap();
    let tasks: Vec<Task> = serde_json::from_value(fixture["tasks"].clone()).unwrap();
    assert_eq!(tasks.len(), 5);
    let forest = build_task_forest(&tasks).expect("valid fixture tree");
    assert_eq!(forest.len(), 1);
    let root = &forest[0];
    assert_eq!(root.task.id, "task-root");
    assert_eq!(root.children.len(), 3);
    assert_eq!(root.children[0].task.id, "task-timeline");
    assert_eq!(root.progress, TaskProgress { done: 5, total: 10, percent: 50, tasks: 5, completed_tasks: 1 });
    assert_eq!(summarize_tasks(&tasks), root.progress);
    assert_eq!(build_task_forest(&tasks).unwrap(), forest);
}

#[test]
fn pure_tree_builder_rejects_cycles_and_missing_parents() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/tasks.json")).unwrap();
    let tasks: Vec<Task> = serde_json::from_value(fixture["tasks"].clone()).unwrap();

    let mut cyclic = tasks.clone();
    cyclic[0].parent_id = Some("task-extension-test".to_owned());
    let error = build_task_forest(&cyclic).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(error.message().contains("成环"));

    let mut missing = tasks.clone();
    missing[1].parent_id = Some("task-does-not-exist".to_owned());
    let error = build_task_forest(&missing).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(error.message().contains("不存在"));

    let mut cross_conversation = tasks;
    cross_conversation[4].conversation_id = "conv-other".to_owned();
    let error = build_task_forest(&cross_conversation).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(error.message().contains("同一对话"));
}
