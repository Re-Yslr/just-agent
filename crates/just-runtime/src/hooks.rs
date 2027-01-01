//! HookRuntime：14 事件调度、并发/超时/async/取消、运行状态事件、信任状态与管理视图数据。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use just_hooks::{
    execute_handler, HookCommandRunner, HookDefinition, HookEvent, HookExecution, HookHandler,
    HookInvocation, HookIssue, HookIssueSeverity, HookRunStatus, HookScope, HookTrustRecord, HookTrustStatus,
    ParsedHooksFile,
};
use just_platform_win::CancellationToken;
use just_session::SessionEventKind;
use just_session::SessionOrchestrator;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::notifications::{NotificationQueue, RuntimeNotification};
use crate::state::KeyValueStore;

/// `hooks.state.` 键前缀。
pub const HOOK_STATE_PREFIX: &str = "hooks.state.";

/// 每会话 Hook 运行日志环形缓冲上限。
pub const HOOK_RUN_LOG_LIMIT: usize = 256;

/// 一次 Hook handler 运行日志（每会话最多保留 256 条，支持导出 JSON）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRunLogEntry {
    pub conversation_id: String,
    pub run_id: String,
    pub event: String,
    pub handler_key: String,
    pub handler_index: usize,
    pub source: String,
    pub scope: String,
    pub mode: String,
    pub outcome: String,
    pub duration_ms: u64,
    pub timestamp_ms: u64,
}

/// 项目工作区上下文（仅 trusted 才加载/列出/参与信任审查项目 hooks）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookWorkspace {
    pub root: PathBuf,
    pub trusted: bool,
}

/// Hook 运行状态事件 sink（由宿主转发为 SessionEventKind；测试可记录）。
pub trait HookEventSink: Send + Sync {
    fn hook_started(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status_message: Option<&str>,
    );
    fn hook_completed(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status: HookRunStatus,
        duration_ms: u64,
        summary: Option<&str>,
    );
    fn hook_notice(
        &self,
        conversation_id: &str,
        run_id: Option<&str>,
        event: Option<HookEvent>,
        kind: &str,
        text: &str,
    );
}

/// 丢弃所有运行状态事件（测试/无 UI 场景）。
#[derive(Default)]
pub struct NullHookEventSink;

impl HookEventSink for NullHookEventSink {
    fn hook_started(&self, _: &str, _: &str, _: HookEvent, _: Option<&str>) {}
    fn hook_completed(&self, _: &str, _: &str, _: HookEvent, _: HookRunStatus, _: u64, _: Option<&str>) {}
    fn hook_notice(&self, _: &str, _: Option<&str>, _: Option<HookEvent>, _: &str, _: &str) {}
}

/// 记录用 sink（单测/诊断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookSinkEvent {
    Started {
        conversation_id: String,
        run_id: String,
        event: HookEvent,
        status_message: Option<String>,
    },
    Completed {
        conversation_id: String,
        run_id: String,
        event: HookEvent,
        status: HookRunStatus,
        duration_ms: u64,
        summary: Option<String>,
    },
    Notice {
        conversation_id: String,
        run_id: Option<String>,
        event: Option<HookEvent>,
        kind: String,
        text: String,
    },
}

/// 内存记录 sink。
#[derive(Default)]
pub struct RecordingHookEventSink {
    events: Mutex<Vec<HookSinkEvent>>,
}

impl RecordingHookEventSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> Vec<HookSinkEvent> {
        self.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

impl HookEventSink for RecordingHookEventSink {
    fn hook_started(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status_message: Option<&str>,
    ) {
        self.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(HookSinkEvent::Started {
            conversation_id: conversation_id.to_owned(),
            run_id: run_id.to_owned(),
            event,
            status_message: status_message.map(str::to_owned),
        });
    }

    fn hook_completed(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status: HookRunStatus,
        duration_ms: u64,
        summary: Option<&str>,
    ) {
        self.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(HookSinkEvent::Completed {
            conversation_id: conversation_id.to_owned(),
            run_id: run_id.to_owned(),
            event,
            status,
            duration_ms,
            summary: summary.map(str::to_owned),
        });
    }

