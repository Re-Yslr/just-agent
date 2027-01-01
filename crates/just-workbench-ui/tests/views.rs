use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use just_contracts::{ServiceError, ServiceResult, Task, TaskStatus};
use just_ui::motion::MotionSpeed;
use just_workbench::{
    NewTask, ParentChange, TaskPatch, TimelineEntry, TimelineEventInput, TimelineFilter, TimelinePhase,
    project_timeline,
};
use just_workbench_ui::{
    NoopWorkbenchHost, SidechatMessage, SidechatPanel, SidechatRole, TaskBoard, TaskBoardMode, Timeline,
    WorkbenchHost,
};
use serde_json::Value;

#[derive(Clone, Default)]
struct FakeHost {
    inner: Arc<FakeHostInner>,
}

#[derive(Default)]
struct FakeHostInner {
    tasks: Mutex<Vec<Task>>,
    next_id: AtomicUsize,
    created: Mutex<Vec<NewTask>>,
    updated: Mutex<Vec<(String, TaskPatch)>>,
    deleted: Mutex<Vec<String>>,
    reloads: Mutex<Vec<String>>,
    sent: Mutex<Vec<(String, String)>>,
    saved: Mutex<Vec<String>>,
}

impl FakeHost {
    fn set_tasks(&self, tasks: Vec<Task>) {
        *self.inner.tasks.lock().unwrap() = tasks;
    }

    fn tasks(&self) -> Vec<Task> {
        self.inner.tasks.lock().unwrap().clone()
    }
}

impl WorkbenchHost for FakeHost {
    fn create_task(&self, draft: &NewTask) -> ServiceResult<Task> {
        self.inner.created.lock().unwrap().push(draft.clone());
        let sequence = self.inner.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let task = Task {
            id: format!("task-new-{sequence}"),
            conversation_id: draft.conversation_id.clone(),
            parent_id: draft.parent_id.clone(),
            title: draft.title.clone(),
            status: draft.status,
            done: draft.done,
            total: draft.total,
            note: draft.note.clone(),
            details: draft.details.clone(),
            created_at: 1_000 + sequence as i64,
            updated_at: 1_000 + sequence as i64,
        };
        self.inner.tasks.lock().unwrap().push(task.clone());
        Ok(task)
    }

    fn update_task(&self, task_id: &str, patch: &TaskPatch) -> ServiceResult<Task> {
        let mut tasks = self.inner.tasks.lock().unwrap();
        let task = tasks
            .iter_mut()
            .find(|task| task.id == task_id)
            .ok_or_else(|| ServiceError::not_found(format!("找不到任务 {task_id}")))?;
        if let Some(title) = &patch.title {
            task.title = title.clone();
        }
        if let Some(status) = patch.status {
            task.status = status;
        }
        if let Some(done) = patch.done {
            task.done = done;
        }
        if let Some(total) = patch.total {
            task.total = total;
        }
        if let Some(note) = &patch.note {
            task.note = note.clone();
        }
        if let Some(details) = &patch.details {
            task.details = details.clone();
        }
        match &patch.parent {
            ParentChange::Keep => {}
            ParentChange::Clear => task.parent_id = None,
            ParentChange::Set(parent) => task.parent_id = Some(parent.clone()),
        }
        task.updated_at += 1;
        let updated = task.clone();
        drop(tasks);
        self.inner.updated.lock().unwrap().push((task_id.to_owned(), patch.clone()));
        Ok(updated)
    }

    fn delete_task(&self, task_id: &str) -> ServiceResult<()> {
        let mut tasks = self.inner.tasks.lock().unwrap();
        if !tasks.iter().any(|task| task.id == task_id) {
            return Err(ServiceError::not_found(format!("找不到任务 {task_id}")));
        }
        let mut removed = std::collections::HashSet::new();
        removed.insert(task_id.to_owned());
        loop {
            let before = removed.len();
            for task in tasks.iter() {
                if let Some(parent) = &task.parent_id {
                    if removed.contains(parent) {
                        removed.insert(task.id.clone());
                    }
                }
            }
            if removed.len() == before {
                break;
            }
        }
        tasks.retain(|task| !removed.contains(&task.id));
        drop(tasks);
        self.inner.deleted.lock().unwrap().push(task_id.to_owned());
        Ok(())
    }

