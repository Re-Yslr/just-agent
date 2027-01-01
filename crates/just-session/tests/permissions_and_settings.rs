//! JA-10 权限审批、模型/思考/提示词切换与会话级持久化测试。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use just_contracts::{ConversationStatus, PermissionPreset, PromptMode, ProviderApi, ThinkingLevel};
use just_pi::{InteractionResponse, PiConfig};
use just_session::{
    EntryStatus, PiSupervisor, SessionEvent, SessionEventKind, SessionOrchestrator, SessionSnapshot,
    StopStatus, ToolStatus, TranscriptEntry, TurnOutcome,
};
use just_settings::{
    ApprovalAnswer, ModelInput, PromptPresetInput, ProviderInput, SettingsService, ToolKind,
};
use just_store::SqliteStore;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(8);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

struct Harness {
    _temp: TempDir,
    data_dir: PathBuf,
    orchestrator: SessionOrchestrator,
    workspace_id: String,
}

#[allow(clippy::new_without_default)]
impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let workspace_path = temp.path().join("workspace");
        fs::create_dir_all(&workspace_path).expect("workspace dir");
        let orchestrator = Self::open_orchestrator(&data_dir);
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_path.to_string_lossy().as_ref(), "测试工作区", true)
            .expect("workspace");
        Self { _temp: temp, data_dir, orchestrator, workspace_id: workspace.id }
    }

    fn open_orchestrator(data_dir: &Path) -> SessionOrchestrator {
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        SessionOrchestrator::new(store, settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2))
    }

    fn new_conversation(&self) -> String {
        self.orchestrator
            .create_conversation(Some(&self.workspace_id), "测试对话")
            .expect("create conversation")
            .id
    }

    fn add_models(&self) -> Models {
        let settings = self.orchestrator.settings();
        let provider = settings
            .create_provider(ProviderInput::new(
                "Fake Provider",
                "https://example.invalid/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .expect("provider");
        let levels = vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::XHigh,
        ];
        let a = settings
            .create_model(
                &provider.id,
                ModelInput::new("模型甲", "good-model-a", 128_000, 8_000)
                    .with_reasoning_levels(levels.clone()),
            )
            .expect("model a");
        let rejected = settings
            .create_model(
                &provider.id,
                ModelInput::new("被拒绝模型", "rejected-model", 128_000, 8_000)
                    .with_reasoning_levels(levels.clone()),
            )
            .expect("model rejected");
        let c = settings
            .create_model(
                &provider.id,
                ModelInput::new("模型丙", "good-model-c", 64_000, 4_000).with_reasoning_levels(levels),
            )
            .expect("model c");
        let low = settings
            .create_model(
                &provider.id,
                ModelInput::new("低推理模型", "good-model-d", 64_000, 4_000)
                    .with_reasoning_levels(vec![ThinkingLevel::Off, ThinkingLevel::Low]),
            )
            .expect("model low");
        settings.set_global_default_model(Some(&a.id)).expect("default model");
        Models { a: a.id, rejected: rejected.id, c: c.id, low: low.id }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.orchestrator.close_all();
    }
}

struct Models {
    a: String,
    rejected: String,
    c: String,
    low: String,
}

fn wait_until<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("等待条件超时（{} ms）", timeout.as_millis());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn snapshot(orch: &SessionOrchestrator, conv: &str) -> SessionSnapshot {
    orch.snapshot(conv).expect("snapshot")
}

fn last_tool(entries: &[TranscriptEntry]) -> Option<(ToolStatus, Option<String>)> {
    entries.iter().rev().find_map(|entry| match entry {
        TranscriptEntry::ToolCall { status, error, .. } => Some((*status, error.clone())),
        _ => None,
    })
}

fn count_kind(events: &[SessionEvent], predicate: impl Fn(&SessionEventKind) -> bool) -> usize {
    events.iter().filter(|event| predicate(&event.kind)).count()
}