    fn hook_notice(
        &self,
        conversation_id: &str,
        run_id: Option<&str>,
        event: Option<HookEvent>,
        kind: &str,
        text: &str,
    ) {
        self.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(HookSinkEvent::Notice {
            conversation_id: conversation_id.to_owned(),
            run_id: run_id.map(str::to_owned),
            event,
            kind: kind.to_owned(),
            text: text.to_owned(),
        });
    }
}

/// 运行状态/通知转发到 just-session 事件总线的 sink。
///
/// 使用独立线程串行转发，避免 PermissionRequest hooks 在编排器持有 state 锁时同步回调
/// `emit_runtime_event` 造成死锁。
pub struct OrchestratorHookEventSink {
    tx: Mutex<Option<std::sync::mpsc::Sender<(String, SessionEventKind)>>>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl OrchestratorHookEventSink {
    pub fn new(orchestrator: SessionOrchestrator) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<(String, SessionEventKind)>();
        let join = thread::Builder::new()
            .name("just-runtime-hook-events".to_owned())
            .spawn(move || {
                while let Ok((conversation_id, kind)) = rx.recv() {
                    let _ = orchestrator.emit_runtime_event(&conversation_id, kind);
                }
            })
            .ok();
        Self { tx: Mutex::new(Some(tx)), join: Mutex::new(join) }
    }

    fn send(&self, conversation_id: &str, kind: SessionEventKind) {
        let tx = self.tx.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        if let Some(tx) = tx {
            let _ = tx.send((conversation_id.to_owned(), kind));
        }
    }
}

impl HookEventSink for OrchestratorHookEventSink {
    fn hook_started(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status_message: Option<&str>,
    ) {
        self.send(
            conversation_id,
            SessionEventKind::HookStarted {
                conversation_id: conversation_id.to_owned(),
                run_id: run_id.to_owned(),
                event: event.codex_name().to_owned(),
                status_message: status_message.map(str::to_owned),
            },
        );
    }

    fn hook_completed(
        &self,
        conversation_id: &str,
        run_id: &str,
        event: HookEvent,
        status: HookRunStatus,
        duration_ms: u64,
        summary: Option<&str>,
    ) {
        self.send(
            conversation_id,
            SessionEventKind::HookCompleted {
                conversation_id: conversation_id.to_owned(),
                run_id: run_id.to_owned(),
                event: event.codex_name().to_owned(),
                status: status.as_str().to_owned(),
                duration_ms,
                summary: summary.filter(|text| !text.trim().is_empty()).map(str::to_owned),
            },
        );
    }

    fn hook_notice(
        &self,
        conversation_id: &str,
        run_id: Option<&str>,
        event: Option<HookEvent>,
        kind: &str,
        text: &str,
    ) {
        self.send(
            conversation_id,
            SessionEventKind::HookNotice {
                conversation_id: conversation_id.to_owned(),
                run_id: run_id.map(str::to_owned),
                event: event.map(|event| event.codex_name().to_owned()),
                kind: kind.to_owned(),
                text: text.to_owned(),
            },
        );
    }
}

impl Drop for OrchestratorHookEventSink {
    fn drop(&mut self) {
        let _ = self.tx.lock().map(|mut tx| tx.take());
        if let Ok(mut join) = self.join.lock() {
            if let Some(join) = join.take() {
                let _ = join.join();
            }
        }
    }
}

/// 供 `/runtime/event` 与扩展权限门使用的 Hook 决策。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel: Option<bool>,
    #[serde(default, rename = "continue", skip_serializing_if = "Option::is_none")]
    pub continue_: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_behavior: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_message: Option<String>,
}

impl HookDecision {
    pub fn is_blocked(&self) -> bool {
        self.block == Some(true)
    }
}

/// 管理视图的一条 hook。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookEntryView {
    pub key: String,
    pub event: String,
    pub event_name: String,
    pub description: String,
    pub path: String,
    pub scope: String,
    pub group_index: usize,
    pub handler_index: usize,
    pub matcher: String,
    pub command: String,
    pub timeout_secs: u64,
    #[serde(rename = "async")]
    pub async_: bool,
    pub status_message: Option<String>,
    pub title: String,
    pub additional_context_limit: usize,
    pub on_failure: String,
    pub hash: String,
    pub status: HookTrustStatus,
    pub enabled: bool,
    pub trusted: bool,
    pub runnable: bool,
}

/// 管理视图 Issue。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookIssueView {
    pub path: String,
    pub event: Option<String>,
    pub severity: String,
    pub message: String,
}

/// 管理视图数据（/hooks 与设置页共用）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookCatalog {
    pub entries: Vec<HookEntryView>,
    pub issues: Vec<HookIssueView>,
    pub pending_review: usize,
    pub installed: usize,
    pub active: usize,
    pub files: Vec<String>,
}

impl HookCatalog {
    pub fn event_entries(&self, event: HookEvent) -> Vec<&HookEntryView> {
        self.entries.iter().filter(|entry| entry.event == event.codex_name()).collect()
    }

    pub fn has_pending_review(&self) -> bool {
        self.pending_review > 0
    }
}

