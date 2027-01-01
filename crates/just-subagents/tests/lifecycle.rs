//! 工单 03 子代理全生命周期测试（fake pi + 真实 SessionOrchestrator/SQLite）。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use just_contracts::{ConversationOrigin, PermissionPreset};
use just_pi::PiConfig;
use just_session::{PiSupervisor, SessionOrchestrator, TranscriptEntry};
use just_settings::SettingsService;
use just_store::SqliteStore;
use just_subagents::{
    NoopSubagentHooks, SubagentEntry, SubagentHookContext, SubagentHookOutcome, SubagentLifecycleHooks,
    SubagentManager, SubagentNotification, SubagentPermissionContext, SubagentPermissionOutcome,
    SubagentStatus, SubagentToolContext, SubagentToolError, handle_subagent_tool, validate_subagent_name,
};
use serde_json::json;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("just-session")
        .join("tests")
        .join("fixtures")
        .join("fake-pi.mjs")
}

struct Harness {
    temp: TempDir,
    orchestrator: SessionOrchestrator,
    manager: SubagentManager,
    workspace_id: String,
    root: String,
}

impl Harness {
    fn new() -> Self {
        Self::with_hooks(Arc::new(NoopSubagentHooks))
    }

    fn with_hooks(hooks: Arc<dyn SubagentLifecycleHooks>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let workspace_path = temp.path().join("workspace");
        fs::create_dir_all(&workspace_path).unwrap();
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
            // 高并发 CI/并行编译负载下 fake-pi 启动与慢回合可能超过 5s；放宽请求超时避免测试环境抖动。
            .with_timeouts(Duration::from_secs(20), Duration::from_secs(2));
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_path.to_string_lossy().as_ref(), "测试工作区", true)
            .unwrap();
        let root = orchestrator.create_conversation(Some(&workspace.id), "主会话").unwrap().id;
        let manager = SubagentManager::new(orchestrator.clone(), hooks);
        Self { temp, orchestrator, manager, workspace_id: workspace.id, root }
    }

    fn wait_entries(&self, root: &str, predicate: impl Fn(&[SubagentEntry]) -> bool) -> Vec<SubagentEntry> {
        let deadline = Instant::now() + WAIT;
        loop {
            let items = self.manager.snapshot_for(root).items;
            if predicate(&items) {
                return items;
            }
            assert!(Instant::now() < deadline, "等待子代理状态超时：{items:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_done(&self, root: &str, count: usize) -> Vec<SubagentEntry> {
        self.wait_entries(root, |items| {
            items.len() >= count && items.iter().all(|entry| entry.status != SubagentStatus::Running)
        })
    }

    fn wait_running(&self, root: &str, count: usize) -> Vec<SubagentEntry> {
        self.wait_entries(root, |items| {
            items.iter().filter(|entry| entry.status == SubagentStatus::Running).count() >= count
        })
    }

    /// 等待子代理的 pi 进程真正启动，避免父停止/关闭恰好发生在 spawn 尚未启动进程的窗口。
    fn wait_process_running(&self, conversation_id: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            if self.orchestrator.snapshot(conversation_id).is_ok_and(|snapshot| snapshot.process_running) {
                return;
            }
            assert!(Instant::now() < deadline, "等待子代理 pi 进程启动超时：{conversation_id}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn take_notifications(&self, recipient: &str, count: usize) -> Vec<SubagentNotification> {
        let mut out = Vec::new();
        let deadline = Instant::now() + WAIT;
        while out.len() < count {
            out.extend(self.manager.poll_or_wait_notifications(recipient, 500));
            if Instant::now() >= deadline {
                panic!("等待通知超时：已收到 {} 条", out.len());
            }
        }
        out
    }

    /// 从共享收件箱取匹配的通知；其它子代理的通知允许先到并被消费（父收件箱按完成时间 FIFO）。
    fn wait_notification(
        &self,
        recipient: &str,
        matches: impl Fn(&SubagentNotification) -> bool,
    ) -> SubagentNotification {
        let deadline = Instant::now() + WAIT;
        let mut skipped = Vec::new();
        loop {
            for notification in self.manager.poll_or_wait_notifications(recipient, 200) {
                if matches(&notification) {
                    return notification;
                }
                skipped.push(notification);
            }
            assert!(Instant::now() < deadline, "等待匹配通知超时；已跳过其它通知：{skipped:?}");
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.manager.shutdown();
        let _ = self.orchestrator.close_all();
        let _ = &self.temp;
    }
}

struct AllowHooks;

impl SubagentLifecycleHooks for AllowHooks {
    fn on_start(&self, _ctx: &SubagentHookContext) -> SubagentHookOutcome {
        SubagentHookOutcome {
            additional_context: vec!["隐藏上下文：只读任务".to_owned()],
            ..SubagentHookOutcome::default()
        }
    }

    fn on_stop(&self, _ctx: &SubagentHookContext) -> SubagentHookOutcome {
        SubagentHookOutcome::default()
    }

    fn on_permission_request(&self, ctx: &SubagentPermissionContext) -> SubagentPermissionOutcome {
        if ctx.tool_name == "bash" {
            SubagentPermissionOutcome::Allow
        } else {
            SubagentPermissionOutcome::Undecided
        }
    }
}

struct StopBlockOnce {
    stop_calls: AtomicUsize,
    stop_hook_active_seen: AtomicUsize,
}

impl SubagentLifecycleHooks for StopBlockOnce {
    fn on_start(&self, _ctx: &SubagentHookContext) -> SubagentHookOutcome {
        SubagentHookOutcome::default()
    }

    fn on_stop(&self, ctx: &SubagentHookContext) -> SubagentHookOutcome {
        let call = self.stop_calls.fetch_add(1, Ordering::SeqCst);
        if ctx.stop_hook_active {
            self.stop_hook_active_seen.fetch_add(1, Ordering::SeqCst);
        }
        if call == 0 {
            SubagentHookOutcome {
                block: true,
                reason: Some("继续完成".to_owned()),
                ..SubagentHookOutcome::default()
            }
        } else {
            SubagentHookOutcome::default()
        }
    }
}

#[test]
fn name_validation_follows_rules() {
    for good in ["explorer", "agent-1", "a", "team/research", "x-y/z-1"] {
        assert!(validate_subagent_name(good).is_ok(), "{good}");
    }
    for bad in
        ["", "lead", "team/lead", "Agent", "1agent", "a_b", "a..b", "a/", "/a", "a//b", &"a".repeat(33)]
    {
        assert!(validate_subagent_name(bad).is_err(), "{bad}");
    }
}

#[test]
fn spawn_returns_immediately_lists_preorder_and_wait_consumes_notifications_once() {
    let harness = Harness::new();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let first = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "研究现有实现", "prompt": "hello", "name": "explorer"}),
    )
    .unwrap();
    let first_id = first["agent_id"].as_str().unwrap().to_owned();
    assert_eq!(first["name"], "explorer");

    let second = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "审查改动", "prompt": "world"}),
    )
    .unwrap();
    assert_eq!(second["name"], "agent-1");

    let items = harness.wait_done(&harness.root, 2);
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|entry| entry.status == SubagentStatus::Done));
    assert_eq!(items[0].name, "explorer");
    assert_eq!(items[1].name, "agent-1");

    let list = handle_subagent_tool(&harness.manager, &ctx, "list_agents", &json!({})).unwrap();
    assert_eq!(list["running"], 0);
    assert_eq!(list["limit"], 8);
    assert_eq!(list["agents"].as_array().unwrap().len(), 2);
    assert_eq!(list["agents"][0]["status"], "done");
    assert_eq!(list["agents"][0]["last_turn_completed"], true);

    let wait =
        handle_subagent_tool(&harness.manager, &ctx, "wait_agent", &json!({"timeout_ms": 10000})).unwrap();
    assert_eq!(wait["timedOut"], false);
    let notifications = wait["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 2);
    for notification in notifications {
        assert!(notification.get("agent_id").is_some());
        assert!(notification.get("name").is_some());
        assert_eq!(notification["status"], "done");
        assert!(notification["result_text"].as_str().is_some_and(|text| !text.is_empty()));
    }
    assert!(harness.manager.take_completion_notifications(&harness.root).is_empty(), "通知不能重复消费");
    let invalid = handle_subagent_tool(&harness.manager, &ctx, "wait_agent", &json!({"timeout_ms": 9999}));
    assert_eq!(invalid.unwrap_err().code(), "invalid_input");
    let _ = first_id;
}

