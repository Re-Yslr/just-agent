//! 任务服务：把 just-store 的任务表包装成带树结构、进度汇总与可订阅变更事件的领域服务。
//!
//! 不直接写 SQL、不修改 schema；所有持久化都走 `just_store::SqliteStore` 的 task API。
//! 纯逻辑（环检测、森林构建、进度汇总）同时以自由函数公开，便于无数据库测试与复用。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{ServiceError, ServiceResult, Task, TaskStatus, Timestamp};
use just_store::SqliteStore;

/// 新建任务的输入。默认状态为 `Pending`，计数为 `0/0`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTask {
    /// 所属对话。
    pub conversation_id: String,
    /// 可选父任务 id；必须在同一对话内。
    pub parent_id: Option<String>,
    /// 任务标题（非空）。
    pub title: String,
    /// 初始状态。
    pub status: TaskStatus,
    /// 已完成量。
    pub done: usize,
    /// 总量。
    pub total: usize,
    /// 简短备注。
    pub note: String,
    /// 详细说明。
    pub details: String,
}

impl NewTask {
    /// 用对话 id 与标题创建草稿，其余取安全默认值。
    pub fn new(conversation_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            parent_id: None,
            title: title.into(),
            status: TaskStatus::Pending,
            done: 0,
            total: 0,
            note: String::new(),
            details: String::new(),
        }
    }

    /// 设置父任务。
    pub fn with_parent(mut self, parent_id: impl Into<String>) -> Self {
        self.parent_id = Some(parent_id.into());
        self
    }

    /// 设置初始状态。
    pub fn with_status(mut self, status: TaskStatus) -> Self {
        self.status = status;
        self
    }

    /// 设置 `done/total`。
    pub fn with_progress(mut self, done: usize, total: usize) -> Self {
        self.done = done;
        self.total = total;
        self
    }

    /// 设置备注。
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    /// 设置详细说明。
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = details.into();
        self
    }
}

/// `update` 对父任务关系的修改方式。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ParentChange {
    /// 保持原父任务不变。
    #[default]
    Keep,
    /// 移动为根任务（`parent_id = None`）。
    Clear,
    /// 改为指定父任务。
    Set(String),
}

/// 对已有任务的局部更新；字段为 `None` 表示不改该字段。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskPatch {
    /// 新标题。
    pub title: Option<String>,
    /// 新状态。
    pub status: Option<TaskStatus>,
    /// 新 done。
    pub done: Option<usize>,
    /// 新 total。
    pub total: Option<usize>,
    /// 新备注。
    pub note: Option<String>,
    /// 新详细说明。
    pub details: Option<String>,
    /// 父任务关系修改。
    pub parent: ParentChange,
}

impl TaskPatch {
    /// 空补丁。
    pub fn new() -> Self {
        Self::default()
    }

    /// 修改标题。
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 修改状态。
    pub fn status(mut self, status: TaskStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// 修改 `done/total`。
    pub fn progress(mut self, done: usize, total: usize) -> Self {
        self.done = Some(done);
        self.total = Some(total);
        self
    }

    /// 修改备注。
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// 修改详细说明。
    pub fn details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    /// 修改父任务关系。
    pub fn parent(mut self, parent: ParentChange) -> Self {
        self.parent = parent;
        self
    }
}

/// 一次任务变更的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEventKind {
    /// 新任务被创建。
    Created,
    /// 任务字段被更新。
    Updated,
    /// 任务被删除。
    Deleted,
}

/// 任务变更事件。所有成功的 create/update/delete 都会发布；状态是否变化看 `status_changed`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEvent {
    /// 变更种类。
    pub kind: TaskEventKind,
    /// 任务 id。
    pub task_id: String,
    /// 所属对话 id。
    pub conversation_id: String,
    /// 变更后的任务快照；删除事件保留删除前快照。
    pub task: Task,
    /// 变更前状态；创建时为 `None`。
    pub previous_status: Option<TaskStatus>,
    /// 变更后状态；删除时为 `None`。
    pub new_status: Option<TaskStatus>,
    /// 前后状态是否不同（创建与删除视为状态发生变化）。
    pub status_changed: bool,
    /// 事件时间（UTC 毫秒，取自已保存任务的 `updated_at` 或删除时的当前时间）。
    pub at_ms: Timestamp,
}