    fn reload_tasks(&self, conversation_id: &str) -> ServiceResult<Vec<Task>> {
        self.inner.reloads.lock().unwrap().push(conversation_id.to_owned());
        Ok(self
            .inner
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|task| task.conversation_id == conversation_id)
            .cloned()
            .collect())
    }

    fn send_sidechat_message(&self, conversation_id: &str, text: &str) -> ServiceResult<()> {
        self.inner.sent.lock().unwrap().push((conversation_id.to_owned(), text.to_owned()));
        Ok(())
    }

    fn save_sidechat_as_main(&self, conversation_id: &str) -> ServiceResult<()> {
        self.inner.saved.lock().unwrap().push(conversation_id.to_owned());
        Ok(())
    }
}

fn fixture_tasks() -> Vec<Task> {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/tasks.json")).unwrap();
    serde_json::from_value(fixture["tasks"].clone()).unwrap()
}

fn fixture_timeline() -> Vec<TimelineEntry> {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/timeline_events.json")).unwrap();
    let conversation_id = fixture["conversation_id"].as_str().unwrap().to_owned();
    let events: Vec<TimelineEventInput> = fixture["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let at_ms = item["at_ms"].as_i64().unwrap();
            let mut input = TimelineEventInput::from_raw(at_ms, item["event"].clone());
            if let Some(message_id) = item.get("message_id").and_then(Value::as_str) {
                input = input.with_message_id(message_id);
            }
            input
        })
        .collect();
    project_timeline(conversation_id, &events)
}

#[test]
fn task_board_adds_edits_cycles_status_refreshes_and_deletes() {
    let host = FakeHost::default();
    let mut board = TaskBoard::new("conv-ui", Vec::new())
        .with_host(Arc::new(host.clone()))
        .with_mode(TaskBoardMode::Tree);
    assert_eq!(board.mode(), TaskBoardMode::Tree);
    assert_eq!(board.toggle_mode(), TaskBoardMode::Board);
    assert_eq!(board.mode(), TaskBoardMode::Board);
    assert_eq!(board.toggle_mode(), TaskBoardMode::Tree);

    let root = board.add_task_with_title("准备发布", None).unwrap();
    assert_eq!(root.title, "准备发布");
    assert_eq!(board.tasks().len(), 1);
    assert_eq!(board.nodes().len(), 1);
    assert_eq!(host.inner.created.lock().unwrap()[0].conversation_id, "conv-ui");

    let child = board.add_task_with_title("写测试", Some(&root.id)).unwrap();
    assert_eq!(board.tasks().len(), 2);
    assert_eq!(board.nodes()[0].children.len(), 1);
    assert_eq!(board.nodes()[0].children[0].task.id, child.id);

    let in_progress = board.cycle_status(&child.id).unwrap();
    assert_eq!(in_progress.status, TaskStatus::InProgress);
    assert_eq!(host.inner.updated.lock().unwrap().last().unwrap().1.status, Some(TaskStatus::InProgress));
    let blocked = board.cycle_status(&child.id).unwrap();
    assert_eq!(blocked.status, TaskStatus::Blocked);
    assert_eq!(host.inner.updated.lock().unwrap().last().unwrap().1.status, Some(TaskStatus::Blocked));
    let done = board.cycle_status(&child.id).unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    assert_eq!(done.done, done.total);
    let pending = board.cycle_status(&child.id).unwrap();
    assert_eq!(pending.status, TaskStatus::Pending);
    assert_eq!(pending.done, 0);

    assert!(board.begin_edit(&root.id));
    assert_eq!(board.editing_task_id(), Some(root.id.as_str()));
    let edited = board.submit_draft("  准备发布 v2  ").unwrap();
    assert_eq!(edited.title, "准备发布 v2");
    assert_eq!(board.editing_task_id(), None);
    assert_eq!(board.tasks().iter().find(|task| task.id == root.id).unwrap().title, "准备发布 v2");

    let mut external = host.tasks();
    external[0].note = "宿主侧更新".to_owned();
    host.set_tasks(external);
    board.refresh().unwrap();
    assert_eq!(host.inner.reloads.lock().unwrap().as_slice(), &["conv-ui".to_owned()]);
    assert_eq!(board.tasks()[0].note, "宿主侧更新");
    assert!(board.last_error().is_none());

    board.delete_task(&root.id).unwrap();
    assert!(board.tasks().is_empty());
    assert!(host.tasks().is_empty());
    assert_eq!(host.inner.deleted.lock().unwrap().as_slice(), std::slice::from_ref(&root.id));

    let mut empty_board = TaskBoard::new("conv-ui", Vec::new());
    let error = empty_board.add_task_with_title("没有宿主", None).unwrap_err();
    assert!(matches!(error, ServiceError::Unavailable { .. }));
    assert!(empty_board.last_error().unwrap().contains("未接入工作台宿主"));
    assert!(empty_board.add_task_with_title("   ", None).is_err());
}