/// SubagentStart/SubagentStop 同步执行上下文（供 03 合并时接）。
#[derive(Debug, Clone)]
pub struct SubagentHookContext {
    /// 父会话 id（payload 的 session_id）。
    pub parent_session_id: String,
    pub parent_transcript_path: String,
    pub agent_id: String,
    pub agent_transcript_path: String,
    pub cwd: String,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    pub workspace: Option<HookWorkspace>,
    pub stop_hook_active: bool,
    pub last_assistant_message: Option<String>,
}

struct AsyncLimiter {
    counts: Mutex<HashMap<String, usize>>,
    cv: Condvar,
}

impl AsyncLimiter {
    fn new() -> Self {
        Self { counts: Mutex::new(HashMap::new()), cv: Condvar::new() }
    }

    fn acquire(&self, session_id: &str, token: &CancellationToken) -> bool {
        let mut counts = self.counts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if token.is_cancelled() {
                return false;
            }
            let count = counts.get(session_id).copied().unwrap_or(0);
            if count < 8 {
                counts.insert(session_id.to_owned(), count + 1);
                return true;
            }
            let (next, _) = self
                .cv
                .wait_timeout(counts, Duration::from_millis(50))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            counts = next;
        }
    }

    fn release(&self, session_id: &str) {
        let mut counts = self.counts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = counts.get_mut(session_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(session_id);
            }
        }
        self.cv.notify_all();
    }
}

/// Hook 调度运行时。
pub struct HookRuntime {
    runner: Arc<dyn HookCommandRunner>,
    store: Arc<dyn KeyValueStore>,
    data_dir: PathBuf,
    sink: Arc<dyn HookEventSink>,
    notifications: Arc<NotificationQueue>,
    active_cancels: Arc<Mutex<HashMap<String, (String, CancellationToken)>>>,
    async_limiter: Arc<AsyncLimiter>,
    run_logs: Arc<Mutex<HashMap<String, VecDeque<HookRunLogEntry>>>>,
}