/// 子树进度汇总。
///
/// `done` / `total` 是子树内所有任务**自身** `done` / `total` 的算术和（不会改写或推断存储值）；
/// `percent` 为 `done/total` 向下取整（`total == 0` 时为 0，最多 100）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskProgress {
    /// 已完成单位总数。
    pub done: usize,
    /// 总单位数。
    pub total: usize,
    /// 0–100 的整数百分比。
    pub percent: u8,
    /// 子树内任务数量。
    pub tasks: usize,
    /// 子树内状态为 `Done` 的任务数量。
    pub completed_tasks: usize,
}

/// 任务树节点：任务本身、该节点子树进度、按 store 顺序排列的子节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNode {
    /// 任务记录。
    pub task: Task,
    /// 包含本节点在内整棵子树的进度汇总。
    pub progress: TaskProgress,
    /// 子节点（保持输入任务列表中的顺序）。
    pub children: Vec<TaskNode>,
}

/// 带任务树、进度汇总与订阅事件的任务服务。
///
/// `SqliteStore` 内部是共享连接，可由多个 `TaskService` 克隆共享；事件订阅总线只存在于
/// 本服务实例及其克隆之间，不持久化。服务方法在成功后同步发布事件。
#[derive(Debug, Clone)]
pub struct TaskService {
    store: SqliteStore,
    subscribers: Arc<Mutex<Vec<Sender<TaskEvent>>>>,
}

impl TaskService {
    /// 基于 store 创建服务（不修改 schema）。
    pub fn new(store: SqliteStore) -> Self {
        Self { store, subscribers: Arc::new(Mutex::new(Vec::new())) }
    }

    /// 访问底层 store（只读用途，例如列表或测试）。
    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    /// 订阅任务变更事件；返回的 receiver 断开后会在下次发布时自动清理。
    pub fn subscribe(&self) -> Receiver<TaskEvent> {
        let (sender, receiver) = mpsc::channel();
        self.subscribers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(sender);
        receiver
    }

    /// 新建任务并发布 `Created` 事件。
    pub fn create(&self, input: NewTask) -> ServiceResult<Task> {
        let task = self.store.create_task(
            &input.conversation_id,
            input.parent_id.as_deref(),
            &input.title,
            input.status,
            input.done,
            input.total,
            &input.note,
            &input.details,
        )?;
        self.publish(TaskEvent {
            kind: TaskEventKind::Created,
            task_id: task.id.clone(),
            conversation_id: task.conversation_id.clone(),
            task: task.clone(),
            previous_status: None,
            new_status: Some(task.status),
            status_changed: true,
            at_ms: task.updated_at,
        });
        Ok(task)
    }

    /// 按 id 取任务。
    pub fn get(&self, task_id: &str) -> ServiceResult<Task> {
        self.store.get_task(task_id)
    }

    /// 某对话的全部任务（store 的 `created_at ASC, id ASC` 顺序）。
    pub fn list(&self, conversation_id: &str) -> ServiceResult<Vec<Task>> {
        self.store.list_tasks(conversation_id)
    }

    /// 全部任务（按 conversation_id 分组顺序）。
    pub fn list_all(&self) -> ServiceResult<Vec<Task>> {
        self.store.list_all_tasks()
    }