#[test]
fn depth_concurrency_and_duplicate_names_are_enforced() {
    let harness = Harness::new();
    harness.orchestrator.settings().set_subagents_max_depth(1).unwrap();
    harness.orchestrator.settings().set_subagents_max_concurrent(1).unwrap();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let first = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "慢任务", "prompt": "slow", "name": "slow-one"}),
    )
    .unwrap();
    let child_id = first["agent_id"].as_str().unwrap().to_owned();
    harness.wait_running(&harness.root, 1);
    let busy = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "第二个", "prompt": "hello"}),
    )
    .unwrap_err();
    assert_eq!(busy.code(), "conflict");
    assert!(busy.message().contains("最多同时运行 1 个子代理"), "{busy}");
    let duplicate = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "重名", "prompt": "hello", "name": "slow-one"}),
    )
    .unwrap_err();
    assert_eq!(duplicate.code(), "conflict");
    let lead = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "保留名", "prompt": "hello", "name": "lead"}),
    )
    .unwrap_err();
    assert_eq!(lead.code(), "invalid_input");
    let invalid = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "非法名", "prompt": "hello", "name": "Bad_Name"}),
    )
    .unwrap_err();
    assert_eq!(invalid.code(), "invalid_input");
    let empty = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "  ", "prompt": "hello"}),
    )
    .unwrap_err();
    assert_eq!(empty.code(), "invalid_input");

    harness.wait_done(&harness.root, 1);
    let notifications = harness.take_notifications(&harness.root, 1);
    assert_eq!(notifications[0].agent_id, child_id);
    let child_ctx = SubagentToolContext::new(child_id.clone());
    let grandchild = handle_subagent_tool(
        &harness.manager,
        &child_ctx,
        "subagent",
        &json!({"description": "第二层", "prompt": "hello"}),
    )
    .unwrap_err();
    assert_eq!(grandchild.code(), "not_allowed");
    assert!(grandchild.message().contains("最大子代理嵌套深度"));

    harness.orchestrator.settings().set_subagents_max_depth(2).unwrap();
    harness.orchestrator.settings().set_subagents_max_concurrent(2).unwrap();
    let grandchild = handle_subagent_tool(
        &harness.manager,
        &child_ctx,
        "subagent",
        &json!({"description": "第二层", "prompt": "hello", "name": "grand"}),
    )
    .unwrap();
    let grandchild_id = grandchild["agent_id"].as_str().unwrap().to_owned();
    assert_eq!(harness.orchestrator.store().get_subagent(&grandchild_id).unwrap().depth, 2);
    harness.wait_done(&child_id, 1);
    let grand_notifications = harness.take_notifications(&child_id, 1);
    assert_eq!(grand_notifications[0].agent_id, grandchild_id);
    harness.orchestrator.settings().set_subagents_enabled(false).unwrap();
    let disabled = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "禁用", "prompt": "hello"}),
    )
    .unwrap_err();
    assert_eq!(disabled.code(), "not_allowed");
}