impl HookRuntime {
    pub fn new(
        runner: Arc<dyn HookCommandRunner>,
        store: Arc<dyn KeyValueStore>,
        data_dir: impl Into<PathBuf>,
        sink: Arc<dyn HookEventSink>,
        notifications: Arc<NotificationQueue>,
    ) -> Self {
        Self {
            runner,
            store,
            data_dir: data_dir.into(),
            sink,
            notifications,
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            async_limiter: Arc::new(AsyncLimiter::new()),
            run_logs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 指定会话的 Hook 运行日志（按时间顺序，最多 256 条）。
    pub fn run_log(&self, conversation_id: &str) -> Vec<HookRunLogEntry> {
        self.run_logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(conversation_id)
            .map(|entries| entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 导出指定会话的 Hook 运行日志为 JSON（供诊断/复制保存）。
    pub fn export_run_log_json(&self, conversation_id: &str) -> Result<String, String> {
        serde_json::to_string_pretty(&self.run_log(conversation_id)).map_err(|error| error.to_string())
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn sink(&self) -> &Arc<dyn HookEventSink> {
        &self.sink
    }

    fn load_definitions(
        &self,
        workspace: Option<&HookWorkspace>,
    ) -> (Vec<HookDefinition>, Vec<HookIssue>, Vec<PathBuf>) {
        let mut definitions = Vec::new();
        let mut issues = Vec::new();
        let mut files = Vec::new();
        let mut seen_files = Vec::new();
        let global = self.data_dir.join("hooks.json");
        if global.exists() {
            let parsed = just_hooks::load_hooks_file(&global, HookScope::Global);
            collect_parsed(parsed, &mut definitions, &mut issues);
            files.push(global);
            seen_files.push(just_hooks::normalize_absolute_path(files.last().unwrap_or(&PathBuf::new())));
        }
        if let Some(workspace) = workspace {
            if workspace.trusted {
                let project = workspace.root.join(".just").join("hooks.json");
                if project.exists() {
                    let normalized = just_hooks::normalize_absolute_path(&project);
                    if !seen_files.contains(&normalized) {
                        let parsed = just_hooks::load_hooks_file(&project, HookScope::Project);
                        collect_parsed(parsed, &mut definitions, &mut issues);
                        files.push(project);
                    }
                }
            }
        }
        (definitions, issues, files)
    }

    fn record_for(&self, key: &str) -> HookTrustRecord {
        let storage_key = format!("{HOOK_STATE_PREFIX}{key}");
        match self.store.get(&storage_key) {
            Ok(Some(raw)) => serde_json::from_str::<HookTrustRecord>(&raw).unwrap_or_default(),
            _ => HookTrustRecord::default(),
        }
    }

    fn write_record(&self, key: &str, record: &HookTrustRecord) -> Result<(), String> {
        let storage_key = format!("{HOOK_STATE_PREFIX}{key}");
        let raw = serde_json::to_string(record).map_err(|error| error.to_string())?;
        self.store.set(&storage_key, &raw)
    }

    /// 管理视图/启动审查数据（全局 + 指定受信项目工作区）。
    pub fn catalog(&self, workspace: Option<&HookWorkspace>) -> HookCatalog {
        let (definitions, issues, files) = self.load_definitions(workspace);
        let mut entries = Vec::with_capacity(definitions.len());
        let mut pending_review = 0usize;
        let mut active = 0usize;
        for definition in &definitions {
            let record = self.record_for(&definition.key);
            let status = record.status(&definition.hash);
            let runnable = record.is_runnable(&definition.hash);
            if status != HookTrustStatus::Trusted {
                pending_review += 1;
            }
            if runnable {
                active += 1;
            }
            entries.push(HookEntryView {
                key: definition.key.clone(),
                event: definition.event.codex_name().to_owned(),
                event_name: definition.event.codex_name().to_owned(),
                description: definition.event.description_zh().to_owned(),
                path: definition.path.to_string_lossy().into_owned(),
                scope: match definition.scope {
                    HookScope::Global => "global".to_owned(),
                    HookScope::Project => "project".to_owned(),
                },
                group_index: definition.group_index,
                handler_index: definition.handler_index,
                matcher: definition.matcher.canonical(),
                command: definition.handler.command.clone(),
                timeout_secs: definition.handler.timeout_secs,
                async_: definition.handler.async_,
                status_message: definition.handler.status_message.clone(),
                title: definition.handler.status_message.clone().unwrap_or_else(|| "未命名钩子".to_owned()),
                additional_context_limit: definition.handler.additional_context_limit,
                on_failure: definition.handler.on_failure.clone(),
                hash: definition.hash.clone(),
                status,
                enabled: record.enabled,
                trusted: status == HookTrustStatus::Trusted,
                runnable,
            });
        }
        HookCatalog {
            installed: entries.len(),
            pending_review,
            active,
            entries,
            issues: issues.iter().map(issue_view).collect(),
            files: files.iter().map(|path| path.to_string_lossy().into_owned()).collect(),
        }
    }

    /// 信任单个 hook 的当前定义哈希。
    pub fn trust_hook(&self, key: &str, workspace: Option<&HookWorkspace>) -> Result<(), String> {
        let (definitions, _, _) = self.load_definitions(workspace);
        let definition = definitions
            .iter()
            .find(|definition| definition.key == key)
            .ok_or_else(|| format!("找不到 Hook「{key}」"))?;
        let mut record = self.record_for(key);
        record.trust(&definition.hash);
        self.write_record(key, &record)
    }

    /// 启用/禁用 hook。待审（非 Trusted）不可切换启用状态。
    pub fn set_hook_enabled(
        &self,
        key: &str,
        enabled: bool,
        workspace: Option<&HookWorkspace>,
    ) -> Result<(), String> {
        let (definitions, _, _) = self.load_definitions(workspace);
        let definition = definitions
            .iter()
            .find(|definition| definition.key == key)
            .ok_or_else(|| format!("找不到 Hook「{key}」"))?;
        let mut record = self.record_for(key);
        if record.status(&definition.hash) != HookTrustStatus::Trusted {
            return Err("待审查或已修改的 Hook 不能切换启用状态，请先信任当前定义".to_owned());
        }
        record.enabled = enabled;
        self.write_record(key, &record)
    }

    /// 信任当前扫描到的全部待审/已修改 hook；返回信任条数。
    pub fn trust_all(&self, workspace: Option<&HookWorkspace>) -> Result<usize, String> {
        let (definitions, _, _) = self.load_definitions(workspace);
        let mut count = 0usize;
        for definition in &definitions {
            let mut record = self.record_for(&definition.key);
            if record.status(&definition.hash) == HookTrustStatus::Trusted {
                continue;
            }
            record.trust(&definition.hash);
            self.write_record(&definition.key, &record)?;
            count += 1;
        }
        Ok(count)
    }

    fn matcher_candidate(invocation: &HookInvocation) -> Option<&str> {
        invocation
            .extra
            .get("tool_name")
            .or_else(|| invocation.extra.get("agent_type"))
            .and_then(Value::as_str)
    }

    fn register_cancel(&self, run_id: &str, session_id: &str, token: CancellationToken) {
        self.active_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(run_id.to_owned(), (session_id.to_owned(), token));
    }

    fn unregister_cancel(&self, run_id: &str) {
        self.active_cancels.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(run_id);
    }

    /// 取消某会话全部未完成同步/异步 hook（SessionEnd/关闭会话）。
    pub fn cancel_session(&self, session_id: &str) {
        let tokens: Vec<CancellationToken> = self
            .active_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, (session, _))| session == session_id)
            .map(|(_, (_, token))| token.clone())
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    /// 当前未完成 hook 数（测试/诊断）。
    pub fn active_runs(&self) -> usize {
        self.active_cancels.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).len()
    }

    /// 调度一个 Hook 事件：并发执行所有匹配且受信启用的同步 handler，异步 handler 后台运行。
    pub fn dispatch(
        &self,
        event: HookEvent,
        invocation: &HookInvocation,
        workspace: Option<&HookWorkspace>,
    ) -> HookDecision {
        let (definitions, _, _) = self.load_definitions(workspace);
        let candidate = Self::matcher_candidate(invocation);
        let matching: Vec<&HookDefinition> = definitions
            .iter()
            .filter(|definition| definition.event == event)
            .filter(|definition| definition.matcher.matches(candidate))
            .filter(|definition| self.record_for(&definition.key).is_runnable(&definition.hash))
            .collect();
        if matching.is_empty() {
            return HookDecision::default();
        }
        let stdin = invocation.to_json().to_string();
        let cwd = if invocation.cwd.trim().is_empty() { None } else { Some(Path::new(&invocation.cwd)) };
        let conversation_id = invocation.session_id.clone();

        let mut sync_defs = Vec::new();
        let mut async_defs = Vec::new();
        for definition in matching {
            if definition.handler.async_ {
                async_defs.push(definition);
            } else {
                sync_defs.push(definition);
            }
        }

        let mut sync_runs = Vec::new();
        for definition in sync_defs {
            let run_id = uuid::Uuid::new_v4().to_string();
            let token = CancellationToken::new();
            self.register_cancel(&run_id, &conversation_id, token.clone());
            self.sink.hook_started(
                &conversation_id,
                &run_id,
                event,
                definition.handler.status_message.as_deref(),
            );
            sync_runs.push((run_id, definition.clone(), token));
        }

        let mut results: Vec<(usize, String, HookDefinition, HookExecution)> = Vec::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (index, (run_id, definition, token)) in sync_runs.iter().enumerate() {
                let runner = Arc::clone(&self.runner);
                let handler = &definition.handler;
                let stdin_ref = &stdin;
                let run_id = run_id.clone();
                let token = token.clone();
                let definition = definition.clone();
                handles.push(scope.spawn(move || {
                    let execution = execute_handler(runner.as_ref(), event, handler, stdin_ref, cwd, token);
                    (index, run_id, definition, execution)
                }));
            }
            for handle in handles {
                if let Ok(value) = handle.join() {
                    results.push(value);
                }
            }
        });
        results.sort_by_key(|(index, _, _, _)| *index);

        let mut decision = HookDecision::default();
        let mut overall: Option<HookRunStatus> = None;
        for (_, run_id, definition, execution) in results {
            self.unregister_cancel(&run_id);
            let (status, mut execution) = normalize_status(event, &definition.handler, execution);
            let summary = execution
                .reason
                .clone()
                .or_else(|| execution.error.clone())
                .or_else(|| execution.output.additional_context.clone())
                .or_else(|| execution.output.system_message.clone());
            self.sink.hook_completed(
                &conversation_id,
                &run_id,
                event,
                status,
                execution.duration_ms,
                summary.as_deref(),
            );
            record_run_log(
                &self.run_logs,
                HookRunLogEntry {
                    conversation_id: conversation_id.clone(),
                    run_id: run_id.clone(),
                    event: event.codex_name().to_owned(),
                    handler_key: definition.key.clone(),
                    handler_index: definition.handler_index,
                    source: definition.path.to_string_lossy().into_owned(),
                    scope: scope_name(definition.scope).to_owned(),
                    mode: "sync".to_owned(),
                    outcome: status.as_str().to_owned(),
                    duration_ms: execution.duration_ms,
                    timestamp_ms: now_ms(),
                },
            );
            log_slow_or_failed(&conversation_id, &run_id, event, status, execution.duration_ms);
            emit_notices(&*self.sink, &conversation_id, &run_id, event, status, &execution);
            merge_execution(&mut decision, event, &execution);
            overall = Some(merge_status(overall, status));
            execution.stdout.clear();
            execution.stderr.clear();
        }
        if let Some(status) = overall {
            decision.status = Some(status.as_str().to_owned());
        }

        for definition in async_defs {
            self.spawn_async(
                event,
                definition.clone(),
                stdin.clone(),
                cwd.map(Path::to_path_buf),
                conversation_id.clone(),
            );
        }
        decision
    }

    fn spawn_async(
        &self,
        event: HookEvent,
        definition: HookDefinition,
        stdin: String,
        cwd: Option<PathBuf>,
        conversation_id: String,
    ) {
        let run_id = uuid::Uuid::new_v4().to_string();
        let token = CancellationToken::new();
        self.register_cancel(&run_id, &conversation_id, token.clone());
        self.sink.hook_started(
            &conversation_id,
            &run_id,
            event,
            definition.handler.status_message.as_deref(),
        );
        let runner = Arc::clone(&self.runner);
        let sink = Arc::clone(&self.sink);
        let notifications = Arc::clone(&self.notifications);
        let active_cancels = Arc::clone(&self.active_cancels);
        let limiter = Arc::clone(&self.async_limiter);
        let run_logs = Arc::clone(&self.run_logs);
        let session_id = conversation_id.clone();
        let run_id_for_thread = run_id.clone();
        let log_handler_key = definition.key.clone();
        let log_handler_index = definition.handler_index;
        let log_source = definition.path.to_string_lossy().into_owned();
        let log_scope = scope_name(definition.scope).to_owned();
        let spawned = thread::Builder::new().name(format!("just-hook-async-{run_id}")).spawn(move || {
            let acquired = limiter.acquire(&session_id, &token);
            let execution = if acquired {
                let execution = execute_handler(
                    runner.as_ref(),
                    event,
                    &definition.handler,
                    &stdin,
                    cwd.as_deref(),
                    token.clone(),
                );
                limiter.release(&session_id);
                execution
            } else {
                HookExecution {
                    status: HookRunStatus::Stopped,
                    output: Default::default(),
                    reason: None,
                    error: Some("Hook 已取消".to_owned()),
                    exit_code: None,
                    duration_ms: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }
            };
            active_cancels.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&run_id_for_thread);
            let (status, execution) = if token.is_cancelled() && execution.status == HookRunStatus::Failed {
                let mut execution = execution;
                execution.status = HookRunStatus::Stopped;
                execution.error = Some("Hook 已取消".to_owned());
                (HookRunStatus::Stopped, execution)
            } else {
                let (status, execution) = normalize_status(event, &definition.handler, execution);
                (status, execution)
            };
            let summary = execution
                .reason
                .clone()
                .or_else(|| execution.error.clone())
                .or_else(|| execution.output.additional_context.clone())
                .or_else(|| execution.output.system_message.clone());
            sink.hook_completed(
                &session_id,
                &run_id_for_thread,
                event,
                status,
                execution.duration_ms,
                summary.as_deref(),
            );
            record_run_log(
                &run_logs,
                HookRunLogEntry {
                    conversation_id: session_id.clone(),
                    run_id: run_id_for_thread.clone(),
                    event: event.codex_name().to_owned(),
                    handler_key: definition.key.clone(),
                    handler_index: definition.handler_index,
                    source: definition.path.to_string_lossy().into_owned(),
                    scope: scope_name(definition.scope).to_owned(),
                    mode: "async".to_owned(),
                    outcome: status.as_str().to_owned(),
                    duration_ms: execution.duration_ms,
                    timestamp_ms: now_ms(),
                },
            );
            log_slow_or_failed(&session_id, &run_id_for_thread, event, status, execution.duration_ms);
            emit_notices(&*sink, &session_id, &run_id_for_thread, event, status, &execution);
            // async 不能 block/rewrite；仅将模型可见输出送入通知队列。
            let output = &execution.output;
            let mut notice_text = None;
            if let Some(context) = &output.additional_context {
                notice_text = Some(format!("hook context: {context}"));
            }
            if let Some(message) = &output.system_message {
                let text = format!("warning: {message}");
                notice_text = Some(match notice_text {
                    Some(previous) => format!("{previous}\n{text}"),
                    None => text,
                });
            }
            if let Some(reason) = &output.stop_reason {
                let text = format!("stop: {reason}");
                notice_text = Some(match notice_text {
                    Some(previous) => format!("{previous}\n{text}"),
                    None => text,
                });
            }
            if let Some(text) = notice_text {
                let notification = RuntimeNotification::hook_context(
                    event.codex_name(),
                    run_id_for_thread.clone(),
                    text.clone(),
                );
                notifications.push(&session_id, notification);
                sink.hook_notice(&session_id, Some(&run_id_for_thread), Some(event), "hook_context", &text);
            }
        });
        if spawned.is_err() {
            self.unregister_cancel(&run_id);
            record_run_log(
                &self.run_logs,
                HookRunLogEntry {
                    conversation_id: conversation_id.clone(),
                    run_id: run_id.clone(),
                    event: event.codex_name().to_owned(),
                    handler_key: log_handler_key,
                    handler_index: log_handler_index,
                    source: log_source,
                    scope: log_scope,
                    mode: "async".to_owned(),
                    outcome: HookRunStatus::Failed.as_str().to_owned(),
                    duration_ms: 0,
                    timestamp_ms: now_ms(),
                },
            );
            log_slow_or_failed(&conversation_id, &run_id, event, HookRunStatus::Failed, 0);
            self.sink.hook_completed(
                &conversation_id,
                &run_id,
                event,
                HookRunStatus::Failed,
                0,
                Some("无法启动异步 Hook 线程"),
            );
            self.sink.hook_notice(
                &conversation_id,
                Some(&run_id),
                Some(event),
                "error",
                "无法启动异步 Hook 线程",
            );
        }
    }