    /// 局部更新任务；父任务变更前先做环检测，再交给 store 做权威校验。
    pub fn update(&self, task_id: &str, patch: TaskPatch) -> ServiceResult<Task> {
        let existing = self.store.get_task(task_id)?;
        let tasks = self.store.list_tasks(&existing.conversation_id)?;
        let new_parent_id = match &patch.parent {
            ParentChange::Keep => existing.parent_id.clone(),
            ParentChange::Clear => None,
            ParentChange::Set(parent_id) => Some(parent_id.clone()),
        };
        if let Some(parent_id) = new_parent_id.as_deref() {
            if parent_id == task_id || would_create_cycle(&tasks, task_id, Some(parent_id)) {
                return Err(ServiceError::invalid_input("任务父子关系不能成环"));
            }
        }

        let mut next = existing.clone();
        if let Some(title) = patch.title {
            next.title = title;
        }
        if let Some(status) = patch.status {
            next.status = status;
        }
        if let Some(done) = patch.done {
            next.done = done;
        }
        if let Some(total) = patch.total {
            next.total = total;
        }
        if let Some(note) = patch.note {
            next.note = note;
        }
        if let Some(details) = patch.details {
            next.details = details;
        }
        next.parent_id = new_parent_id;

        let updated = self.store.update_task(&next)?;
        let previous_status = Some(existing.status);
        let new_status = Some(updated.status);
        self.publish(TaskEvent {
            kind: TaskEventKind::Updated,
            task_id: updated.id.clone(),
            conversation_id: updated.conversation_id.clone(),
            task: updated.clone(),
            previous_status,
            new_status,
            status_changed: existing.status != updated.status,
            at_ms: updated.updated_at,
        });
        Ok(updated)
    }