#[test]
fn send_message_steers_running_then_resumes_done_conversation() {
    let harness = Harness::new();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let spawned = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "慢任务", "prompt": "slow", "name": "runner"}),
    )
    .unwrap();
    harness.wait_running(&harness.root, 1);
    let steered = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "send_message",
        &json!({"agent": "runner", "message": "追加引导"}),
    )
    .unwrap();
    assert!(matches!(steered["status"].as_str(), Some("steered" | "queued" | "started")));
    assert!(steered["message_id"].as_str().is_some());
    harness.wait_done(&harness.root, 1);
    let first = harness.take_notifications(&harness.root, 1);
    assert_eq!(first[0].status, "done", "first notification: {:?}", first[0]);

    let resumed = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "send_message",
        &json!({"agent": "runner", "message": "第二次"}),
    )
    .unwrap();
    assert_eq!(resumed["status"], "started");
    harness.wait_entries(&harness.root, |items| {
        items.first().is_some_and(|entry| entry.status == SubagentStatus::Done)
            && items.first().is_some_and(|entry| entry.last_turn_completed == Some(true))
    });
    let second = harness.take_notifications(&harness.root, 1);
    assert_eq!(second[0].status, "done");
    assert!(second[0].result_text.contains("回复：第二次"), "{}", second[0].result_text);
    assert_eq!(second[0].agent_id, spawned["agent_id"].as_str().unwrap());
    let child_snapshot = harness.orchestrator.snapshot(spawned["agent_id"].as_str().unwrap()).unwrap();
    assert!(child_snapshot.entries.iter().any(
        |entry| matches!(entry, TranscriptEntry::Assistant { text, .. } if text.contains("回复：第二次"))
    ));
}

