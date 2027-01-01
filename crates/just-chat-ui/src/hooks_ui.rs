//! ChatView Hook 运行状态区与历史（纯状态 + 可测试时间语义）。
//!
//! - HookStarted 延迟 300ms 才显示「正在运行<事件>钩子：<statusMessage>」；
//! - HookCompleted 后最多保留 600ms；
//! - 超过 5s 显示耗时（秒，一位小数）；
//! - 同名（event + statusMessage）折叠计数；
//! - 只有带输出（summary/Notice 文本非空）的完成/阻断/失败/取消才进入历史；前缀
//!   「警告：」「停止：」「反馈：」「钩子上下文：」「错误：」。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use just_session::{SessionEvent, SessionEventKind};

/// 运行区延迟显示。
pub const HOOK_RUN_SHOW_DELAY: Duration = Duration::from_millis(300);
/// 完成后最多停留。
pub const HOOK_RUN_LINGER: Duration = Duration::from_millis(600);
/// 超过该耗时显示耗时。
pub const HOOK_SLOW_AFTER: Duration = Duration::from_millis(5000);
/// 历史上限（避免长期会话无限增长）。
pub const HOOK_HISTORY_LIMIT: usize = 100;

/// 把 pi/Codex 事件名映射为中文展示名（用于运行区与历史；未知事件退回「钩子」）。
pub fn hook_event_label_zh(event: &str) -> &'static str {
    match event {
        "SessionStart" => "会话开始",
        "SessionEnd" => "会话结束",
        "UserPromptSubmit" => "提交用户输入",
        "PreToolUse" => "工具调用前",
        "PermissionRequest" => "权限请求",
        "PostToolUse" => "工具调用后",
        "PreCompact" => "压缩前",
        "PostCompact" => "压缩后",
        "Stop" => "回合结束前",
        "PreModelRequest" => "模型请求前",
        "PostModelRequest" => "模型响应后",
        "Interrupt" => "用户中断",
        "SubagentStart" => "子代理开始",
        "SubagentStop" => "子代理结束",
        _ => "钩子",
    }
}

/// Hook 状态码的中文展示（运行状态/信任状态共用）。
pub fn hook_status_label_zh(status: &str) -> &'static str {
    match status {
        "completed" => "已完成",
        "blocked" => "已阻断",
        "failed" => "失败",
        "stopped" => "已停止",
        "new" => "待审查",
        "modified" => "已修改",
        "trusted" => "已信任",
        _ => "已处理",
    }
}

/// 一条折叠后的运行状态行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRunningRow {
    pub event: String,
    pub status_message: Option<String>,
    pub count: usize,
    /// 超过 5s 时的耗时毫秒数。
    pub elapsed_ms: Option<u64>,
}

impl HookRunningRow {
    /// 展示文案（不含折叠计数）：`正在运行<事件>钩子：<statusMessage>`。
    pub fn label(&self) -> String {
        match &self.status_message {
            Some(message) if !message.trim().is_empty() => {
                format!("正在运行{}钩子：{}", self.event, message)
            }
            _ => format!("正在运行{}钩子", self.event),
        }
    }

    /// 完整展示文案（含同名折叠计数与耗时）。
    pub fn display(&self) -> String {
        let mut text = self.label();
        if self.count > 1 {
            text.push_str(&format!(" ×{}", self.count));
        }
        if let Some(elapsed) = self.elapsed_ms {
            text.push_str(&format!("（{:.1} 秒）", elapsed as f64 / 1000.0));
        }
        text
    }
}

/// 一条 Hook 历史记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookHistoryItem {
    pub run_id: Option<String>,
    pub event: String,
    pub status: String,
    pub prefix: &'static str,
    pub text: String,
}

impl HookHistoryItem {
    /// 历史行展示：`• <事件>钩子（<状态>）<前缀><文本>`。
    pub fn display(&self) -> String {
        format!("• {}钩子（{}）{}{}", self.event, hook_status_label_zh(&self.status), self.prefix, self.text)
    }
}

#[derive(Debug, Clone)]
struct ActiveRun {
    event: String,
    status_message: Option<String>,
    started_at: Instant,
    visible: bool,
    slow_shown: bool,
}

#[derive(Debug, Clone)]
struct RecentRun {
    event: String,
    status_message: Option<String>,
    completed_at: Instant,
    duration_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct HooksUiState {
    active: HashMap<String, ActiveRun>,
    recent: HashMap<String, RecentRun>,
    history: Vec<HookHistoryItem>,
    /// (run_id, 规范化文本) → 历史下标（用于把 Completed summary 与随后的 Notice 去重）。
    history_index: HashMap<(String, String), usize>,
    /// 没有 run_id 的 Notice 去重（同一文本连续只留一条）。
    anonymous_seen: HashSet<String>,
    status_by_run: HashMap<String, String>,
}

impl HooksUiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn history(&self) -> &[HookHistoryItem] {
        &self.history
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    pub fn recent_count(&self) -> usize {
        self.recent.len()
    }