    /// 删除任务（子任务由 store 外键级联删除），为根任务和被级联删除的全部后代发布 `Deleted` 事件。
    pub fn delete(&self, task_id: &str) -> ServiceResult<()> {
        let existing = self.store.get_task(task_id)?;
        let tasks = self.store.list_tasks(&existing.conversation_id)?;
        let mut removed = HashSet::new();
        removed.insert(existing.id.clone());
        loop {
            let before = removed.len();
            for task in &tasks {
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
        let cascade: Vec<Task> =
            tasks.into_iter().filter(|task| removed.contains(&task.id) && task.id != existing.id).collect();
        self.store.delete_task(task_id)?;
        let at_ms = now_ms();
        self.publish(TaskEvent {
            kind: TaskEventKind::Deleted,
            task_id: existing.id.clone(),
            conversation_id: existing.conversation_id.clone(),
            task: existing.clone(),
            previous_status: Some(existing.status),
            new_status: None,
            status_changed: true,
            at_ms,
        });
        for task in cascade {
            let previous_status = Some(task.status);
            self.publish(TaskEvent {
                kind: TaskEventKind::Deleted,
                task_id: task.id.clone(),
                conversation_id: task.conversation_id.clone(),
                task,
                previous_status,
                new_status: None,
                status_changed: true,
                at_ms,
            });
        }
        Ok(())
    }

    /// 某对话的完整任务森林及每个节点的子树进度。
    pub fn tree(&self, conversation_id: &str) -> ServiceResult<Vec<TaskNode>> {
        let tasks = self.store.list_tasks(conversation_id)?;
        build_task_forest(&tasks)
    }

    /// 某对话全部任务的汇总进度。
    pub fn summary(&self, conversation_id: &str) -> ServiceResult<TaskProgress> {
        let tasks = self.store.list_tasks(conversation_id)?;
        Ok(summarize_tasks(&tasks))
    }

    fn publish(&self, event: TaskEvent) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }
}

/// 纯逻辑：如果把 `task_id` 的父任务改为 `new_parent_id` 是否会产生环。
///
/// 未知父任务不视为环（由 store 返回 NotFound/InvalidInput）；父链过长或已有环时保守返回 true。
pub fn would_create_cycle(tasks: &[Task], task_id: &str, new_parent_id: Option<&str>) -> bool {
    let by_id: HashMap<&str, &Task> = tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let mut cursor = new_parent_id;
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(id) = cursor {
        if id == task_id {
            return true;
        }
        if !seen.insert(id) {
            return true;
        }
        let Some(parent) = by_id.get(id) else {
            return false;
        };
        cursor = parent.parent_id.as_deref();
    }
    false
}

/// 纯逻辑：从扁平任务列表构建森林并计算每棵子树的进度。
///
/// 会拒绝重复 id、缺失父任务、跨对话父子关系与任何环（InvalidInput）；不会静默修正坏数据。
pub fn build_task_forest(tasks: &[Task]) -> ServiceResult<Vec<TaskNode>> {
    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(tasks.len());
    for (index, task) in tasks.iter().enumerate() {
        if index_by_id.insert(task.id.as_str(), index).is_some() {
            return Err(ServiceError::invalid_input(format!("任务 id 重复：{}", task.id)));
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); tasks.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (index, task) in tasks.iter().enumerate() {
        match &task.parent_id {
            Some(parent_id) => {
                let Some(&parent_index) = index_by_id.get(parent_id.as_str()) else {
                    return Err(ServiceError::invalid_input(format!(
                        "任务 {} 的父任务 {} 不存在",
                        task.id, parent_id
                    )));
                };
                if tasks[parent_index].conversation_id != task.conversation_id {
                    return Err(ServiceError::invalid_input(format!(
                        "任务 {} 的父任务 {} 不属于同一对话",
                        task.id, parent_id
                    )));
                }
                children[parent_index].push(index);
            }
            None => roots.push(index),
        }
    }

    let mut visiting = vec![false; tasks.len()];
    let mut visited = vec![false; tasks.len()];
    let mut nodes = Vec::with_capacity(roots.len());
    for root in roots {
        nodes.push(build_node(root, tasks, &children, &mut visiting, &mut visited)?);
    }
    if visited.iter().filter(|value| **value).count() != tasks.len() {
        return Err(ServiceError::invalid_input("任务父子关系不能成环"));
    }
    Ok(nodes)
}

fn build_node(
    index: usize,
    tasks: &[Task],
    children: &[Vec<usize>],
    visiting: &mut [bool],
    visited: &mut [bool],
) -> ServiceResult<TaskNode> {
    if visiting[index] {
        return Err(ServiceError::invalid_input("任务父子关系不能成环"));
    }
    visiting[index] = true;
    let task = &tasks[index];
    let mut child_nodes = Vec::with_capacity(children[index].len());
    for child in &children[index] {
        child_nodes.push(build_node(*child, tasks, children, visiting, visited)?);
    }
    visiting[index] = false;
    visited[index] = true;

    let mut progress = TaskProgress {
        done: task.done,
        total: task.total,
        percent: 0,
        tasks: 1,
        completed_tasks: usize::from(task.status == TaskStatus::Done),
    };
    for child in &child_nodes {
        progress.done = progress.done.saturating_add(child.progress.done);
        progress.total = progress.total.saturating_add(child.progress.total);
        progress.tasks = progress.tasks.saturating_add(child.progress.tasks);
        progress.completed_tasks = progress.completed_tasks.saturating_add(child.progress.completed_tasks);
    }
    progress.percent = percent(progress.done, progress.total);
    Ok(TaskNode { task: task.clone(), progress, children: child_nodes })
}

/// 纯逻辑：汇总一组任务自身的 `done/total` 与状态完成数。
pub fn summarize_tasks(tasks: &[Task]) -> TaskProgress {
    let mut progress = TaskProgress { tasks: tasks.len(), ..TaskProgress::default() };
    for task in tasks {
        progress.done = progress.done.saturating_add(task.done);
        progress.total = progress.total.saturating_add(task.total);
        if task.status == TaskStatus::Done {
            progress.completed_tasks = progress.completed_tasks.saturating_add(1);
        }
    }
    progress.percent = percent(progress.done, progress.total);
    progress
}

fn percent(done: usize, total: usize) -> u8 {
    if total == 0 {
        return 0;
    }
    let value = (done.min(total) as u128) * 100 / (total as u128);
    u8::try_from(value.min(100)).unwrap_or(100)
}

fn now_ms() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