#[test]
fn interrupt_only_works_for_descendants_and_session_can_resume() {
    let harness = Harness::new();
    harness.orchestrator.settings().set_subagents_max_depth(2).unwrap();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let first = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "慢任务", "prompt": "slow", "name": "runner"}),
    )
    .unwrap();
    let child_id = first["agent_id"].as_str().unwrap().to_owned();
    let second = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "另一个任务", "prompt": "slow", "name": "sibling"}),
    )
    .unwrap();
    let _sibling_id = second["agent_id"].as_str().unwrap().to_owned();
    harness.wait_running(&harness.root, 2);
    let child_ctx = SubagentToolContext::new(child_id.clone());
    let root_err = handle_subagent_tool(
        &harness.manager,
        &child_ctx,
        "interrupt_agent",
        &json!({"agent": harness.root}),
    )
    .unwrap_err();
    assert_eq!(root_err.code(), "not_allowed");
    let sibling_err =
        handle_subagent_tool(&harness.manager, &child_ctx, "interrupt_agent", &json!({"agent": "sibling"}))
            .unwrap_err();
    assert_eq!(sibling_err.code(), "not_allowed");

    let accepted =
        handle_subagent_tool(&harness.manager, &ctx, "interrupt_agent", &json!({"agent": "runner"})).unwrap();
    assert_eq!(accepted["accepted"], true);
    let items = harness.wait_entries(&harness.root, |items| {
        items.iter().any(|entry| entry.name == "runner" && entry.status == SubagentStatus::Inactive)
    });
    assert!(items.iter().any(|entry| entry.name == "runner" && entry.status == SubagentStatus::Inactive));
    // 父收件箱按完成时间 FIFO：sibling 的慢回复可能先到，必须按 agent_id 等待 runner 的取消通知。
    let cancelled = harness.wait_notification(&harness.root, |notification| {
        notification.agent_id == child_id && notification.status == "cancelled"
    });
    assert_eq!(cancelled.agent_id, child_id);
    assert_eq!(cancelled.name, "runner");
    assert_eq!(cancelled.status, "cancelled");

    let resumed = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "send_message",
        &json!({"agent": "runner", "message": "继续"}),
    )
    .unwrap();
    assert_eq!(resumed["status"], "started");
    harness.wait_entries(&harness.root, |items| {
        items.iter().any(|entry| entry.name == "runner" && entry.status == SubagentStatus::Done)
    });
    // 续跑完成后同样不能假设下一条必是 runner；循环取到 agent_id == runner 的 done 通知为止。
    let done = harness.wait_notification(&harness.root, |notification| {
        notification.agent_id == child_id && notification.status == "done"
    });
    assert_eq!(done.agent_id, child_id);
    assert_eq!(done.name, "runner");
    assert_eq!(done.status, "done");
    assert!(done.result_text.contains("回复：继续"), "{}", done.result_text);
}

#[test]
fn subagent_approval_auto_denied_unless_hook_allows() {
    let harness = Harness::new();
    harness.orchestrator.set_permission(&harness.root, PermissionPreset::ReadOnly).unwrap();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let denied = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "执行命令", "prompt": "approval-bash", "name": "guarded"}),
    )
    .unwrap();
    let denied_id = denied["agent_id"].as_str().unwrap().to_owned();
    harness.wait_done(&harness.root, 1);
    let notifications = harness.take_notifications(&harness.root, 1);
    assert_eq!(notifications[0].status, "done");
    assert!(notifications[0].result_text.contains("操作已被拒绝"), "{}", notifications[0].result_text);
    let snapshot = harness.orchestrator.snapshot(&denied_id).unwrap();
    assert!(snapshot.pending_interactions.is_empty());
    assert!(snapshot.entries.iter().any(|entry| matches!(entry, TranscriptEntry::Notice { text, .. } if text.contains("子代理无法请求审批，已自动拒绝工具调用 bash"))));

    let allowed_harness = Harness::with_hooks(Arc::new(AllowHooks));
    allowed_harness.orchestrator.set_permission(&allowed_harness.root, PermissionPreset::ReadOnly).unwrap();
    let allowed_ctx = SubagentToolContext::new(allowed_harness.root.clone());
    let allowed = handle_subagent_tool(
        &allowed_harness.manager,
        &allowed_ctx,
        "subagent",
        &json!({"description": "执行命令", "prompt": "approval-bash", "name": "allowed"}),
    )
    .unwrap();
    let allowed_id = allowed["agent_id"].as_str().unwrap().to_owned();
    assert_eq!(
        allowed_harness.manager.take_start_context(&allowed_id),
        vec!["隐藏上下文：只读任务".to_owned()]
    );
    allowed_harness.wait_done(&allowed_harness.root, 1);
    let allowed_notifications = allowed_harness.take_notifications(&allowed_harness.root, 1);
    assert!(
        allowed_notifications[0].result_text.contains("工具已执行完成"),
        "{}",
        allowed_notifications[0].result_text
    );
}