    /// 应用一条会话事件；返回状态是否变化。
    pub fn apply_event(&mut self, event: &SessionEvent) -> bool {
        self.apply_event_at(event, Instant::now())
    }

    /// 带指定时间的事件应用（测试用）。
    pub fn apply_event_at(&mut self, event: &SessionEvent, now: Instant) -> bool {
        match &event.kind {
            SessionEventKind::HookStarted { run_id, event, status_message, .. } => {
                self.recent.remove(run_id);
                self.active.insert(
                    run_id.clone(),
                    ActiveRun {
                        event: hook_event_label_zh(event).to_owned(),
                        status_message: status_message.clone(),
                        started_at: now,
                        visible: false,
                        slow_shown: false,
                    },
                );
                true
            }
            SessionEventKind::HookCompleted { run_id, event, status, duration_ms, summary, .. } => {
                let previous = self.active.remove(run_id);
                self.status_by_run.insert(run_id.clone(), status.clone());
                let status_message = previous.and_then(|run| run.status_message);
                self.recent.insert(
                    run_id.clone(),
                    RecentRun {
                        event: hook_event_label_zh(event).to_owned(),
                        status_message,
                        completed_at: now,
                        duration_ms: *duration_ms,
                    },
                );
                if let Some(summary) = summary.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
                    let prefix = prefix_for_summary(event, status);
                    let status_label = normalize_status(status, prefix);
                    self.record_history(
                        Some(run_id.clone()),
                        hook_event_label_zh(event).to_owned(),
                        status_label,
                        prefix,
                        summary.to_owned(),
                    );
                }
                true
            }
            SessionEventKind::HookNotice { run_id, event, kind, text, .. } => {
                let text = text.trim();
                if text.is_empty() {
                    return false;
                }
                let event_name = event.as_deref().map(hook_event_label_zh).unwrap_or("钩子").to_owned();
                let prefix = prefix_for_kind(kind);
                let status = run_id
                    .as_deref()
                    .and_then(|id| self.status_by_run.get(id).cloned())
                    .unwrap_or_else(|| status_for_prefix(prefix).to_owned());
                let status = normalize_status(&status, prefix);
                self.record_history(run_id.clone(), event_name, status, prefix, text.to_owned());
                true
            }
            _ => false,
        }
    }

    fn record_history(
        &mut self,
        run_id: Option<String>,
        event: String,
        status: String,
        prefix: &'static str,
        text: String,
    ) {
        let normalized = normalize_text(&text, prefix);
        if let Some(run_id) = &run_id {
            let key = (run_id.clone(), normalized.clone());
            if let Some(index) = self.history_index.get(&key).copied() {
                if let Some(item) = self.history.get_mut(index) {
                    // Notice 提供更准确的 kind/前缀；保留首次顺序。
                    item.prefix = prefix;
                    item.status = status;
                    if item.event == "钩子" || item.event.is_empty() {
                        item.event = event;
                    }
                }
                return;
            }
            let index = self.history.len();
            self.history_index.insert(key, index);
        } else {
            let key = format!("{event}|{normalized}");
            if !self.anonymous_seen.insert(key) {
                return;
            }
        }
        self.history.push(HookHistoryItem { run_id, event, status, prefix, text });
        if self.history.len() > HOOK_HISTORY_LIMIT {
            let remove = self.history.len() - HOOK_HISTORY_LIMIT;
            self.history.drain(0..remove);
            // 下标失效：重建去重表（历史上限内足够小）。
            self.rebuild_history_index();
        }
    }

    fn rebuild_history_index(&mut self) {
        self.history_index.clear();
        for (index, item) in self.history.iter().enumerate() {
            if let Some(run_id) = &item.run_id {
                let normalized = normalize_text(&item.text, item.prefix);
                self.history_index.insert((run_id.clone(), normalized), index);
            }
        }
    }