#[test]
fn permission_approval_flow_allows_rejects_and_policy_denies() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    assert_eq!(orch.get_conversation(&conv).unwrap().permission, PermissionPreset::FullAccess);
    let sub = orch.subscribe();

    // 默认 FullAccess：普通工具不询问，直接完成。
    let report = orch.send_and_wait(&conv, "approval-write-inside", WAIT).expect("full access turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    let mut events = Vec::new();
    while let Ok(event) = sub.try_recv() {
        events.push(event);
    }
    assert_eq!(count_kind(&events, |kind| matches!(kind, SessionEventKind::InteractionPending { .. })), 0);

    orch.set_permission(&conv, PermissionPreset::WorkspaceWrite).expect("set workspace write");

    // 受限模式：工作区内写入 → Pending → 仅此次允许 → 完成。
    let turn_id = orch.send(&conv, "approval-write-inside").expect("send approval");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert_eq!(pending.len(), 1);
    let approval = pending[0].approval.as_ref().expect("approval metadata");
    assert_eq!(approval.tool, ToolKind::Write);
    assert_eq!(approval.tool_name, "write");
    assert!(approval.target_summary.contains("notes/todo.txt"));
    assert!(!approval.reason_zh.is_empty());
    let waiting = orch.wait_turn(&conv, turn_id, Duration::from_secs(2)).expect("waiting");
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    assert_eq!(waiting.pending_interactions.len(), 1);
    let mid = snapshot(orch, &conv);
    assert_eq!(mid.status, ConversationStatus::WaitingApproval);
    assert_eq!(orch.status(&conv).unwrap(), ConversationStatus::WaitingApproval);
    assert_eq!(orch.all_pending_interactions().len(), 1);
    assert!(orch.send(&conv, "另一个消息").is_err());
    let interaction_id = pending[0].interaction_id.clone();
    let invalid_value =
        orch.respond_interaction(&conv, &interaction_id, InteractionResponse::Value("不是布尔".to_owned()));
    assert!(invalid_value.is_err());
    assert_eq!(orch.pending_interactions(&conv).unwrap().len(), 1);
    let status =
        orch.respond_approval(&conv, &interaction_id, ApprovalAnswer::ApproveOnce).expect("approve once");
    assert_eq!(status, just_contracts::ApprovalStatus::ApprovedOnce);
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("completed after approve");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    let snap = snapshot(orch, &conv);
    assert_eq!(snap.status, ConversationStatus::Idle);
    assert_eq!(last_tool(&snap.entries), Some((ToolStatus::Succeeded, None)));
    assert!(orch.respond_approval(&conv, &interaction_id, ApprovalAnswer::ApproveOnce).is_err());

    // ApproveOnce 不产生授权：再次请求仍会 Pending；通过 respond_interaction(Confirmed(true)) 允许。
    let turn_id = orch.send(&conv, "approval-write-inside").expect("send again");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    let second_id = pending[0].interaction_id.clone();
    assert_ne!(second_id, interaction_id);
    orch.respond_interaction(&conv, &second_id, InteractionResponse::Confirmed(true))
        .expect("confirmed mapping");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("second completed");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));

    // 拒绝：pi 收到 confirmed=false，工具失败但回合仍由 agent_settled{aborted:false} 收尾。
    let turn_id = orch.send(&conv, "approval-write-inside").expect("send deny");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    let denied_id = pending[0].interaction_id.clone();
    let status = orch.respond_approval(&conv, &denied_id, ApprovalAnswer::Deny).expect("deny");
    assert_eq!(status, just_contracts::ApprovalStatus::Denied);
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("deny settled");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("操作已被拒绝。"));
    let snap = snapshot(orch, &conv);
    assert!(matches!(
        last_tool(&snap.entries),
        Some((ToolStatus::Failed, Some(error))) if error.contains("拒绝")
    ));
    let events = orch.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::InteractionResolved { interaction_id, resolution }
            if interaction_id == &denied_id && resolution == "denied"
    )));

    // 工作区外写入：策略直接 Deny（不暴露 Pending，自动拒绝 pi）。
    let before = events.last().map(|event| event.seq).unwrap_or(0);
    let report = orch.send_and_wait(&conv, "approval-write-outside", WAIT).expect("outside write turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("操作已被拒绝。"));
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    let new_events: Vec<SessionEvent> =
        orch.events_since(&conv, before).expect("new events").into_iter().collect();
    assert_eq!(
        count_kind(&new_events, |kind| matches!(kind, SessionEventKind::InteractionPending { .. })),
        0
    );
    assert!(new_events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::EntryUpserted { entry: TranscriptEntry::Notice { text, .. } }
            if text.contains("权限策略拒绝")
    )));

    // 本会话允许：同工具类别第二次自动放行（Granted，不再次 Pending）。
    let turn_id = orch.send(&conv, "approval-bash").expect("send bash");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert_eq!(pending[0].approval.as_ref().unwrap().tool, ToolKind::Execute);
    let bash_id = pending[0].interaction_id.clone();
    let status = orch
        .respond_approval(&conv, &bash_id, ApprovalAnswer::ApproveForSession)
        .expect("approve for session");
    assert_eq!(status, just_contracts::ApprovalStatus::ApprovedForSession);
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("bash completed");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));
    let seq_before_second = orch.events_since(&conv, 0).unwrap().last().map(|event| event.seq).unwrap_or(0);
    let report = orch.send_and_wait(&conv, "approval-bash", WAIT).expect("second bash");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));
    let second_events = orch.events_since(&conv, seq_before_second).expect("events");
    assert_eq!(
        count_kind(&second_events, |kind| matches!(kind, SessionEventKind::InteractionPending { .. })),
        0
    );

    // 普通扩展追问：input / select / 取消。
    let turn_id = orch.send(&conv, "ask").expect("send ask");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert!(pending[0].approval.is_none());
    assert_eq!(pending[0].method, "input");
    assert_eq!(pending[0].title, "请输入项目名");
    assert_eq!(pending[0].placeholder.as_deref(), Some("例如：just-agent"));
    let input_id = pending[0].interaction_id.clone();
    orch.respond_interaction(&conv, &input_id, InteractionResponse::Value("我的项目".to_owned()))
        .expect("answer input");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("ask completed");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("已收到：我的项目"));

    let turn_id = orch.send(&conv, "ask-select").expect("send select");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert_eq!(pending[0].method, "select");
    assert_eq!(pending[0].options, vec!["稳定版".to_owned(), "预览版".to_owned()]);
    let select_id = pending[0].interaction_id.clone();
    orch.respond_interaction(&conv, &select_id, InteractionResponse::Value("预览版".to_owned()))
        .expect("answer select");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("select completed");
    assert!(report.assistant_text.contains("已选择：预览版"));

    let turn_id = orch.send(&conv, "ask-select").expect("send cancel");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    orch.respond_interaction(&conv, &pending[0].interaction_id, InteractionResponse::Cancelled)
        .expect("cancel ask");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("cancel completed");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("已取消回答。"));

    // 切换权限预设：旧 Pending 审批失效并自动拒绝，旧交互不能回答。
    let turn_id = orch.send(&conv, "approval-write-inside").expect("send invalidated");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    let stale_id = pending[0].interaction_id.clone();
    let updated = orch.set_permission(&conv, PermissionPreset::ReadOnly).expect("set readonly");
    assert_eq!(updated.permission, PermissionPreset::ReadOnly);
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("invalidated settled");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("操作已被拒绝。"));
    assert_eq!(snapshot(orch, &conv).status, ConversationStatus::Idle);
    assert!(orch.respond_approval(&conv, &stale_id, ApprovalAnswer::ApproveOnce).is_err());
    let events = orch.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::InteractionResolved { interaction_id, resolution }
            if interaction_id == &stale_id && resolution == "denied"
    )));
}