    /// 子代理启动前同步执行 SubagentStart（供 03 合并时适配 SubagentLifecycleHooks）。
    pub fn subagent_start(&self, context: &SubagentHookContext) -> HookDecision {
        self.dispatch_subagent(HookEvent::SubagentStart, context)
    }

    /// 子代理结束前同步执行 SubagentStop（block/exit2 可要求继续该子代理）。
    pub fn subagent_stop(&self, context: &SubagentHookContext) -> HookDecision {
        self.dispatch_subagent(HookEvent::SubagentStop, context)
    }

    fn dispatch_subagent(&self, event: HookEvent, context: &SubagentHookContext) -> HookDecision {
        let mut invocation = HookInvocation::new(
            event,
            context.parent_session_id.clone(),
            context.parent_transcript_path.clone(),
            context.cwd.clone(),
        );
        invocation.model = context.model.clone();
        invocation.permission_mode = context.permission_mode.clone();
        invocation.extra.insert("agent_id".to_owned(), Value::String(context.agent_id.clone()));
        invocation.extra.insert("agent_type".to_owned(), Value::String("subagent".to_owned()));
        invocation
            .extra
            .insert("agent_transcript_path".to_owned(), Value::String(context.agent_transcript_path.clone()));
        if event == HookEvent::SubagentStop {
            invocation.extra.insert("stop_hook_active".to_owned(), Value::Bool(context.stop_hook_active));
            if let Some(message) = &context.last_assistant_message {
                invocation.extra.insert("last_assistant_message".to_owned(), Value::String(message.clone()));
            }
        }
        self.dispatch(event, &invocation, context.workspace.as_ref())
    }
}