    /// 时钟推进：显示延迟、慢耗时阈值与完成 linger 清理；返回状态是否变化。
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for run in self.active.values_mut() {
            if !run.visible && now.saturating_duration_since(run.started_at) >= HOOK_RUN_SHOW_DELAY {
                run.visible = true;
                changed = true;
            }
            if run.visible
                && !run.slow_shown
                && now.saturating_duration_since(run.started_at) >= HOOK_SLOW_AFTER
            {
                run.slow_shown = true;
                changed = true;
            }
        }
        let before = self.recent.len();
        self.recent.retain(|_, run| now.saturating_duration_since(run.completed_at) < HOOK_RUN_LINGER);
        changed || before != self.recent.len()
    }

    /// 当前运行区行（可见的 active + 600ms 内 recent；同名折叠）。
    pub fn running_rows(&self, now: Instant) -> Vec<HookRunningRow> {
        struct Group {
            event: String,
            status_message: Option<String>,
            count: usize,
            elapsed_ms: u64,
        }
        let mut groups: Vec<Group> = Vec::new();
        let mut add = |event: &str, status_message: &Option<String>, elapsed_ms: u64| {
            if let Some(group) = groups.iter_mut().find(|group| {
                group.event == event && group.status_message.as_deref() == status_message.as_deref()
            }) {
                group.count += 1;
                group.elapsed_ms = group.elapsed_ms.max(elapsed_ms);
            } else {
                groups.push(Group {
                    event: event.to_owned(),
                    status_message: status_message.clone(),
                    count: 1,
                    elapsed_ms,
                });
            }
        };
        for run in self.active.values() {
            if !run.visible {
                continue;
            }
            let elapsed_ms =
                now.saturating_duration_since(run.started_at).as_millis().try_into().unwrap_or(u64::MAX);
            add(&run.event, &run.status_message, elapsed_ms);
        }
        for run in self.recent.values() {
            if now.saturating_duration_since(run.completed_at) >= HOOK_RUN_LINGER {
                continue;
            }
            add(&run.event, &run.status_message, run.duration_ms);
        }
        groups.sort_by(|left, right| {
            left.event.cmp(&right.event).then_with(|| left.status_message.cmp(&right.status_message))
        });
        groups
            .into_iter()
            .map(|group| HookRunningRow {
                event: group.event,
                status_message: group.status_message,
                count: group.count,
                elapsed_ms: (group.elapsed_ms >= HOOK_SLOW_AFTER.as_millis() as u64)
                    .then_some(group.elapsed_ms),
            })
            .collect()
    }

    /// 是否没有任何运行/滞留/历史（用于渲染跳过）。
    pub fn is_idle_and_empty(&self) -> bool {
        self.active.is_empty() && self.recent.is_empty() && self.history.is_empty()
    }
}

fn normalize_text(text: &str, prefix: &str) -> String {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix(prefix) { rest.trim().to_owned() } else { trimmed.to_owned() }
}

fn prefix_for_kind(kind: &str) -> &'static str {
    match kind {
        "error" => "错误：",
        "stop" => "停止：",
        "feedback" => "反馈：",
        "hook_context" | "hook context" => "钩子上下文：",
        _ => "警告：",
    }
}

fn prefix_for_summary(event: &str, status: &str) -> &'static str {
    match status {
        "failed" | "stopped" => "错误：",
        "blocked" => match event {
            "Stop" | "SubagentStop" => "停止：",
            "PostToolUse" => "反馈：",
            _ => "警告：",
        },
        _ => "钩子上下文：",
    }
}

fn status_for_prefix(prefix: &str) -> &'static str {
    match prefix {
        "错误：" => "failed",
        "停止：" | "反馈：" => "blocked",
        _ => "completed",
    }
}