#[test]
fn task_board_accepts_fixture_snapshot_and_reports_structure_errors() {
    let tasks = fixture_tasks();
    let mut board = TaskBoard::new("conv-fixture", tasks.clone());
    assert_eq!(board.tasks().len(), 5);
    assert_eq!(board.nodes().len(), 1);
    assert_eq!(board.summary().done, 5);
    assert_eq!(board.summary().total, 10);
    assert_eq!(board.summary().percent, 50);
    assert_eq!(board.summary().tasks, 5);
    assert_eq!(board.summary().completed_tasks, 1);
    assert!(board.structure_error().is_none());

    let mut broken = tasks;
    broken[0].parent_id = Some("task-extension-test".to_owned());
    board.set_tasks(broken);
    assert!(board.nodes().is_empty());
    assert!(board.structure_error().unwrap().contains("成环"));

    let noop = NoopWorkbenchHost;
    assert!(noop.create_task(&NewTask::new("c", "t")).is_err());
}

#[test]
fn timeline_view_filters_collapses_and_rebuilds_state() {
    let entries = fixture_timeline();
    let mut view = Timeline::new(entries.clone());
    assert_eq!(view.filter(), TimelineFilter::All);
    assert_eq!(view.filtered_entries().len(), 2);
    assert_eq!(view.entries().len(), 2);

    let thinking_id = view.entries()[0]
        .children
        .iter()
        .find(|entry| entry.phase == TimelinePhase::Thinking)
        .expect("fixture thinking")
        .id
        .clone();
    assert!(view.is_collapsed(&thinking_id), "thinking blocks start collapsed");
    assert!(!view.toggle_collapsed(&thinking_id));
    assert!(!view.is_collapsed(&thinking_id));
    assert!(view.toggle_collapsed(&thinking_id));
    assert!(view.is_collapsed(&thinking_id));

    let errors = view.set_filter(TimelineFilter::Errors);
    assert_eq!(errors, TimelineFilter::Errors);
    let error_entries = view.filtered_entries();
    assert_eq!(error_entries.len(), 1);
    assert_eq!(error_entries[0].children.len(), 2);
    assert_eq!(error_entries[0].children[1].phase, TimelinePhase::Error);

    view.set_filter(TimelineFilter::Files);
    let file_entries = view.filtered_entries();
    assert_eq!(file_entries.len(), 1);
    assert_eq!(file_entries[0].children.len(), 1);
    assert_eq!(file_entries[0].children[0].phase, TimelinePhase::FileChange);

    view.set_filter(TimelineFilter::All);
    let turn_id = view.entries()[0].id.clone();
    view.collapse_all();
    assert!(view.is_collapsed(&turn_id));
    assert!(view.is_collapsed(&thinking_id));
    view.expand_all();
    assert!(!view.is_collapsed(&turn_id));
    assert!(!view.is_collapsed(&thinking_id));

    view.toggle_collapsed(&thinking_id);
    let expanded = view.is_collapsed(&thinking_id);
    view.set_entries(entries);
    assert_eq!(view.is_collapsed(&thinking_id), expanded, "existing toggle survives refresh");
    view.set_entries(Vec::new());
    assert!(view.filtered_entries().is_empty());
}

