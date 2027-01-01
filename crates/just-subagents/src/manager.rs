//! 子代理管理器：异步派生、并发/深度限制、消息/中断、完成通知与父停止级联。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use just_contracts::{ConversationOrigin, ServiceError, TurnOutcome};
use just_session::{
    SessionEvent, SessionEventKind, SessionOrchestrator, SubagentPermissionDecision, SubagentPermissionGate,
    TurnId,
};
use just_settings::SettingsService;
use just_store::{SqliteStore, SubagentRecord};
use serde::{Deserialize, Serialize};

use crate::hooks::{
    NoopSubagentHooks, SubagentHookContext, SubagentLifecycleHooks, SubagentPermissionContext,
    SubagentPermissionOutcome,
};
use crate::tools::SubagentToolError;

/// 子代理状态（会话面板/列表工具共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    /// 当前有运行中的回合。
    Running,
    /// 非运行且最近一回合成功完成。
    Done,
    /// 非运行且未完成/失败/取消。
    Inactive,
}

impl SubagentStatus {
    /// 中文状态名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Done => "已完成",
            Self::Inactive => "未运行",
        }
    }

    /// 设计 §6.1 的字符串值。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Inactive => "inactive",
        }
    }
}

/// 一个子代理的 UI/工具投影（不包含会话历史）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentEntry {
    /// 子代理会话 id。
    pub id: String,
    /// 同父唯一名称。
    pub name: String,
    /// 创建描述。
    pub description: String,
    /// 状态。
    pub status: SubagentStatus,
    /// 深度（直接子代理为 1）。
    pub depth: u32,
    /// 直接父会话 id。
    pub parent_id: String,
    /// 树根主会话 id。
    pub root_conversation_id: String,
    /// 最近一回合是否成功完成。
    pub last_turn_completed: Option<bool>,
    /// 创建时间（UTC 毫秒）。
    pub created_at: i64,
    /// 更新时间（UTC 毫秒）。
    pub updated_at: i64,
    /// 最近一回合结束时间（UTC 毫秒）。
    pub last_turn_ended_at: Option<i64>,
    /// 当前运行回合开始时间（仅 running 时有值）。
    pub active_started_at: Option<i64>,
}

impl SubagentEntry {
    /// 列表/面板展示 label：优先描述，空则名称。
    pub fn label(&self) -> &str {
        if self.description.trim().is_empty() { &self.name } else { &self.description }
    }
}

/// 某树根下的子代理快照（按前序排列）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SubagentsSnapshot {
    /// 树根主会话 id。
    pub root_conversation_id: String,
    /// 前序平铺的子代理条目。
    pub items: Vec<SubagentEntry>,
}

/// 子代理管理器状态变化通知（供 app/backend 重建快照）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentChanged {
    /// 所属树根主会话 id。
    pub root_conversation_id: String,
    /// 发生变化的子代理会话 id（None 表示整树刷新）。
    pub conversation_id: Option<String>,
}

/// list_agents 的结构化结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentList {
    /// 当前树中运行中的子代理数量。
    pub running: usize,
    /// 当前最大并发设置。
    pub limit: u32,
    /// 前序可达后代。
    pub agents: Vec<SubagentEntry>,
}

/// send_message 的返回。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentSendResult {
    /// 消息回执 id。
    pub message_id: String,
    /// 状态（started/steered/queued）。
    pub status: String,
}

/// wait_agent 的返回。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWaitResult {
    /// 是否超时（无通知）。
    pub timed_out: bool,
    /// 消费到的通知。
    pub notifications: Vec<SubagentNotification>,
}

/// 写入父收件箱的完成通知；/runtime/poll 与 wait_agent 共用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentNotification {
    /// 通知唯一 id。
    pub id: String,
    /// 通知类型（固定 subagent_completion）。
    pub kind: String,
    /// 子代理会话 id。
    pub agent_id: String,
    /// 子代理名称。
    pub name: String,
    /// 状态（done/error/cancelled）。
    pub status: String,
    /// 最终文本或诊断。
    pub result_text: String,
    /// 失败/取消的可读错误（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 生成时间（UTC 毫秒）。
    pub created_at: i64,
}

impl SubagentNotification {
    /// 供 01 扩展注入父会话的首行英文提示（设计 §6.1），后续行附最终文本/诊断。
    pub fn injection_text(&self) -> String {
        let first = format!(
            "Background subagent {} finished and will do no further work unless you send it more.",
            self.name
        );
        if self.result_text.trim().is_empty() {
            first
        } else {
            format!("{first}\n\n{}", self.result_text.trim())
        }
    }
}

/// subagent 工具立即返回的回执。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentSpawnResult {
    /// 新子代理会话 id。
    pub agent_id: String,
    /// 最终名称。
    pub name: String,
}

#[derive(Debug, Clone)]
struct RunningTask {
    root_conversation_id: String,
    parent_conversation_id: String,
    started_at: i64,
    cancel_requested: bool,
    closing: bool,
    /// 后台 run_task 已把首个回合成功交给 orchestrator；此前不应 Steer，避免抢占首次 send。
    turn_started: bool,
}

#[derive(Debug, Default)]
struct ManagerState {
    running: HashMap<String, RunningTask>,
    reserved_slots: HashMap<String, usize>,
    reserved_names: HashMap<String, HashSet<String>>,
    inboxes: HashMap<String, VecDeque<SubagentNotification>>,
    start_contexts: HashMap<String, Vec<String>>,
    closing: HashSet<String>,
}

struct Inner {
    orchestrator: SessionOrchestrator,
    store: SqliteStore,
    settings: SettingsService,
    hooks: Arc<dyn SubagentLifecycleHooks>,
    state: Mutex<ManagerState>,
    cv: Condvar,
    events: Mutex<Vec<Sender<SubagentChanged>>>,
    /// 正在 wait_agent 等待收件箱的调用者（/runtime/poll 泵跳过它们，保证等待者优先消费）。
    waiters: Mutex<HashSet<String>>,
    shutdown: AtomicBool,
    next_id: AtomicU64,
}

/// DSH 式异步子代理管理器；可 Clone（共享同一状态）。
#[derive(Clone)]
pub struct SubagentManager {
    inner: Arc<Inner>,
}