fn normalize_status(status: &str, prefix: &str) -> String {
    let trimmed = status.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    status_for_prefix(prefix).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_session::SessionEvent;

    fn started(run_id: &str, event: &str, message: Option<&str>) -> SessionEvent {
        SessionEvent {
            conversation_id: "conv".to_owned(),
            seq: 1,
            at_ms: 0,
            kind: SessionEventKind::HookStarted {
                conversation_id: "conv".to_owned(),
                run_id: run_id.to_owned(),
                event: event.to_owned(),
                status_message: message.map(str::to_owned),
            },
        }
    }

    fn completed(
        run_id: &str,
        event: &str,
        status: &str,
        duration_ms: u64,
        summary: Option<&str>,
    ) -> SessionEvent {
        SessionEvent {
            conversation_id: "conv".to_owned(),
            seq: 2,
            at_ms: 0,
            kind: SessionEventKind::HookCompleted {
                conversation_id: "conv".to_owned(),
                run_id: run_id.to_owned(),
                event: event.to_owned(),
                status: status.to_owned(),
                duration_ms,
                summary: summary.map(str::to_owned),
            },
        }
    }

    fn notice(run_id: Option<&str>, event: Option<&str>, kind: &str, text: &str) -> SessionEvent {
        SessionEvent {
            conversation_id: "conv".to_owned(),
            seq: 3,
            at_ms: 0,
            kind: SessionEventKind::HookNotice {
                conversation_id: "conv".to_owned(),
                run_id: run_id.map(str::to_owned),
                event: event.map(str::to_owned),
                kind: kind.to_owned(),
                text: text.to_owned(),
            },
        }
    }

    #[test]
    fn started_is_delayed_300ms_and_collapses_same_name() {
        let base = Instant::now();
        let mut state = HooksUiState::new();
        state.apply_event_at(&started("run-1", "PreToolUse", Some("检查命令")), base);
        state.apply_event_at(&started("run-2", "PreToolUse", Some("检查命令")), base);
        assert!(state.running_rows(base).is_empty());
        assert!(!state.tick(base + Duration::from_millis(299)));
        assert!(state.tick(base + Duration::from_millis(300)));
        assert!(!state.tick(base + Duration::from_millis(301)));
        let rows = state.running_rows(base + Duration::from_millis(350));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].display(), "正在运行工具调用前钩子：检查命令 ×2");
        // Different statusMessage is not collapsed.
        state.apply_event_at(&started("run-3", "PreToolUse", Some("另一个")), base);
        state.tick(base + Duration::from_millis(400));
        let rows = state.running_rows(base + Duration::from_millis(400));
        assert_eq!(rows.len(), 2);
        // No statusMessage format.
        state.apply_event_at(&started("run-4", "Stop", None), base);
        state.tick(base + Duration::from_millis(400));
        let rows = state.running_rows(base + Duration::from_millis(400));
        assert!(rows.iter().any(|row| row.label() == "正在运行回合结束前钩子"));
    }

    #[test]
    fn completion_lingers_max_600ms_and_shows_elapsed_after_5s() {
        let base = Instant::now();
        let mut state = HooksUiState::new();
        state.apply_event_at(&started("run-1", "PostToolUse", None), base);
        state.tick(base + Duration::from_millis(300));
        let rows = state.running_rows(base + Duration::from_millis(4_000));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].elapsed_ms, None);
        // Cross the 5s threshold: tick reports a change so the UI repaints.
        assert!(state.tick(base + Duration::from_millis(5_000)));
        let rows = state.running_rows(base + Duration::from_millis(5_500));
        assert_eq!(rows[0].elapsed_ms, Some(5_500));
        assert!(rows[0].display().contains("5.5 秒"));
        // Complete: lingers up to 600ms with no history when summary is empty.
        state.apply_event_at(
            &completed("run-1", "PostToolUse", "completed", 5_600, None),
            base + Duration::from_millis(5_600),
        );
        assert_eq!(state.active_count(), 0);
        assert!(state.history().is_empty(), "silent fast hook leaves no history");
        let rows = state.running_rows(base + Duration::from_millis(5_700));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].elapsed_ms, Some(5_600));
        assert!(!state.tick(base + Duration::from_millis(6_199)));
        assert!(state.tick(base + Duration::from_millis(6_200)));
        assert!(state.running_rows(base + Duration::from_millis(6_200)).is_empty());
    }

    #[test]
    fn only_output_enters_history_and_completed_notice_is_deduplicated() {
        let base = Instant::now();
        let mut state = HooksUiState::new();
        // Silent completion: no history.
        state.apply_event_at(&started("r1", "PreToolUse", None), base);
        state.apply_event_at(&completed("r1", "PreToolUse", "completed", 5, None), base);
        assert!(state.history().is_empty());
        // Completed summary + following notice with same text: single item, notice prefix wins.
        state.apply_event_at(&started("r2", "PostToolUse", None), base);
        state.apply_event_at(&completed("r2", "PostToolUse", "blocked", 12, Some("结果已替换")), base);
        state.apply_event_at(&notice(Some("r2"), Some("PostToolUse"), "feedback", "结果已替换"), base);
        assert_eq!(state.history().len(), 1);
        assert_eq!(state.history()[0].prefix, "反馈：");
        assert_eq!(state.history()[0].status, "blocked");
        assert_eq!(state.history()[0].display(), "• 工具调用后钩子（已阻断）反馈：结果已替换");
        // Error notice / context notice / stop notice prefixes.
        state.apply_event_at(&notice(Some("r3"), Some("PreToolUse"), "error", "执行超时"), base);
        state.apply_event_at(&notice(Some("r4"), Some("SessionStart"), "hook_context", "隐藏上下文"), base);
        state.apply_event_at(&notice(Some("r5"), Some("Stop"), "stop", "继续完成"), base);
        state.apply_event_at(&notice(Some("r6"), Some("UserPromptSubmit"), "warning", "提醒"), base);
        let prefixes: Vec<&str> = state.history().iter().map(|item| item.prefix).collect();
        assert_eq!(prefixes, vec!["反馈：", "错误：", "钩子上下文：", "停止：", "警告："]);
        // Empty text never enters history.
        let before = state.history().len();
        state.apply_event_at(&notice(Some("r7"), Some("Stop"), "warning", "   "), base);
        assert_eq!(state.history().len(), before);
    }
}