fn scope_name(scope: HookScope) -> &'static str {
    match scope {
        HookScope::Global => "global",
        HookScope::Project => "project",
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_millis() as u64).unwrap_or(0)
}

fn record_run_log(logs: &Mutex<HashMap<String, VecDeque<HookRunLogEntry>>>, entry: HookRunLogEntry) {
    let mut logs = logs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let queue = logs.entry(entry.conversation_id.clone()).or_default();
    queue.push_back(entry);
    while queue.len() > HOOK_RUN_LOG_LIMIT {
        queue.pop_front();
    }
}

/// 慢（≥5s）或失败运行写 tracing 警告日志（字段含事件/结果/耗时/会话与 run id）。
fn log_slow_or_failed(
    conversation_id: &str,
    run_id: &str,
    event: HookEvent,
    status: HookRunStatus,
    duration_ms: u64,
) {
    if duration_ms >= 5_000 || status == HookRunStatus::Failed {
        tracing::warn!(
            conversation_id,
            run_id,
            event = event.codex_name(),
            outcome = status.as_str(),
            duration_ms,
            "hook run slow or failed"
        );
    }
}

fn collect_parsed(
    parsed: ParsedHooksFile,
    definitions: &mut Vec<HookDefinition>,
    issues: &mut Vec<HookIssue>,
) {
    definitions.extend(parsed.hooks);
    issues.extend(parsed.issues);
}