fn lock_state(inner: &Inner) -> std::sync::MutexGuard<'_, ManagerState> {
    inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_waiters(inner: &Inner) -> std::sync::MutexGuard<'_, HashSet<String>> {
    inner.waiters.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_events(inner: &Inner) -> std::sync::MutexGuard<'_, Vec<Sender<SubagentChanged>>> {
    inner.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn map_service_error(context: &str, error: ServiceError) -> SubagentToolError {
    let message = format!("{context}：{}", error.message());
    match error.code() {
        "invalid_input" => SubagentToolError::invalid_input(message),
        "not_found" => SubagentToolError::not_found(message),
        "conflict" => SubagentToolError::conflict(message),
        _ => SubagentToolError::internal(message),
    }
}

struct HookPermissionGate {
    hooks: Arc<dyn SubagentLifecycleHooks>,
    store: SqliteStore,
}

impl SubagentPermissionGate for HookPermissionGate {
    fn decide(
        &self,
        conversation_id: &str,
        tool_name: &str,
        path: Option<&str>,
        command: Option<&str>,
    ) -> SubagentPermissionDecision {
        let parent_conversation_id =
            self.store.get_subagent(conversation_id).ok().map(|record| record.parent_conversation_id);
        let context = SubagentPermissionContext {
            agent_id: conversation_id.to_owned(),
            parent_conversation_id,
            tool_name: tool_name.to_owned(),
            path: path.map(str::to_owned),
            command: command.map(str::to_owned),
        };
        match self.hooks.on_permission_request(&context) {
            SubagentPermissionOutcome::Allow => SubagentPermissionDecision::Allow,
            SubagentPermissionOutcome::Deny { .. } => SubagentPermissionDecision::Deny,
            SubagentPermissionOutcome::Undecided => SubagentPermissionDecision::Undecided,
        }
    }
}

enum Completion {
    Done { result_text: String },
    Failed { error: String, result_text: String },
    Cancelled { result_text: String },
}

/// 校验名称：每段 1–32 字符、小写字母/数字/连字符、字母开头；lead 保留；总长 ≤128。
pub fn validate_subagent_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("子代理名称不能为空".to_owned());
    }
    if name.chars().count() > 128 {
        return Err("子代理名称过长（最多 128 个字符）".to_owned());
    }
    for segment in name.split('/') {
        if segment.is_empty() {
            return Err("子代理名称不能包含空段（连续的 / 或首尾 /）".to_owned());
        }
        if segment == "lead" {
            return Err("子代理名称 lead 为保留名称，请换一个名称".to_owned());
        }
        if segment.chars().count() > 32 {
            return Err(format!("子代理名称每段最多 32 个字符：{segment}"));
        }
        let first = segment.chars().next().unwrap_or(' ');
        if !first.is_ascii_lowercase() {
            return Err(format!("子代理名称每段必须以小写字母开头：{segment}"));
        }
        if !segment.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-') {
            return Err(format!("子代理名称只能包含小写字母、数字和连字符：{segment}"));
        }
    }
    Ok(())
}

impl SubagentManager {
    /// 创建管理器并安装权限钩子门；启动父停止/关闭级联监听线程（不启动任何 pi 进程）。
    pub fn new(orchestrator: SessionOrchestrator, hooks: Arc<dyn SubagentLifecycleHooks>) -> Self {
        let store = orchestrator.store().clone();
        let settings = orchestrator.settings().clone();
        let events = orchestrator.subscribe();
        let inner = Arc::new(Inner {
            orchestrator: orchestrator.clone(),
            store: store.clone(),
            settings,
            hooks: hooks.clone(),
            state: Mutex::new(ManagerState::default()),
            cv: Condvar::new(),
            events: Mutex::new(Vec::new()),
            waiters: Mutex::new(HashSet::new()),
            shutdown: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        });
        orchestrator.set_subagent_permission_gate(Some(Arc::new(HookPermissionGate { hooks, store })));
        let weak = Arc::downgrade(&inner);
        let _ = thread::Builder::new()
            .name("just-subagents-monitor".to_owned())
            .spawn(move || monitor_loop(weak, events));
        Self { inner }
    }

    /// 使用空钩子创建。
    pub fn with_noop_hooks(orchestrator: SessionOrchestrator) -> Self {
        Self::new(orchestrator, Arc::new(NoopSubagentHooks))
    }

    /// 订阅子代理状态变化（app/backend 用来推送快照）。
    pub fn subscribe_changes(&self) -> Receiver<SubagentChanged> {
        let (sender, receiver) = mpsc::channel();
        lock_events(&self.inner).push(sender);
        receiver
    }

    fn next_id(&self, prefix: &str) -> String {
        let seq = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{}-{seq}", now_ms())
    }

    fn publish_change(&self, root_conversation_id: &str, conversation_id: Option<String>) {
        let event =
            SubagentChanged { root_conversation_id: root_conversation_id.to_owned(), conversation_id };
        let mut senders = lock_events(&self.inner);
        senders.retain(|sender| sender.send(event.clone()).is_ok());
    }

    fn resolve_tree(&self, conversation_id: &str) -> Result<(String, u32), SubagentToolError> {
        let meta = self
            .inner
            .orchestrator
            .get_conversation(conversation_id)
            .map_err(|error| map_service_error("读取会话失败", error))?;
        if matches!(meta.origin, ConversationOrigin::Subagent) {
            let record = self
                .inner
                .store
                .get_subagent(conversation_id)
                .map_err(|error| map_service_error("读取子代理元数据失败", error))?;
            Ok((record.root_conversation_id, record.depth))
        } else {
            Ok((conversation_id.to_owned(), 0))
        }
    }

    fn preorder_records(&self, root_id: &str) -> Vec<SubagentRecord> {
        let Ok(records) = self.inner.store.list_subagents_by_root(root_id) else {
            return Vec::new();
        };
        preorder(root_id, &records)
    }

    /// 某树根下的完整快照（前序、含状态与运行开始时间）。
    pub fn snapshot_for(&self, conversation_id: &str) -> SubagentsSnapshot {
        let root = match self.inner.store.get_subagent(conversation_id) {
            Ok(record) => record.root_conversation_id,
            Err(_) => conversation_id.to_owned(),
        };
        let records = self.preorder_records(&root);
        let state = lock_state(&self.inner);
        let items = records
            .into_iter()
            .map(|record| {
                let running = state.running.get(&record.conversation_id);
                let status = if running.is_some() {
                    SubagentStatus::Running
                } else if record.last_turn_completed == Some(true) {
                    SubagentStatus::Done
                } else {
                    SubagentStatus::Inactive
                };
                SubagentEntry {
                    id: record.conversation_id,
                    name: record.name,
                    description: record.description,
                    status,
                    depth: record.depth,
                    parent_id: record.parent_conversation_id,
                    root_conversation_id: record.root_conversation_id,
                    last_turn_completed: record.last_turn_completed,
                    created_at: record.created_at,
                    updated_at: record.updated_at,
                    last_turn_ended_at: record.last_turn_ended_at,
                    active_started_at: running.map(|task| task.started_at),
                }
            })
            .collect();
        SubagentsSnapshot { root_conversation_id: root, items }
    }