#[test]
fn sidechat_panel_sends_bubbles_saves_as_main_and_reports_errors() {
    let host = FakeHost::default();
    let mut panel = SidechatPanel::new("side-ui", vec![SidechatMessage::assistant("我们先看这个问题")])
        .with_host(Arc::new(host.clone()));
    assert_eq!(panel.messages().len(), 1);
    assert_eq!(panel.messages()[0].role, SidechatRole::Assistant);
    assert!(!panel.is_saved_as_main());

    let error = panel.send_message("   ").unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(panel.last_error().unwrap().contains("消息不能为空"));
    assert!(host.inner.sent.lock().unwrap().is_empty());

    panel.send_message("  解释一下时间线  ").unwrap();
    assert_eq!(
        host.inner.sent.lock().unwrap().as_slice(),
        &[("side-ui".to_owned(), "解释一下时间线".to_owned())]
    );
    assert_eq!(panel.messages().len(), 2);
    assert_eq!(panel.messages()[1], SidechatMessage::user("解释一下时间线"));
    panel.receive_message(SidechatRole::Assistant, "时间线是按事件投影的");
    assert_eq!(panel.messages().len(), 3);
    assert_eq!(panel.messages()[2].role.label_zh(), "助手");

    panel.save_as_main().unwrap();
    assert!(panel.is_saved_as_main());
    assert_eq!(host.inner.saved.lock().unwrap().as_slice(), &["side-ui".to_owned()]);
    panel.save_as_main().unwrap();
    assert_eq!(host.inner.saved.lock().unwrap().len(), 1, "save is idempotent");

    let mut hostless = SidechatPanel::new("side-ui", Vec::new());
    let error = hostless.send_message("你好").unwrap_err();
    assert!(matches!(error, ServiceError::Unavailable { .. }));
    assert!(hostless.last_error().unwrap().contains("未接入工作台宿主"));
    assert!(hostless.save_as_main().is_err());
}

#[test]
fn workbench_view_transitions_have_final_states_and_respect_reduce_motion() {
    let tasks = fixture_tasks();
    let task_id = tasks[0].id.clone();
    let mut board = TaskBoard::new("conv-motion", tasks);
    let initial = board.transition_epoch();
    let spec = board.reveal_spec(MotionSpeed::Normal, 3.0).expect("motion enabled");
    assert_eq!(spec.duration_ms, 180);
    assert_eq!(spec.opacity_at(0.0), 0.0);
    assert_eq!(spec.offset_y_at(0.0), 3.0);
    assert_eq!(spec.opacity_at(1.0), 1.0);
    assert_eq!(spec.offset_y_at(1.0), 0.0);
    assert!(board.motion_enabled());
    board.toggle_mode();
    let after_mode = board.transition_epoch();
    assert!(after_mode > initial);
    assert!(board.begin_edit(&task_id));
    assert!(board.transition_epoch() > after_mode);
    let after_edit = board.transition_epoch();
    board.cancel_edit();
    assert!(board.transition_epoch() > after_edit);
    let board = board.with_reduce_motion(true);
    assert!(!board.motion_enabled());
    assert!(board.reveal_spec(MotionSpeed::Normal, 3.0).is_none());
    assert!(board.with_reduce_motion(false).reveal_spec(MotionSpeed::Fast, 0.0).is_some());

    let entries = fixture_timeline();
    let entry_id = entries[0].id.clone();
    let mut timeline = Timeline::new(entries);
    let initial = timeline.transition_epoch();
    let spec = timeline.reveal_spec(MotionSpeed::Fast, 0.0).expect("motion enabled");
    assert_eq!(spec.duration_ms, 120);
    assert_eq!(spec.opacity_at(1.0), 1.0);
    timeline.set_filter(TimelineFilter::Errors);
    assert!(timeline.transition_epoch() > initial);
    let after_filter = timeline.transition_epoch();
    timeline.toggle_collapsed(&entry_id);
    assert!(timeline.transition_epoch() > after_filter);
    let timeline = timeline.with_reduce_motion(true);
    assert!(!timeline.motion_enabled());
    assert!(timeline.reveal_spec(MotionSpeed::Normal, 3.0).is_none());
    assert!(timeline.with_reduce_motion(false).reveal_spec(MotionSpeed::Fast, 0.0).is_some());

    let mut sidechat = SidechatPanel::new("conv-motion", Vec::new());
    let spec = sidechat.reveal_spec(MotionSpeed::Fast, 2.0).expect("motion enabled");
    assert_eq!(spec.opacity_at(0.0), 0.0);
    assert_eq!(spec.offset_y_at(0.0), 2.0);
    assert_eq!(spec.opacity_at(1.0), 1.0);
    assert_eq!(spec.offset_y_at(1.0), 0.0);
    sidechat.receive_message(SidechatRole::User, "你好");
    assert_eq!(sidechat.messages().len(), 1);
    assert_eq!(sidechat.messages()[0].text, "你好");
    let sidechat = sidechat.with_reduce_motion(true);
    assert!(!sidechat.motion_enabled());
    assert!(sidechat.reveal_spec(MotionSpeed::Normal, 2.0).is_none());
    assert!(sidechat.with_reduce_motion(false).reveal_spec(MotionSpeed::Fast, 0.0).is_some());
}