fn issue_view(issue: &HookIssue) -> HookIssueView {
    HookIssueView {
        path: issue.path.to_string_lossy().into_owned(),
        event: issue.event.map(|event| event.codex_name().to_owned()),
        severity: match issue.severity {
            HookIssueSeverity::Warning => "warning".to_owned(),
            HookIssueSeverity::Error => "error".to_owned(),
        },
        message: issue.message.clone(),
    }
}

fn normalize_status(
    event: HookEvent,
    handler: &HookHandler,
    execution: HookExecution,
) -> (HookRunStatus, HookExecution) {
    let mut execution = execution;
    if execution.status == HookRunStatus::Failed && handler.blocks_on_failure() && event.is_blockable() {
        let reason =
            format!("Hook 执行失败（onFailure=block）：{}", execution.error.as_deref().unwrap_or("未知错误"));
        execution.status = HookRunStatus::Blocked;
        execution.reason = Some(reason.clone());
        execution.output.block = true;
        execution.output.block_reason = Some(reason);
    }
    (execution.status, execution)
}

fn merge_status(current: Option<HookRunStatus>, next: HookRunStatus) -> HookRunStatus {
    fn rank(status: HookRunStatus) -> u8 {
        match status {
            HookRunStatus::Blocked => 4,
            HookRunStatus::Failed => 3,
            HookRunStatus::Stopped => 2,
            HookRunStatus::Completed => 1,
        }
    }
    match current {
        Some(current) if rank(current) >= rank(next) => current,
        _ => next,
    }
}