    /// 列出调用者可达后代（前序）及运行数/并发上限。
    pub fn list_agents(&self, caller_id: &str) -> Result<SubagentList, SubagentToolError> {
        let (root, _) = self.resolve_tree(caller_id)?;
        let records = self.preorder_records(&root);
        let all_snapshot = self.snapshot_for(&root);
        let records_by_id: HashMap<&str, &SubagentRecord> =
            records.iter().map(|record| (record.conversation_id.as_str(), record)).collect();
        let mut agents = Vec::new();
        for entry in all_snapshot.items {
            if entry.id == caller_id {
                continue;
            }
            let Some(record) = records_by_id.get(entry.id.as_str()) else {
                continue;
            };
            if is_descendant(&records_by_id, caller_id, record) {
                agents.push(entry);
            }
        }
        let running =
            lock_state(&self.inner).running.values().filter(|task| task.root_conversation_id == root).count();
        let limit = self
            .inner
            .settings
            .subagents_max_concurrent()
            .map_err(|error| map_service_error("读取子代理并发设置失败", error))? as u32;
        Ok(SubagentList { running, limit, agents })
    }

    /// 某树根当前运行中的子代理数（测试/快照辅助）。
    pub fn running_count(&self, root_conversation_id: &str) -> usize {
        lock_state(&self.inner)
            .running
            .values()
            .filter(|task| task.root_conversation_id == root_conversation_id)
            .count()
    }

    /// 取走启动钩子为某子代理保存的 additionalContext（供运行时注入隐藏上下文）。
    pub fn take_start_context(&self, conversation_id: &str) -> Vec<String> {
        lock_state(&self.inner).start_contexts.remove(conversation_id).unwrap_or_default()
    }

    fn all_tree_records(&self, root_id: &str) -> Vec<SubagentRecord> {
        self.inner.store.list_subagents_by_root(root_id).unwrap_or_default()
    }