#[test]
fn model_thinking_and_prompt_switches_persist_only_on_success() {
    let harness = Harness::new();
    let models = harness.add_models();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    let meta = orch.get_conversation(&conv).expect("meta");
    assert_eq!(meta.model_ref.as_deref(), Some(models.a.as_str()));
    let options = orch.session_options(&conv).expect("options");
    assert_eq!(options.selected_model.as_deref(), Some(models.a.as_str()));
    assert!(options.models.iter().any(|model| model.id == models.a));
    assert!(options.models.iter().any(|model| model.id == models.c));

    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("initial turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(snapshot(orch, &conv).process_running);

    // 运行中切换模型：pi 拒绝时不保存；成功才保存。
    let err = orch.set_model(&conv, Some(&models.rejected)).expect_err("rejected model must fail");
    assert!(err.to_string().contains("模型不可用"), "unexpected: {err}");
    assert_eq!(orch.get_conversation(&conv).unwrap().model_ref.as_deref(), Some(models.a.as_str()));
    let updated = orch.set_model(&conv, Some(&models.c)).expect("switch to model c");
    assert_eq!(updated.model_ref.as_deref(), Some(models.c.as_str()));
    let updated = orch.set_model(&conv, Some(&models.a)).expect("switch back to a");
    assert_eq!(updated.model_ref.as_deref(), Some(models.a.as_str()));

    // 思考强度：pi 拒绝不保存；不兼容的档位与模型在调用 pi 前拒绝。
    let err = orch.set_thinking(&conv, Some("high")).expect_err("pi rejects high");
    assert!(err.to_string().contains("思考档位不可用"), "unexpected: {err}");
    assert_eq!(orch.get_conversation(&conv).unwrap().thinking, None);
    let updated = orch.set_thinking(&conv, Some("low")).expect("set low");
    assert_eq!(updated.thinking.as_deref(), Some("low"));
    let updated = orch.set_thinking(&conv, Some("xhigh")).expect("set xhigh");
    assert_eq!(updated.thinking.as_deref(), Some("xhigh"));
    let switched = orch
        .set_model(&conv, Some(&models.low))
        .expect("switch to low model picks nearest available thinking level");
    assert_eq!(switched.model_ref.as_deref(), Some(models.low.as_str()));
    assert_eq!(switched.thinking.as_deref(), Some("low"));
    let err = orch.set_thinking(&conv, Some("xhigh")).expect_err("low model rejects xhigh");
    assert!(err.to_string().contains("不支持"), "unexpected: {err}");
    assert_eq!(orch.get_conversation(&conv).unwrap().thinking.as_deref(), Some("low"));
    orch.set_model(&conv, Some(&models.a)).expect("back to model a");
    orch.set_thinking(&conv, Some("low")).expect("final low");

    // 提示词预设：写入 pi CLI 参数文件；会话显式保存；运行中切换被拒绝。
    let preset = orch
        .settings()
        .create_prompt_preset(
            PromptPresetInput::append("测试追加", "始终使用简体中文回答。")
                .with_description("JA-10 测试预设"),
        )
        .expect("create preset");
    assert_eq!(preset.mode, PromptMode::Append);
    let updated = orch.set_prompt_preset(&conv, Some(&preset.id)).expect("set prompt preset");
    assert_eq!(updated.prompt_preset_id.as_deref(), Some(preset.id.as_str()));
    let options = orch.session_options(&conv).expect("options");
    assert_eq!(options.selected_prompt_preset.as_deref(), Some(preset.id.as_str()));
    assert_eq!(options.resolved_prompt_preset_id, preset.id);
    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("prompt turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let session_path = orch.get_conversation(&conv).unwrap().session_path.unwrap();
    let argv: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(format!("{session_path}.argv.json")).expect("argv file"))
            .expect("argv json");
    let args: Vec<String> = argv["argv"]
        .as_array()
        .expect("argv array")
        .iter()
        .map(|value| value.as_str().unwrap_or_default().to_owned())
        .collect();
    let flag_index = args.iter().position(|arg| arg == "--append-system-prompt").expect("append flag");
    let prompt_file = args.get(flag_index + 1).expect("prompt file");
    let prompt_text = fs::read_to_string(prompt_file).expect("prompt file content");
    assert!(prompt_text.contains("你是 Just"), "默认注入 Just 身份: {prompt_text}");
    assert!(prompt_text.contains("始终使用简体中文回答。"), "保留自定义追加正文: {prompt_text}");

    let turn_id = orch.send(&conv, "slow").expect("send slow");
    let conflict = orch.set_prompt_preset(&conv, None);
    assert!(conflict.is_err());
    assert_eq!(orch.get_conversation(&conv).unwrap().prompt_preset_id.as_deref(), Some(preset.id.as_str()));
    assert_eq!(orch.stop(&conv).expect("stop"), StopStatus::Requested { turn_id });
    let stopped = orch.wait_turn(&conv, turn_id, WAIT).expect("stopped");
    assert_eq!(stopped.outcome, TurnOutcome::Aborted);

    // 会话级选择（模型、思考、预设）重启后保留。
    orch.close_all().expect("close before restart");
    let restarted = Harness::open_orchestrator(&harness.data_dir);
    let restored = restarted.open_conversation(&conv).expect("restore");
    assert_eq!(restored.conversation.model_ref.as_deref(), Some(models.a.as_str()));
    assert_eq!(restored.conversation.thinking.as_deref(), Some("low"));
    assert_eq!(restored.conversation.prompt_preset_id.as_deref(), Some(preset.id.as_str()));
    let options = restarted.session_options(&conv).expect("restored options");
    assert_eq!(options.selected_model.as_deref(), Some(models.a.as_str()));
    assert_eq!(options.selected_thinking.as_deref(), Some("low"));
    assert_eq!(options.selected_prompt_preset.as_deref(), Some(preset.id.as_str()));
    let report = restarted.send_and_wait(&conv, "stream", WAIT).expect("restart turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let argv_after_restart: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(format!("{session_path}.argv.json")).expect("argv after restart"),
    )
    .expect("argv json");
    assert!(argv_after_restart["argv"].as_array().unwrap().iter().any(|arg| arg == "--append-system-prompt"));

    // 空闲时清除预设：安全点关闭当前 pi，下次发送只保留 Just 身份追加参数（不再带自定义正文）。
    restarted.set_prompt_preset(&conv, None).expect("clear prompt preset");
    assert_eq!(restarted.get_conversation(&conv).unwrap().prompt_preset_id, None);
    assert!(!snapshot(&restarted, &conv).process_running);
    let report = restarted.send_and_wait(&conv, "stream", WAIT).expect("turn with pi default prompt");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let argv_default: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(format!("{session_path}.argv.json")).expect("argv default"))
            .expect("argv json");
    let default_args: Vec<String> = argv_default["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap_or_default().to_owned())
        .collect();
    let default_flag = default_args
        .iter()
        .position(|arg| arg == "--append-system-prompt")
        .expect("Just 身份始终通过 append 参数注入");
    let default_prompt = fs::read_to_string(&default_args[default_flag + 1]).expect("identity prompt file");
    assert!(default_prompt.contains("你是 Just"));
    assert!(!default_prompt.contains("始终使用简体中文回答。"));
    restarted.close_all().expect("close restarted");
    let _ = (EntryStatus::Complete, ThinkingLevel::Off);
}
#[test]
fn timed_out_extension_dialog_expires_and_session_continues() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    let sub = orch.subscribe();

    let turn_id = orch.send(&conv, "timeout-dialog").expect("send timeout dialog");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].method, "input");
    assert_eq!(pending[0].title, "带超时的提问");
    assert_eq!(pending[0].timeout_ms, Some(120));
    let first_id = pending[0].interaction_id.clone();
    let waiting = orch.wait_turn(&conv, turn_id, Duration::from_secs(2)).expect("waiting report");
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    assert!(orch.send(&conv, "太早发送").is_err(), "超时前应保持 Conflict");

    // 不轮询 API：仅订阅事件，验证后台 worker 在 created_at+timeout_ms 到期后主动发布 expired。
    let deadline = Instant::now() + WAIT;
    let mut expired_seen = false;
    while Instant::now() < deadline {
        if let Ok(event) = sub.recv_timeout(Duration::from_millis(100)) {
            if let SessionEventKind::InteractionResolved { interaction_id, resolution } = &event.kind {
                if interaction_id == &first_id && resolution == "expired" {
                    expired_seen = true;
                    break;
                }
            }
        }
    }
    assert!(expired_seen, "到期后应发布 InteractionResolved(expired)");

    let recovered = snapshot(orch, &conv);
    assert!(recovered.pending_interactions.is_empty());
    assert_eq!(recovered.status, ConversationStatus::Running, "过期后应恢复到运行中");
    let recovered_turn = recovered.last_turn.as_ref().expect("turn report");
    assert_eq!(recovered_turn.turn_id, turn_id);
    assert_eq!(recovered_turn.outcome, TurnOutcome::Running);
    assert!(recovered_turn.pending_interactions.is_empty());
    assert!(
        orch.respond_interaction(&conv, &first_id, InteractionResponse::Value("太晚".to_owned())).is_err(),
        "过期 Pending 不能再被回答"
    );

    let final_report = orch.wait_turn(&conv, turn_id, WAIT).expect("timeout turn settles");
    assert_eq!(final_report.outcome, TurnOutcome::Completed);
    assert!(final_report.assistant_text.contains("已按超时默认继续。"));
    assert_eq!(snapshot(orch, &conv).status, ConversationStatus::Idle);
    let events = orch.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::InteractionResolved { interaction_id, resolution }
            if interaction_id == &first_id && resolution == "expired"
    )));

    let next = orch.send_and_wait(&conv, "超时后继续", WAIT).expect("continue after timeout");
    assert_eq!(next.outcome, TurnOutcome::Completed);
    assert_eq!(next.assistant_text, "回复：超时后继续");
}