#[test]
fn stop_hook_blocks_once_and_respects_stop_hook_active() {
    let hooks = Arc::new(StopBlockOnce {
        stop_calls: AtomicUsize::new(0),
        stop_hook_active_seen: AtomicUsize::new(0),
    });
    let harness = Harness::with_hooks(hooks.clone());
    let ctx = SubagentToolContext::new(harness.root.clone());
    let spawned = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "钩子测试", "prompt": "hello", "name": "hooked"}),
    )
    .unwrap();
    let _ = spawned;
    harness.wait_done(&harness.root, 1);
    let notifications = harness.take_notifications(&harness.root, 1);
    assert_eq!(notifications[0].status, "done");
    assert!(notifications[0].result_text.contains("回复：继续完成"), "{}", notifications[0].result_text);
    assert_eq!(hooks.stop_calls.load(Ordering::SeqCst), 2);
    assert_eq!(hooks.stop_hook_active_seen.load(Ordering::SeqCst), 1);
}

#[test]
fn parent_stop_cascades_and_parent_close_discards_notifications() {
    let harness = Harness::new();
    let ctx = SubagentToolContext::new(harness.root.clone());
    let first = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "慢任务", "prompt": "slow", "name": "runner"}),
    )
    .unwrap();
    let first_id = first["agent_id"].as_str().unwrap().to_owned();
    harness.wait_running(&harness.root, 1);
    harness.wait_process_running(&first_id);
    harness.orchestrator.send(&harness.root, "slow").unwrap();
    harness.orchestrator.stop(&harness.root).unwrap();
    let deadline = Instant::now() + WAIT;
    while harness.manager.running_count(&harness.root) != 0 {
        assert!(Instant::now() < deadline, "父停止未级联到子代理");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = harness.manager.take_completion_notifications(&harness.root);
    let _ = harness.manager.take_completion_notifications(&first_id);

    let second = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "关闭测试", "prompt": "slow", "name": "closing"}),
    )
    .unwrap();
    let second_id = second["agent_id"].as_str().unwrap().to_owned();
    harness.wait_running(&harness.root, 1);
    harness.wait_process_running(&second_id);
    harness.manager.push_notification(
        &harness.root,
        just_subagents::SubagentNotification {
            id: "stale".to_owned(),
            kind: "subagent_completion".to_owned(),
            agent_id: second_id.clone(),
            name: "closing".to_owned(),
            status: "done".to_owned(),
            result_text: "stale".to_owned(),
            error: None,
            created_at: 1,
        },
    );
    harness.manager.close_descendants(&harness.root);
    assert!(harness.manager.take_completion_notifications(&harness.root).is_empty());
    let deadline = Instant::now() + WAIT;
    while harness.manager.running_count(&harness.root) != 0 {
        assert!(Instant::now() < deadline, "父关闭未终止子代理");
        std::thread::sleep(Duration::from_millis(20));
    }
    let snapshot = harness.orchestrator.snapshot(&second_id).unwrap();
    assert!(!snapshot.process_running);
    assert!(harness.manager.take_completion_notifications(&harness.root).is_empty());
}