    fn find_in_tree(&self, root_id: &str, agent: &str) -> Result<SubagentRecord, SubagentToolError> {
        let records = self.all_tree_records(root_id);
        if let Some(record) = records.iter().find(|record| record.conversation_id == agent) {
            return Ok(record.clone());
        }
        let matches: Vec<&SubagentRecord> = records.iter().filter(|record| record.name == agent).collect();
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(SubagentToolError::not_found(format!(
                "找不到子代理「{agent}」；请使用 list_agents 查看可用 id/name"
            ))),
            _ => Err(SubagentToolError::invalid_input(format!(
                "子代理名称「{agent}」在当前会话树中不唯一，请使用 agent_id"
            ))),
        }
    }

    /// 发送消息：运行中先 Steer 再回退 FollowUp；空闲/完成则续跑并重新占并发。
    pub fn send(
        &self,
        caller_id: &str,
        agent: &str,
        message: &str,
    ) -> Result<SubagentSendResult, SubagentToolError> {
        let message = message.trim();
        if message.is_empty() {
            return Err(SubagentToolError::invalid_input("message 不能为空"));
        }
        let (root, _) = self.resolve_tree(caller_id)?;
        let target = self.find_in_tree(&root, agent)?;
        let records = self.all_tree_records(&root);
        let map: HashMap<&str, &SubagentRecord> =
            records.iter().map(|record| (record.conversation_id.as_str(), record)).collect();
        if !map
            .get(target.conversation_id.as_str())
            .is_some_and(|record| is_descendant(&map, caller_id, record))
        {
            return Err(SubagentToolError::not_allowed("只能给自己的后代子代理发送消息"));
        }
        // 刚 spawn/续跑时后台线程可能尚未完成首次 orchestrator.send；先等待它就绪再 Steer，
        // 否则 Steer 会先启动回合，导致 run_task 的首次 send 因「当前对话正在运行」失败。
        let ready_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state_guard = lock_state(&self.inner);
            let Some(task) = state_guard.running.get(&target.conversation_id) else {
                break;
            };
            if task.turn_started {
                break;
            }
            let remaining = ready_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, _) = self
                .inner
                .cv
                .wait_timeout(state_guard, remaining.min(Duration::from_millis(100)))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(guard);
        }
        let is_running = lock_state(&self.inner).running.contains_key(&target.conversation_id);
        if is_running {
            let first = self.inner.orchestrator.send_with_mode(
                &target.conversation_id,
                message,
                just_contracts::SendMode::Steer,
            );
            match first {
                Ok(receipt) => {
                    let status = match receipt.disposition {
                        just_session::SendDisposition::Steered => "steered",
                        just_session::SendDisposition::Queued => "queued",
                        just_session::SendDisposition::Started => "started",
                        just_session::SendDisposition::Handled => "handled",
                    };
                    return Ok(SubagentSendResult {
                        message_id: format!("msg-{}-{}", receipt.turn_id, self.next_id("m")),
                        status: status.to_owned(),
                    });
                }
                Err(first_error) => {
                    let second = self.inner.orchestrator.send_with_mode(
                        &target.conversation_id,
                        message,
                        just_contracts::SendMode::FollowUp,
                    );
                    match second {
                        Ok(receipt) => {
                            let status = match receipt.disposition {
                                just_session::SendDisposition::Queued => "queued",
                                just_session::SendDisposition::Steered => "steered",
                                just_session::SendDisposition::Started => "started",
                                just_session::SendDisposition::Handled => "handled",
                            };
                            return Ok(SubagentSendResult {
                                message_id: format!("msg-{}-{}", receipt.turn_id, self.next_id("m")),
                                status: status.to_owned(),
                            });
                        }
                        Err(second_error) => {
                            return Err(SubagentToolError::conflict(format!(
                                "发送消息失败（Steer：{}；FollowUp：{}）",
                                first_error.message(),
                                second_error.message()
                            )));
                        }
                    }
                }
            }
        }
        let max_concurrent = self
            .inner
            .settings
            .subagents_max_concurrent()
            .map_err(|error| map_service_error("读取子代理并发设置失败", error))?;
        let message_id = self.next_id("msg");
        let started_at = now_ms();
        {
            let mut state_guard = lock_state(&self.inner);
            if state_guard.closing.contains(&target.conversation_id) {
                return Err(SubagentToolError::conflict("该子代理正在关闭，不能继续发送消息"));
            }
            let running_in_root =
                state_guard.running.values().filter(|task| task.root_conversation_id == root).count();
            let reserved = state_guard.reserved_slots.get(&root).copied().unwrap_or(0);
            if running_in_root + reserved >= usize::from(max_concurrent) {
                return Err(SubagentToolError::conflict(format!(
                    "同一会话树最多同时运行 {max_concurrent} 个子代理；请等待已有子代理完成后再发送"
                )));
            }
            state_guard.running.insert(
                target.conversation_id.clone(),
                RunningTask {
                    root_conversation_id: root.clone(),
                    parent_conversation_id: target.parent_conversation_id.clone(),
                    started_at,
                    cancel_requested: false,
                    closing: false,
                    turn_started: false,
                },
            );
        }
        let manager = self.clone();
        let child_id = target.conversation_id.clone();
        let thread_prompt = message.to_owned();
        if let Err(error) = thread::Builder::new()
            .name(format!("just-subagent-{child_id}"))
            .spawn(move || run_task(manager, child_id, thread_prompt))
        {
            finalize_task(
                &self.inner,
                &target.conversation_id,
                Completion::Failed {
                    error: format!("启动子代理后台线程失败：{error}"),
                    result_text: String::new(),
                },
            );
            return Err(SubagentToolError::internal(format!("启动子代理后台线程失败：{error}")));
        }
        self.publish_change(&root, Some(target.conversation_id.clone()));
        Ok(SubagentSendResult { message_id, status: "started".to_owned() })
    }

    /// 等待/取走某会话收件箱中的完成通知；wait_ms 为 0 时立即返回。
    pub fn poll_or_wait_notifications(
        &self,
        conversation_id: &str,
        wait_ms: u64,
    ) -> Vec<SubagentNotification> {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut state_guard = lock_state(&self.inner);
        loop {
            if let Some(inbox) = state_guard.inboxes.get_mut(conversation_id) {
                if !inbox.is_empty() {
                    return inbox.drain(..).collect();
                }
            }
            if self.inner.shutdown.load(Ordering::SeqCst) {
                return Vec::new();
            }
            let now = Instant::now();
            if wait_ms == 0 || now >= deadline {
                return Vec::new();
            }
            let remaining = deadline.saturating_duration_since(now);
            let step = remaining.min(Duration::from_millis(100));
            let (guard, _) = self
                .inner
                .cv
                .wait_timeout(state_guard, step)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state_guard = guard;
        }
    }

    /// 立即取走某会话收件箱中的完成通知（不等待）。
    pub fn take_completion_notifications(&self, conversation_id: &str) -> Vec<SubagentNotification> {
        self.poll_or_wait_notifications(conversation_id, 0)
    }

    /// 向某会话收件箱手动放入一条通知（测试/通知源集成用）。
    pub fn push_notification(&self, recipient_conversation_id: &str, notification: SubagentNotification) {
        lock_state(&self.inner)
            .inboxes
            .entry(recipient_conversation_id.to_owned())
            .or_default()
            .push_back(notification);
        self.inner.cv.notify_all();
    }

    /// wait_agent：默认 30s，限制 10s–1h；返回并消费收件箱通知。
    pub fn wait_agent(
        &self,
        caller_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<SubagentWaitResult, SubagentToolError> {
        let never = AtomicBool::new(false);
        self.wait_agent_with_stop(caller_id, timeout_ms, &never)
    }

    /// 与 wait_agent 相同，但每 100ms 检查 stop 标志；/runtime/tool 的长阻塞处理器使用它，
    /// 关闭应用/停止运行时不会卡住后台线程。等待期间标记 waiter，/runtime/poll 泵不会抢先取走通知。
    pub fn wait_agent_with_stop(
        &self,
        caller_id: &str,
        timeout_ms: Option<u64>,
        stop: &AtomicBool,
    ) -> Result<SubagentWaitResult, SubagentToolError> {
        let timeout_ms = timeout_ms.unwrap_or(30_000);
        if !(10_000..=3_600_000).contains(&timeout_ms) {
            return Err(SubagentToolError::invalid_input("timeout_ms 必须在 10000 到 3600000 之间"));
        }
        lock_waiters(&self.inner).insert(caller_id.to_owned());
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut notifications = Vec::new();
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now).as_millis().min(100) as u64;
            let batch = self.poll_or_wait_notifications(caller_id, remaining.max(1));
            if !batch.is_empty() {
                notifications = batch;
                break;
            }
        }
        lock_waiters(&self.inner).remove(caller_id);
        let timed_out = notifications.is_empty();
        Ok(SubagentWaitResult { timed_out, notifications })
    }

    /// 取走允许导出的收件箱通知，供宿主 /runtime/poll 泵注入模型。
    /// `allow` 用于跳过正在等待 wait_agent 或当前有活动回合的父会话，保证等待者/运行中回合优先。
    /// 返回 (recipient_conversation_id, notification)。
    pub fn take_poll_notifications_where(
        &self,
        allow: &dyn Fn(&str) -> bool,
    ) -> Vec<(String, SubagentNotification)> {
        let waiters = lock_waiters(&self.inner).clone();
        let mut state = lock_state(&self.inner);
        let ids: Vec<String> = state
            .inboxes
            .iter()
            .filter(|(id, inbox)| !inbox.is_empty() && !waiters.contains(id.as_str()) && allow(id.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(inbox) = state.inboxes.get_mut(&id) {
                while let Some(notification) = inbox.pop_front() {
                    out.push((id.clone(), notification));
                }
            }
        }
        out
    }

    /// 仅在线祖先可中断后代；保留子会话（可再 send_message 续跑）。
    pub fn interrupt(&self, caller_id: &str, agent: &str) -> Result<(), SubagentToolError> {
        let (root, _) = self.resolve_tree(caller_id)?;
        let target = match self.find_in_tree(&root, agent) {
            Ok(target) => target,
            Err(error) if error.code() == "not_found" => {
                if agent == root || self.inner.orchestrator.get_conversation(agent).is_ok() {
                    return Err(SubagentToolError::not_allowed("只能中断自己的后代子代理"));
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let records = self.all_tree_records(&root);
        let map: HashMap<&str, &SubagentRecord> =
            records.iter().map(|record| (record.conversation_id.as_str(), record)).collect();
        if !map
            .get(target.conversation_id.as_str())
            .is_some_and(|record| is_descendant(&map, caller_id, record))
        {
            return Err(SubagentToolError::not_allowed("只能中断自己的后代子代理"));
        }
        let running = lock_state(&self.inner).running.contains_key(&target.conversation_id);
        if !running {
            return Ok(());
        }
        if let Some(task) = lock_state(&self.inner).running.get_mut(&target.conversation_id) {
            task.cancel_requested = true;
        }
        match self.inner.orchestrator.stop(&target.conversation_id) {
            Ok(_) => {
                self.publish_change(&root, Some(target.conversation_id.clone()));
                Ok(())
            }
            Err(error) => Err(SubagentToolError::internal(format!("中断子代理失败：{}", error.message()))),
        }
    }

    /// 中断某会话的全部运行中后代（父回合停止时由监听线程/宿主调用）。
    pub fn interrupt_descendants(&self, conversation_id: &str) {
        inner_interrupt_descendants(&self.inner, conversation_id);
    }

    /// 关闭某会话的全部后代：停止并关闭 pi 进程、丢弃未投递通知（父关闭/应用退出）。
    pub fn close_descendants(&self, conversation_id: &str) {
        inner_close_descendants(&self.inner, conversation_id);
    }

    /// 丢弃某会话收件箱里的未投递通知（会话关闭时）。
    pub fn discard_notifications(&self, conversation_id: &str) {
        lock_state(&self.inner).inboxes.remove(conversation_id);
    }

    /// 应用退出：关闭所有子代理会话并丢弃全部未投递通知。
    pub fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        let records = self.inner.store.list_subagents(None, None).unwrap_or_default();
        for record in records {
            let _ = self.inner.orchestrator.stop(&record.conversation_id);
            let _ = self.inner.orchestrator.close_conversation(&record.conversation_id);
        }
        let mut state_guard = lock_state(&self.inner);
        for task in state_guard.running.values_mut() {
            task.cancel_requested = true;
            task.closing = true;
        }
        state_guard.inboxes.clear();
        state_guard.closing.clear();
        self.inner.cv.notify_all();
    }

    fn reserve_spawn_slot(
        &self,
        root_id: &str,
        parent_id: &str,
        name: Option<&str>,
        max_concurrent: u8,
    ) -> Result<String, SubagentToolError> {
        let chosen_name = match name.map(str::trim).filter(|value| !value.is_empty()) {
            Some(requested) => {
                validate_subagent_name(requested).map_err(SubagentToolError::invalid_input)?;
                requested.to_owned()
            }
            None => {
                let direct = self
                    .inner
                    .store
                    .list_subagents_by_parent(parent_id)
                    .map_err(|error| map_service_error("读取子代理列表失败", error))?;
                let state_guard = lock_state(&self.inner);
                let reserved = state_guard.reserved_names.get(parent_id).cloned().unwrap_or_default();
                let used: HashSet<String> =
                    direct.into_iter().map(|record| record.name).chain(reserved).collect();
                let mut chosen = None;
                for index in 1..=100_000usize {
                    let candidate = format!("agent-{index}");
                    if !used.contains(&candidate) {
                        chosen = Some(candidate);
                        break;
                    }
                }
                chosen
                    .ok_or_else(|| SubagentToolError::conflict("没有空闲的自动子代理名称；请显式传入 name"))?
            }
        };
        let mut state_guard = lock_state(&self.inner);
        let running_in_root =
            state_guard.running.values().filter(|task| task.root_conversation_id == root_id).count();
        let reserved = state_guard.reserved_slots.get(root_id).copied().unwrap_or(0);
        if running_in_root + reserved >= usize::from(max_concurrent) {
            return Err(SubagentToolError::conflict(format!(
                "同一会话树最多同时运行 {max_concurrent} 个子代理；请等待已有子代理完成，或到 设置 → 配置 → 子代理 调高最大并发"
            )));
        }
        if state_guard.reserved_names.get(parent_id).is_some_and(|names| names.contains(&chosen_name)) {
            return Err(SubagentToolError::conflict(format!(
                "同一父会话下已存在名为「{chosen_name}」的子代理，请换一个名称"
            )));
        }
        let direct = self
            .inner
            .store
            .list_subagents_by_parent(parent_id)
            .map_err(|error| map_service_error("读取子代理列表失败", error))?;
        if direct.iter().any(|record| record.name == chosen_name) {
            return Err(SubagentToolError::conflict(format!(
                "同一父会话下已存在名为「{chosen_name}」的子代理，请换一个名称"
            )));
        }
        *state_guard.reserved_slots.entry(root_id.to_owned()).or_default() += 1;
        state_guard.reserved_names.entry(parent_id.to_owned()).or_default().insert(chosen_name.clone());
        Ok(chosen_name)
    }

    /// 派生一个子代理并立即返回；回合在后台线程执行。
    pub fn spawn(
        &self,
        parent_id: &str,
        description: &str,
        prompt: &str,
        name: Option<&str>,
    ) -> Result<SubagentSpawnResult, SubagentToolError> {
        let description = description.trim();
        let prompt = prompt.trim();
        if description.is_empty() {
            return Err(SubagentToolError::invalid_input("description 不能为空：请用简短文字描述子代理任务"));
        }
        if description.chars().count() > 200 {
            return Err(SubagentToolError::invalid_input("description 过长（最多 200 个字符）"));
        }
        if prompt.is_empty() {
            return Err(SubagentToolError::invalid_input("prompt 不能为空：请描述要交给子代理完成的工作"));
        }
        let enabled = self
            .inner
            .settings
            .subagents_enabled()
            .map_err(|error| map_service_error("读取子代理设置失败", error))?;
        if !enabled {
            return Err(SubagentToolError::not_allowed(
                "子代理已禁用；请在 设置 → 配置 → 子代理 中启用「启用子代理」",
            ));
        }
        let max_depth = self
            .inner
            .settings
            .subagents_max_depth()
            .map_err(|error| map_service_error("读取子代理最大深度失败", error))?;
        let max_concurrent = self
            .inner
            .settings
            .subagents_max_concurrent()
            .map_err(|error| map_service_error("读取子代理并发设置失败", error))?;
        let parent = self
            .inner
            .orchestrator
            .get_conversation(parent_id)
            .map_err(|error| map_service_error("读取父会话失败", error))?;
        let (root_id, parent_depth) = self.resolve_tree(parent_id)?;
        if matches!(parent.origin, ConversationOrigin::Side { .. }) {
            return Err(SubagentToolError::not_allowed("侧边对话不能派生子代理；请从主会话或子代理会话派生"));
        }
        let child_depth = parent_depth.saturating_add(1);
        if child_depth > u32::from(max_depth) {
            return Err(SubagentToolError::not_allowed(format!(
                "已达到最大子代理嵌套深度（{max_depth}），不能再派生；可在 设置 → 配置 → 子代理 调高最大嵌套深度"
            )));
        }
        let model_override = self
            .inner
            .settings
            .subagent_default_model()
            .map_err(|error| map_service_error("读取子代理默认模型失败", error))?;
        let thinking_override = self
            .inner
            .settings
            .subagent_default_thinking()
            .map_err(|error| map_service_error("读取子代理默认思考强度失败", error))?;
        let model_ref = match model_override.as_deref() {
            Some(model_id) => {
                let resolved = self
                    .inner
                    .settings
                    .resolve_model(parent.workspace_id.as_deref(), Some(model_id))
                    .map_err(|error| {
                        SubagentToolError::invalid_input(format!(
                            "子代理默认模型不可用：{}；请到 设置 → 配置 → 子代理 重新选择",
                            error.message()
                        ))
                    })?;
                Some(resolved.model.id)
            }
            None => parent.model_ref.clone(),
        };
        let thinking = thinking_override.or_else(|| parent.thinking.clone());
        let preset_id = parent.prompt_preset_id.clone();
        let reserved_name = self.reserve_spawn_slot(&root_id, parent_id, name, max_concurrent)?;
        let created = self.inner.orchestrator.create_subagent_conversation(
            parent_id,
            &reserved_name,
            description,
            child_depth,
            model_ref.as_deref(),
            thinking.as_deref(),
            preset_id.as_deref(),
            parent.permission,
        );
        let meta = match created {
            Ok(meta) => meta,
            Err(error) => {
                release_reservation(&self.inner, &root_id, parent_id, &reserved_name);
                return Err(map_service_error("创建子代理会话失败", error));
            }
        };
        {
            let mut state_guard = lock_state(&self.inner);
            if let Some(names) = state_guard.reserved_names.get_mut(parent_id) {
                names.remove(&reserved_name);
            }
            if let Some(slots) = state_guard.reserved_slots.get_mut(&root_id) {
                *slots = slots.saturating_sub(1);
                if *slots == 0 {
                    state_guard.reserved_slots.remove(&root_id);
                }
            }
        }
        let hook_ctx = SubagentHookContext {
            agent_id: meta.id.clone(),
            agent_type: "subagent".to_owned(),
            parent_conversation_id: parent_id.to_owned(),
            root_conversation_id: root_id.clone(),
            name: reserved_name.clone(),
            description: description.to_owned(),
            depth: child_depth,
            agent_transcript_path: meta.session_path.clone(),
            stop_hook_active: false,
            last_assistant_message: None,
        };
        let hook_outcome = self.inner.hooks.on_start(&hook_ctx);
        if !hook_outcome.additional_context.is_empty() {
            lock_state(&self.inner).start_contexts.insert(meta.id.clone(), hook_outcome.additional_context);
        }
        {
            let mut state_guard = lock_state(&self.inner);
            state_guard.running.insert(
                meta.id.clone(),
                RunningTask {
                    root_conversation_id: root_id.clone(),
                    parent_conversation_id: parent_id.to_owned(),
                    started_at: now_ms(),
                    cancel_requested: false,
                    closing: false,
                    turn_started: false,
                },
            );
        }
        let manager = self.clone();
        let thread_child = meta.id.clone();
        let thread_prompt = prompt.to_owned();
        let spawn_result = thread::Builder::new()
            .name(format!("just-subagent-{thread_child}"))
            .spawn(move || run_task(manager, thread_child, thread_prompt));
        if let Err(error) = spawn_result {
            finalize_task(
                &self.inner,
                &meta.id,
                Completion::Failed {
                    error: format!("启动子代理后台线程失败：{error}"),
                    result_text: String::new(),
                },
            );
            return Err(SubagentToolError::internal(format!("启动子代理后台线程失败：{error}")));
        }
        self.publish_change(&root_id, Some(meta.id.clone()));
        Ok(SubagentSpawnResult { agent_id: meta.id, name: reserved_name })
    }
}

fn release_reservation(inner: &Inner, root_id: &str, parent_id: &str, name: &str) {
    let mut state_guard = lock_state(inner);
    if let Some(names) = state_guard.reserved_names.get_mut(parent_id) {
        names.remove(name);
    }
    if let Some(slots) = state_guard.reserved_slots.get_mut(root_id) {
        *slots = slots.saturating_sub(1);
        if *slots == 0 {
            state_guard.reserved_slots.remove(root_id);
        }
    }
}

fn preorder(root_id: &str, records: &[SubagentRecord]) -> Vec<SubagentRecord> {
    let mut children: HashMap<&str, Vec<&SubagentRecord>> = HashMap::new();
    for record in records {
        children.entry(record.parent_conversation_id.as_str()).or_default().push(record);
    }
    fn visit<'a>(
        parent: &str,
        children: &HashMap<&str, Vec<&'a SubagentRecord>>,
        visited: &mut HashSet<&'a str>,
        out: &mut Vec<SubagentRecord>,
    ) {
        if let Some(list) = children.get(parent) {
            for record in list {
                if visited.insert(record.conversation_id.as_str()) {
                    out.push((*record).clone());
                    visit(&record.conversation_id, children, visited, out);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(records.len());
    let mut visited: HashSet<&str> = HashSet::new();
    visit(root_id, &children, &mut visited, &mut out);
    for record in records {
        if visited.insert(record.conversation_id.as_str()) {
            out.push(record.clone());
            visit(&record.conversation_id, &children, &mut visited, &mut out);
        }
    }
    out
}

fn is_descendant(
    records: &HashMap<&str, &SubagentRecord>,
    ancestor_id: &str,
    candidate: &SubagentRecord,
) -> bool {
    let mut current = candidate.parent_conversation_id.as_str();
    let mut steps = 0usize;
    loop {
        if current == ancestor_id {
            return true;
        }
        if steps > 1024 {
            return false;
        }
        let Some(parent) = records.get(current) else {
            return false;
        };
        current = parent.parent_conversation_id.as_str();
        steps += 1;
    }
}

/// 子代理是否处于关闭/取消关闭状态（任务标记、树 closing 集合、父会话 closing 或应用退出）。
fn child_is_closing(inner: &Inner, child_id: &str) -> bool {
    if inner.shutdown.load(Ordering::SeqCst) {
        return true;
    }
    let state = lock_state(inner);
    let task_closing = state.running.get(child_id).is_some_and(|task| task.closing);
    let parent_closing =
        state.running.get(child_id).is_some_and(|task| state.closing.contains(&task.parent_conversation_id));
    task_closing || state.closing.contains(child_id) || parent_closing
}

fn run_task(manager: SubagentManager, child_id: String, initial_prompt: String) {
    let mut prompt = initial_prompt;
    let mut stop_hook_active = false;
    let mut result_text = String::new();
    let mut attempts = 0usize;
    loop {
        attempts += 1;
        if attempts > 16 {
            finalize_task(
                &manager.inner,
                &child_id,
                Completion::Failed {
                    error: "子代理连续续跑次数过多，已停止".to_owned(), result_text
                },
            );
            return;
        }
        let cancel_requested =
            lock_state(&manager.inner).running.get(&child_id).is_some_and(|task| task.cancel_requested);
        let closing_before_send = child_is_closing(&manager.inner, &child_id);
        if cancel_requested || closing_before_send {
            finalize_task(&manager.inner, &child_id, Completion::Cancelled { result_text });
            return;
        }
        let turn_id: TurnId = match manager.inner.orchestrator.send(&child_id, &prompt) {
            Ok(turn_id) => turn_id,
            Err(error) => {
                if child_is_closing(&manager.inner, &child_id)
                    || lock_state(&manager.inner)
                        .running
                        .get(&child_id)
                        .is_some_and(|task| task.cancel_requested)
                {
                    finalize_task(&manager.inner, &child_id, Completion::Cancelled { result_text });
                } else {
                    finalize_task(
                        &manager.inner,
                        &child_id,
                        Completion::Failed {
                            error: format!("启动子代理回合失败：{}", error.message()),
                            result_text,
                        },
                    );
                }
                return;
            }
        };
        {
            let mut state_guard = lock_state(&manager.inner);
            if let Some(task) = state_guard.running.get_mut(&child_id) {
                task.turn_started = true;
                manager.inner.cv.notify_all();
            }
        }
        // 关闭/删除/退出可能恰好发生在 send 启动会话/进程之后：不要进入 wait_turn，
        // 立即关闭刚重建的会话与 pi 进程并按取消收尾，避免孤儿进程与等待线程卡死。
        if child_is_closing(&manager.inner, &child_id) {
            let _ = manager.inner.orchestrator.close_conversation(&child_id);
            finalize_task(&manager.inner, &child_id, Completion::Cancelled { result_text });
            return;
        }
        if lock_state(&manager.inner).running.get(&child_id).is_some_and(|task| task.cancel_requested) {
            let _ = manager.inner.orchestrator.stop(&child_id);
        }
        let report =
            match manager.inner.orchestrator.wait_turn(&child_id, turn_id, Duration::from_secs(24 * 60 * 60))
            {
                Ok(report) => report,
                Err(error) => {
                    let _ = manager.inner.orchestrator.stop(&child_id);
                    finalize_task(
                        &manager.inner,
                        &child_id,
                        Completion::Failed {
                            error: format!("等待子代理回合失败：{}", error.message()),
                            result_text,
                        },
                    );
                    return;
                }
            };
        result_text = report.assistant_text.clone();
        match report.outcome {
            TurnOutcome::Completed => {
                let record = manager.inner.store.get_subagent(&child_id).ok();
                let context = SubagentHookContext {
                    agent_id: child_id.clone(),
                    agent_type: "subagent".to_owned(),
                    parent_conversation_id: record
                        .as_ref()
                        .map(|record| record.parent_conversation_id.clone())
                        .unwrap_or_default(),
                    root_conversation_id: record
                        .as_ref()
                        .map(|record| record.root_conversation_id.clone())
                        .unwrap_or_default(),
                    name: record.as_ref().map(|record| record.name.clone()).unwrap_or_default(),
                    description: record.as_ref().map(|record| record.description.clone()).unwrap_or_default(),
                    depth: record.as_ref().map(|record| record.depth).unwrap_or(0),
                    agent_transcript_path: manager
                        .inner
                        .orchestrator
                        .get_conversation(&child_id)
                        .ok()
                        .and_then(|meta| meta.session_path),
                    stop_hook_active,
                    last_assistant_message: Some(result_text.clone()),
                };
                let outcome = manager.inner.hooks.on_stop(&context);
                if outcome.stop {
                    finalize_task(&manager.inner, &child_id, Completion::Done { result_text });
                    return;
                }
                if outcome.block && !stop_hook_active {
                    stop_hook_active = true;
                    let next = outcome
                        .reason
                        .filter(|reason| !reason.trim().is_empty())
                        .unwrap_or_else(|| "请根据钩子要求继续完成剩余工作。".to_owned());
                    prompt = next;
                    continue;
                }
                finalize_task(&manager.inner, &child_id, Completion::Done { result_text });
                return;
            }
            TurnOutcome::Aborted => {
                finalize_task(&manager.inner, &child_id, Completion::Cancelled { result_text });
                return;
            }
            TurnOutcome::Interrupted => {
                let closing = lock_state(&manager.inner)
                    .running
                    .get(&child_id)
                    .is_some_and(|task| task.closing || task.cancel_requested);
                if closing {
                    finalize_task(&manager.inner, &child_id, Completion::Cancelled { result_text });
                } else {
                    finalize_task(
                        &manager.inner,
                        &child_id,
                        Completion::Failed { error: "子代理回合被中断".to_owned(), result_text },
                    );
                }
                return;
            }
            TurnOutcome::Failed => {
                finalize_task(
                    &manager.inner,
                    &child_id,
                    Completion::Failed {
                        error: report.error.unwrap_or_else(|| "子代理回合失败".to_owned()),
                        result_text,
                    },
                );
                return;
            }
            TurnOutcome::WaitingForInteraction => {
                let _ = manager.inner.orchestrator.stop(&child_id);
                finalize_task(
                    &manager.inner,
                    &child_id,
                    Completion::Failed {
                        error: "子代理不允许请求用户交互，已停止".to_owned(), result_text
                    },
                );
                return;
            }
            TurnOutcome::Running => {
                finalize_task(
                    &manager.inner,
                    &child_id,
                    Completion::Failed {
                        error: "子代理回合状态异常（仍在运行）".to_owned(), result_text
                    },
                );
                return;
            }
        }
    }
}

fn finalize_task(inner: &Inner, child_id: &str, completion: Completion) {
    let (task, record_opt) = {
        let mut state_guard = lock_state(inner);
        let task = state_guard.running.remove(child_id);
        let record = inner.store.get_subagent(child_id).ok();
        let closing = task.as_ref().is_some_and(|task| task.closing)
            || state_guard.closing.contains(child_id)
            || record
                .as_ref()
                .is_some_and(|record| state_guard.closing.contains(&record.parent_conversation_id))
            || inner.shutdown.load(Ordering::SeqCst);
        if task.is_some() {
            inner.cv.notify_all();
        }
        (task.map(|task| (task, closing)), record)
    };
    let (Some((task, closing)), Some(record)) = (task, record_opt) else {
        return;
    };
    if closing {
        // 竞态重建的 LiveSession/pi 进程可能不在 close_descendants 当时的 target 快照里；
        // 收尾时无条件再关闭一次（幂等），保证被关闭/删除/退出的树不留下空闲子代理进程。
        let _ = inner.orchestrator.close_conversation(child_id);
    }
    let now = now_ms();
    let (done, status, result_text, error) = match completion {
        Completion::Done { result_text } => (true, "done", result_text, None),
        Completion::Failed { error, result_text } => (false, "error", result_text, Some(error)),
        Completion::Cancelled { result_text } => (false, "cancelled", result_text, None),
    };
    let mut updated = record.clone();
    updated.last_turn_completed = Some(done);
    updated.last_turn_ended_at = Some(now);
    let _ = inner.store.update_subagent(&updated);
    let root_id = record.root_conversation_id.clone();
    if !closing && !inner.shutdown.load(Ordering::SeqCst) {
        let text = if result_text.trim().is_empty() {
            match status {
                "done" => "子代理已完成，但没有返回文本。".to_owned(),
                "cancelled" => "子代理已取消。".to_owned(),
                _ => error.clone().unwrap_or_else(|| "子代理执行失败".to_owned()),
            }
        } else {
            result_text
        };
        let notification = SubagentNotification {
            id: format!("subagent-notif-{now}-{}", inner.next_id.fetch_add(1, Ordering::Relaxed)),
            kind: "subagent_completion".to_owned(),
            agent_id: child_id.to_owned(),
            name: record.name.clone(),
            status: status.to_owned(),
            result_text: text,
            error,
            created_at: now,
        };
        {
            let mut state_guard = lock_state(inner);
            if !state_guard.closing.contains(child_id) {
                state_guard
                    .inboxes
                    .entry(task.parent_conversation_id.clone())
                    .or_default()
                    .push_back(notification);
                inner.cv.notify_all();
            }
        }
    }
    inner.cv.notify_all();
    let changed =
        SubagentChanged { root_conversation_id: root_id, conversation_id: Some(child_id.to_owned()) };
    let mut senders = lock_events(inner);
    senders.retain(|sender| sender.send(changed.clone()).is_ok());
}

fn inner_interrupt_descendants(inner: &Inner, conversation_id: &str) {
    let records = inner.store.list_subagents(None, None).unwrap_or_default();
    let by_id: HashMap<&str, &SubagentRecord> =
        records.iter().map(|record| (record.conversation_id.as_str(), record)).collect();
    let targets: Vec<String> = {
        let state_guard = lock_state(inner);
        state_guard
            .running
            .iter()
            .filter(|(child_id, _)| {
                by_id
                    .get(child_id.as_str())
                    .is_some_and(|record| is_descendant(&by_id, conversation_id, record))
            })
            .map(|(child_id, _)| child_id.clone())
            .collect()
    };
    for child_id in targets {
        if let Some(task) = lock_state(inner).running.get_mut(&child_id) {
            task.cancel_requested = true;
        }
        let _ = inner.orchestrator.stop(&child_id);
    }
}

fn inner_close_descendants(inner: &Inner, conversation_id: &str) {
    let records = inner.store.list_subagents(None, None).unwrap_or_default();
    let by_id: HashMap<&str, &SubagentRecord> =
        records.iter().map(|record| (record.conversation_id.as_str(), record)).collect();
    let mut targets: HashSet<String> = records
        .iter()
        .filter(|record| is_descendant(&by_id, conversation_id, record))
        .map(|record| record.conversation_id.clone())
        .collect();
    {
        let state_guard = lock_state(inner);
        for (child_id, task) in &state_guard.running {
            let mut cursor = task.parent_conversation_id.as_str();
            let mut is_desc = false;
            let mut steps = 0;
            while steps < 1024 {
                if cursor == conversation_id {
                    is_desc = true;
                    break;
                }
                let Some(parent_record) = by_id.get(cursor) else {
                    break;
                };
                cursor = parent_record.parent_conversation_id.as_str();
                steps += 1;
            }
            if is_desc {
                targets.insert(child_id.clone());
            }
        }
    }
    let target_ids: Vec<String> = targets.into_iter().collect();
    {
        let mut state_guard = lock_state(inner);
        for target in &target_ids {
            state_guard.closing.insert(target.clone());
            if let Some(task) = state_guard.running.get_mut(target) {
                task.cancel_requested = true;
                task.closing = true;
            }
            state_guard.inboxes.remove(target);
            state_guard.start_contexts.remove(target);
        }
        state_guard.inboxes.remove(conversation_id);
        inner.cv.notify_all();
    }
    for target in target_ids {
        let _ = inner.orchestrator.stop(&target);
        let _ = inner.orchestrator.close_conversation(&target);
    }
}

fn monitor_loop(weak: Weak<Inner>, events: Receiver<SessionEvent>) {
    loop {
        let event = match events.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => event,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if weak.upgrade().is_none() {
                    return;
                }
                continue;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        match &event.kind {
            SessionEventKind::StatusChanged { status: just_contracts::ConversationStatus::Stopping } => {
                inner_interrupt_descendants(&inner, &event.conversation_id);
            }
            SessionEventKind::TurnChanged { turn }
                if matches!(
                    turn.outcome,
                    TurnOutcome::Aborted | TurnOutcome::Interrupted | TurnOutcome::Failed
                ) =>
            {
                inner_interrupt_descendants(&inner, &event.conversation_id);
            }
            SessionEventKind::ConversationDeleted | SessionEventKind::SessionClosed => {
                inner_close_descendants(&inner, &event.conversation_id);
            }
            _ => {}
        }
    }
}

impl std::fmt::Debug for SubagentManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SubagentManager").finish_non_exhaustive()
    }
}

impl Drop for SubagentManager {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            self.inner.shutdown.store(true, Ordering::SeqCst);
            self.inner.cv.notify_all();
        }
    }
}