#[test]
fn timed_out_dialog_does_not_block_followup_dialog() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    let turn_id = orch.send(&conv, "timeout-dialog-followup").expect("send followup");
    let first = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        pending.first().filter(|item| item.approval.is_none()).cloned().map(|item| (pending.len(), item))
    });
    assert_eq!(first.0, 1);
    assert_eq!(first.1.title, "带超时的确认");
    assert_eq!(first.1.timeout_ms, Some(100));
    let first_id = first.1.interaction_id.clone();

    // 400ms 内 pi 已按 timeout 默认值继续并发出第二个 dialog；宿主应只保留第二个 Pending。
    let followup = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).ok()?;
        let matched: Vec<_> = pending.iter().filter(|item| item.title == "后续确认").cloned().collect();
        (pending.len() == 1 && matched.len() == 1).then(|| matched[0].clone())
    });
    assert_ne!(followup.interaction_id, first_id);
    assert_eq!(followup.method, "confirm");
    assert_eq!(orch.pending_interactions(&conv).unwrap().len(), 1);
    assert_eq!(snapshot(orch, &conv).status, ConversationStatus::WaitingApproval);

    orch.respond_interaction(&conv, &followup.interaction_id, InteractionResponse::Confirmed(true))
        .expect("answer followup");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("followup turn settles");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("超时后继续，并且第二个问题已确认。"));
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    assert_eq!(snapshot(orch, &conv).status, ConversationStatus::Idle);
    let events = orch.events_since(&conv, 0).expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::InteractionResolved { interaction_id, resolution }
            if interaction_id == &first_id && resolution == "expired"
    )));
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        SessionEventKind::InteractionResolved { interaction_id, resolution }
            if interaction_id == &followup.interaction_id && resolution == "answered"
    )));
    let next = orch.send_and_wait(&conv, "继续", WAIT).expect("continue after followup");
    assert_eq!(next.outcome, TurnOutcome::Completed);
}