fn emit_notices(
    sink: &dyn HookEventSink,
    conversation_id: &str,
    run_id: &str,
    event: HookEvent,
    status: HookRunStatus,
    execution: &HookExecution,
) {
    if let Some(error) = &execution.error {
        sink.hook_notice(conversation_id, Some(run_id), Some(event), "error", error);
    }
    if let Some(message) = &execution.output.system_message {
        sink.hook_notice(conversation_id, Some(run_id), Some(event), "warning", message);
    }
    if let Some(context) = &execution.output.additional_context {
        sink.hook_notice(conversation_id, Some(run_id), Some(event), "hook_context", context);
    }
    if status == HookRunStatus::Blocked {
        let kind = match event {
            HookEvent::Stop | HookEvent::SubagentStop => "stop",
            HookEvent::PostToolUse => "feedback",
            _ => "warning",
        };
        if let Some(reason) = &execution.reason {
            sink.hook_notice(conversation_id, Some(run_id), Some(event), kind, reason);
        }
    }
}

fn append_opt(target: &mut Option<String>, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    match target {
        Some(existing) => {
            existing.push_str("\n\n");
            existing.push_str(value);
        }
        None => *target = Some(value.to_owned()),
    }
}

fn merge_execution(decision: &mut HookDecision, event: HookEvent, execution: &HookExecution) {
    let output = &execution.output;
    if let Some(continue_) = output.continue_ {
        // continue:false 一旦出现即优先，不能被后续 handler 的 continue:true 覆盖。
        if !continue_ || decision.continue_ != Some(false) {
            decision.continue_ = Some(continue_);
        }
        if !continue_ {
            if let Some(reason) = &output.stop_reason {
                append_opt(&mut decision.reason, reason);
            }
            if event == HookEvent::PreCompact {
                decision.cancel = Some(true);
            }
        }
    }
    if let Some(message) = &output.system_message {
        append_opt(&mut decision.system_message, message);
    }
    if let Some(context) = &output.additional_context {
        append_opt(&mut decision.additional_context, context);
    }
    if let Some(updated) = &output.updated_input {
        decision.updated_input = Some(updated.clone());
    }
    if let Some(decision_value) = output.permission_decision {
        let value = match decision_value {
            just_hooks::PermissionDecision::Allow => "allow",
            just_hooks::PermissionDecision::Deny => "deny",
            just_hooks::PermissionDecision::Ask => "ask",
        };
        decision.permission_decision = Some(value.to_owned());
        if let Some(reason) = &output.permission_decision_reason {
            decision.permission_decision_reason = Some(reason.clone());
        }
        match decision_value {
            just_hooks::PermissionDecision::Deny => {
                decision.block = Some(true);
                append_opt(
                    &mut decision.reason,
                    output
                        .permission_decision_reason
                        .as_deref()
                        .unwrap_or("PreToolUse Hook 拒绝了该工具调用"),
                );
            }
            just_hooks::PermissionDecision::Ask => {
                // 不支持 ask：记 failed 并继续（fail-open）。
                decision.status = Some("failed".to_owned());
            }
            just_hooks::PermissionDecision::Allow => {}
        }
    }
    if let Some(behavior) = output.permission_behavior {
        let value = match behavior {
            just_hooks::PermissionBehavior::Allow => "allow",
            just_hooks::PermissionBehavior::Deny => "deny",
        };
        // 任一 deny 优先。
        if decision.permission_behavior.as_deref() != Some("deny") {
            decision.permission_behavior = Some(value.to_owned());
        }
        if value == "deny" {
            if let Some(message) = &output.permission_message {
                decision.permission_message = Some(message.clone());
            }
        }
    }
    if output.block {
        let reason = output
            .block_reason
            .clone()
            .or_else(|| execution.reason.clone())
            .unwrap_or_else(|| "Hook 阻断了该操作".to_owned());
        match event {
            HookEvent::PreCompact => {
                decision.cancel = Some(true);
                append_opt(&mut decision.reason, &reason);
            }
            HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::UserPromptSubmit
            | HookEvent::Stop
            | HookEvent::SubagentStop => {
                decision.block = Some(true);
                append_opt(&mut decision.reason, &reason);
            }
            _ => {
                append_opt(&mut decision.system_message, &reason);
            }
        }
    }
    if execution.status == HookRunStatus::Failed {
        if let Some(error) = &execution.error {
            append_opt(&mut decision.system_message, error);
        }
    }
}