#[test]
fn close_immediately_after_spawn_does_not_leak_child_process() {
    const ITERATIONS: usize = 20;
    for iteration in 0..ITERATIONS {
        let harness = Harness::new();
        let ctx = SubagentToolContext::new(harness.root.clone());
        let spawned = handle_subagent_tool(
            &harness.manager,
            &ctx,
            "subagent",
            &json!({"description": format!("立即关闭 {iteration}"), "prompt": "slow", "name": "closing"}),
        )
        .unwrap();
        let child_id = spawned["agent_id"].as_str().unwrap().to_owned();
        harness.wait_running(&harness.root, 1);
        // B2 回归：故意不等 wait_process_running，模拟父关闭/删除/重启紧跟子代理派生。
        harness.manager.close_descendants(&harness.root);
        let deadline = Instant::now() + WAIT;
        loop {
            let snapshot = harness.orchestrator.snapshot(&child_id).unwrap();
            let running = harness.manager.running_count(&harness.root);
            if running == 0 && !snapshot.process_running {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "iteration {iteration}: close 后仍遗留运行状态 running={running} process_running={}",
                snapshot.process_running
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let items = harness.manager.snapshot_for(&harness.root).items;
        assert!(
            items.iter().all(|entry| entry.status != SubagentStatus::Running),
            "iteration {iteration}: 关闭后仍有 running 条目 {items:?}"
        );
        assert!(
            harness.manager.take_completion_notifications(&harness.root).is_empty(),
            "iteration {iteration}: 关闭后不应再投递子代理通知"
        );
    }
}
#[test]
fn settings_overrides_inheritance_and_fresh_context() {
    let harness = Harness::new();
    let provider = harness
        .orchestrator
        .settings()
        .create_provider(just_settings::ProviderInput::new(
            "测试提供商",
            "https://api.example.com/v1",
            just_contracts::ProviderApi::OpenAiCompletions,
        ))
        .unwrap();
    let model_a = harness
        .orchestrator
        .settings()
        .create_model(&provider.id, just_settings::ModelInput::new("Alpha", "alpha", 1000, 100))
        .unwrap();
    let model_b = harness
        .orchestrator
        .settings()
        .create_model(&provider.id, just_settings::ModelInput::new("Beta", "beta", 1000, 100))
        .unwrap();
    let mut parent = harness.orchestrator.get_conversation(&harness.root).unwrap();
    parent.model_ref = Some(model_a.id.clone());
    parent.thinking = Some("low".to_owned());
    harness.orchestrator.store().update_conversation(&parent).unwrap();
    harness.orchestrator.send_and_wait(&harness.root, "parent-only", WAIT).unwrap();

    let ctx = SubagentToolContext::new(harness.root.clone());
    let inherited = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "继承测试", "prompt": "hello", "name": "inherit"}),
    )
    .unwrap();
    let inherited_id = inherited["agent_id"].as_str().unwrap().to_owned();
    harness.wait_done(&harness.root, 1);
    let inherited_meta = harness.orchestrator.get_conversation(&inherited_id).unwrap();
    assert_eq!(inherited_meta.model_ref.as_deref(), Some(model_a.id.as_str()));
    assert_eq!(inherited_meta.thinking.as_deref(), Some("low"));
    let inherited_snapshot = harness.orchestrator.snapshot(&inherited_id).unwrap();
    assert!(
        !inherited_snapshot.entries.iter().any(|entry| match entry {
            TranscriptEntry::User { text, .. } | TranscriptEntry::Assistant { text, .. } =>
                text.contains("parent-only"),
            _ => false,
        }),
        "子代理必须是 fresh 上下文，不继承父历史"
    );
    harness.take_notifications(&harness.root, 1);

    harness.orchestrator.settings().set_subagent_default_model(Some(&model_b.id)).unwrap();
    harness.orchestrator.settings().set_subagent_default_thinking(Some("high")).unwrap();
    let overridden = handle_subagent_tool(
        &harness.manager,
        &ctx,
        "subagent",
        &json!({"description": "覆盖测试", "prompt": "hello", "name": "override"}),
    )
    .unwrap();
    let overridden_id = overridden["agent_id"].as_str().unwrap().to_owned();
    harness.wait_done(&harness.root, 2);
    let overridden_meta = harness.orchestrator.get_conversation(&overridden_id).unwrap();
    assert_eq!(overridden_meta.model_ref.as_deref(), Some(model_b.id.as_str()));
    assert_eq!(overridden_meta.thinking.as_deref(), Some("high"));
    let _ = &harness.workspace_id;
    let _ = ConversationOrigin::Subagent;
    let _: Option<SubagentToolError> = None;
}