#[test]
fn pending_interactions_are_returned_in_creation_order() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    let turn_id = orch.send(&conv, "two-ask").expect("send two-ask");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (pending.len() == 2).then_some(pending)
    });
    let ids: Vec<&str> = pending.iter().map(|item| item.interaction_id.as_str()).collect();
    let titles: Vec<&str> = pending.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(ids, vec!["ui-z-first", "ui-a-second"], "必须按到达顺序而不是 id 字典序");
    assert_eq!(titles, vec!["第一个问题", "第二个问题"]);
    let snap = snapshot(orch, &conv);
    let snap_ids: Vec<&str> =
        snap.pending_interactions.iter().map(|item| item.interaction_id.as_str()).collect();
    assert_eq!(snap_ids, ids);
    let all = orch.all_pending_interactions();
    let all_ids: Vec<&str> = all.iter().map(|item| item.interaction_id.as_str()).collect();
    assert_eq!(all_ids, ids);

    let waiting = orch.wait_turn(&conv, turn_id, Duration::from_secs(2)).expect("waiting");
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    let waiting_ids: Vec<&str> =
        waiting.pending_interactions.iter().map(|item| item.interaction_id.as_str()).collect();
    assert_eq!(waiting_ids, ids);

    orch.respond_interaction(&conv, "ui-z-first", InteractionResponse::Value("一".to_owned()))
        .expect("answer first");
    let remaining = orch.pending_interactions(&conv).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].title, "第二个问题");
    orch.respond_interaction(&conv, "ui-a-second", InteractionResponse::Value("二".to_owned()))
        .expect("answer second");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("both answered");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("已收到：一 和 二"));
    assert!(orch.pending_interactions(&conv).unwrap().is_empty());
    assert_eq!(snapshot(orch, &conv).status, ConversationStatus::Idle);
}

#[test]
fn custom_read_like_tool_is_other_and_requires_approval() {
    let harness = Harness::new();
    let conv = harness.new_conversation();
    let orch = &harness.orchestrator;
    orch.set_permission(&conv, PermissionPreset::WorkspaceWrite).expect("workspace write");
    let turn_id = orch.send(&conv, "approval-read_file").expect("send custom read_file");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    let approval = pending[0].approval.as_ref().expect("custom read_file must be Other, not auto-Allow");
    assert_eq!(approval.tool, ToolKind::Other);
    assert_eq!(approval.tool_name, "read_file");
    assert!(!approval.reason_zh.is_empty());
    assert_eq!(pending.len(), 1, "不能因名称含 read 而跳过审批");
    orch.respond_interaction(&conv, &pending[0].interaction_id, InteractionResponse::Cancelled)
        .expect("deny via generic confirm cancellation");
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("denied custom tool settles");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("操作已被拒绝。"));
    let denied = snapshot(orch, &conv);
    assert!(
        matches!(last_tool(&denied.entries), Some((ToolStatus::Failed, Some(error))) if error.contains("拒绝"))
    );

    orch.set_permission(&conv, PermissionPreset::ReadOnly).expect("readonly");
    let turn_id = orch.send(&conv, "approval-read_file").expect("send custom read_file readonly");
    let pending = wait_until(WAIT, || {
        let pending = orch.pending_interactions(&conv).unwrap();
        (!pending.is_empty()).then_some(pending)
    });
    assert_eq!(pending[0].approval.as_ref().expect("approval").tool, ToolKind::Other);
    let status = orch
        .respond_approval(&conv, &pending[0].interaction_id, ApprovalAnswer::ApproveOnce)
        .expect("explicit approval needed");
    assert_eq!(status, just_contracts::ApprovalStatus::ApprovedOnce);
    let report = orch.wait_turn(&conv, turn_id, WAIT).expect("approved custom tool settles");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("工具已执行完成。"));
}
