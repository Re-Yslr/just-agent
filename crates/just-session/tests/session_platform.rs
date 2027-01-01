//! JA-25 会话平台集成测试（fake pi：不发真实网络请求、不触碰真实用户数据）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use just_contracts::{
    ContextCategory, ConversationOrigin, ConversationStatus, PermissionPreset, ProviderApi, SendMode,
    ThinkingLevel, UsagePrecision,
};
use just_pi::{InteractionResponse, PiConfig};
use just_session::{
    ForkConversationResult, NewConversationPresetOptions, PiSupervisor, SendDisposition, SessionEvent,
    SessionEventKind, SessionOrchestrator, SessionSnapshot, TranscriptEntry, TurnOutcome,
};
use just_settings::{ModelInput, PromptPresetInput, ProviderInput, SettingsService};
use just_store::SqliteStore;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(10);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

struct Harness {
    temp: TempDir,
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
        Self { temp, data_dir, orchestrator, workspace_id: workspace.id }
    }

    fn open_orchestrator(data_dir: &Path) -> SessionOrchestrator {
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
        let settings = SettingsService::new(store.clone());
        let mut base = PiConfig::new("node", fake_pi_path());
        base.env.push((
            "JUST_FAKE_ONESHOT_LOG".to_owned(),
            data_dir.join("oneshot.jsonl").to_string_lossy().into_owned(),
        ));
        let supervisor = PiSupervisor::new(base, data_dir.join("pi"));
        SessionOrchestrator::new(store, settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2))
            .with_polish_timeout(Duration::from_millis(600))
    }

    fn new_conversation(&self) -> String {
        self.orchestrator
            .create_conversation(Some(&self.workspace_id), "测试对话")
            .expect("create conversation")
            .id
    }

    fn add_model(&self) -> String {
        let settings = self.orchestrator.settings();
        let provider = settings
            .create_provider(ProviderInput::new(
                "Fake Provider",
                "https://example.invalid/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .expect("provider");
        let model = settings
            .create_model(
                &provider.id,
                ModelInput::new("模型甲", "fake-model-a", 128_000, 8_000).with_reasoning_levels(vec![
                    ThinkingLevel::Off,
                    ThinkingLevel::Low,
                    ThinkingLevel::Medium,
                ]),
            )
            .expect("model");
        settings.set_global_default_model(Some(&model.id)).expect("default model");
        model.id
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.orchestrator.close_all();
    }
}

fn snapshot(orch: &SessionOrchestrator, conv: &str) -> SessionSnapshot {
    orch.snapshot(conv).expect("snapshot")
}

fn drain(receiver: &std::sync::mpsc::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        out.push(event);
    }
    out
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[test]
fn workspace_appearance_directory_and_registration_are_safe() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let ws = orch.store().get_workspace(&harness.workspace_id).unwrap();
    let conv = harness.new_conversation();
    // 产生一个真实的 pi 会话文件（fake pi），用于证明删除注册不触碰磁盘文件。
    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let session_path = orch.get_conversation(&conv).unwrap().session_path.clone().expect("session path");
    assert!(Path::new(&session_path).is_file());

    let colored = orch.set_workspace_color(&ws.id, Some("#0a1b2c")).expect("color");
    assert_eq!(colored.color.as_deref(), Some("#0A1B2C"));
    assert_eq!(orch.set_workspace_color(&ws.id, Some("red")).unwrap_err().code(), "invalid_input");
    assert_eq!(orch.store().get_workspace(&ws.id).unwrap().color.as_deref(), Some("#0A1B2C"));
    let icon = orch.set_workspace_icon(&ws.id, Some("folder-open")).expect("icon");
    assert_eq!(icon.icon.as_deref(), Some("folder-open"));
    for bad in ["Folder-Open", "with space", "emoji😀", "under_score"] {
        assert_eq!(orch.set_workspace_icon(&ws.id, Some(bad)).unwrap_err().code(), "invalid_input", "{bad}");
    }
    let reset = orch.reset_workspace_appearance(&ws.id).expect("reset");
    assert_eq!(reset.color, None);
    assert_eq!(reset.icon, None);
    let renamed = orch.rename_workspace(&ws.id, "  新工作区名称  ").expect("rename workspace");
    assert_eq!(renamed.display_name, "新工作区名称");
    assert_eq!(renamed.path, ws.path);
    assert_eq!(orch.store().get_workspace(&ws.id).unwrap().display_name, "新工作区名称");
    assert_eq!(orch.rename_workspace(&ws.id, "   ").unwrap_err().code(), "invalid_input");
    assert_eq!(orch.rename_workspace(&ws.id, &"长".repeat(201)).unwrap_err().code(), "invalid_input");

    // 更新注册目录：校验存在且为目录、绝对化；保留会话/任务/地图；旧目录不被改动。
    let old_marker = Path::new(&ws.path).join("keep-old.txt");
    fs::write(&old_marker, "旧目录文件").unwrap();
    let new_dir = harness.temp.path().join("new-project");
    fs::create_dir_all(new_dir.join("nested")).unwrap();
    fs::write(new_dir.join("nested").join("marker.txt"), "新目录文件").unwrap();
    let not_dir = harness.temp.path().join("plain.txt");
    fs::write(&not_dir, "x").unwrap();
    assert_eq!(
        orch.update_workspace_directory(&ws.id, &not_dir.to_string_lossy()).unwrap_err().code(),
        "invalid_input"
    );
    assert_eq!(
        orch.update_workspace_directory(&ws.id, &harness.temp.path().join("missing").to_string_lossy())
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    assert_eq!(orch.update_workspace_directory(&ws.id, "   ").unwrap_err().code(), "invalid_input");
    let updated =
        orch.update_workspace_directory(&ws.id, new_dir.to_string_lossy().as_ref()).expect("move dir");
    assert_eq!(updated.id, ws.id);
    assert_eq!(PathBuf::from(&updated.path), std::path::absolute(&new_dir).unwrap());
    assert!(Path::new(&updated.path).is_absolute());
    assert!(updated.path.contains("new-project"));
    assert!(orch.store().list_main_conversations(Some(&ws.id)).unwrap().iter().any(|c| c.id == conv));
    assert_eq!(orch.messages(&conv).expect("messages").len(), 2);
    assert_eq!(fs::read_to_string(&old_marker).unwrap(), "旧目录文件");
    assert_eq!(fs::read_to_string(new_dir.join("nested").join("marker.txt")).unwrap(), "新目录文件");

    let other_dir = harness.temp.path().join("other-project");
    fs::create_dir_all(&other_dir).unwrap();
    let other =
        orch.store().create_workspace(other_dir.to_string_lossy().as_ref(), "另一个工作区", true).unwrap();
    let conflict = orch.update_workspace_directory(&ws.id, other_dir.to_string_lossy().as_ref()).unwrap_err();
    assert_eq!(conflict.code(), "conflict");
    assert!(conflict.message().contains("另一个工作区"), "unexpected: {conflict}");
    assert_eq!(orch.store().get_workspace(&ws.id).unwrap().path, updated.path);
    let _ = other;

    // 删除注册：只删 DB 注册与内存进程，不触碰项目目录/文件/pi 会话文件。
    orch.remove_workspace_registration(&ws.id).expect("remove registration");
    assert_eq!(orch.store().get_workspace(&ws.id).unwrap_err().code(), "not_found");
    assert_eq!(orch.store().get_conversation(&conv).unwrap_err().code(), "not_found");
    assert!(new_dir.join("nested").join("marker.txt").is_file());
    assert!(old_marker.is_file());
    assert!(Path::new(&session_path).is_file(), "删除工作区注册不删除 pi 会话文件（磁盘不触碰）");
}

#[test]
fn new_conversation_preset_selection_and_default_priority() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let settings = orch.settings();
    let preset_a =
        settings.create_prompt_preset(PromptPresetInput::append("预设甲", "回答要简短。")).unwrap();
    let preset_b =
        settings.create_prompt_preset(PromptPresetInput::replace("预设乙", "你是审阅者。")).unwrap();

    let options: NewConversationPresetOptions =
        orch.new_conversation_options(Some(&harness.workspace_id)).unwrap();
    assert!(options.prompt_presets.iter().any(|p| p.id == "pi-default"));
    assert!(options.prompt_presets.iter().any(|p| p.id == preset_a.id));
    assert_eq!(options.global_default_prompt_preset, None);
    assert_eq!(options.workspace_default_prompt_preset, None);
    assert_eq!(options.resolved_default_prompt_preset_id, "pi-default");
    assert_eq!(options.default_permission, PermissionPreset::FullAccess);

    // 只有全局默认：使用全局默认并写入元数据。
    settings.set_global_default_prompt_preset(Some(&preset_a.id)).unwrap();
    let options = orch.new_conversation_options(Some(&harness.workspace_id)).unwrap();
    assert_eq!(options.global_default_prompt_preset.as_deref(), Some(preset_a.id.as_str()));
    assert_eq!(options.resolved_default_prompt_preset_id, preset_a.id);
    let conv_global = orch.create_conversation(Some(&harness.workspace_id), "用全局默认").unwrap();
    assert_eq!(conv_global.prompt_preset_id.as_deref(), Some(preset_a.id.as_str()));

    // 工作区默认优先于全局默认（现有 SettingsService 的真实优先级）。
    settings.set_workspace_default_prompt_preset(&harness.workspace_id, Some(&preset_b.id)).unwrap();
    let options = orch.new_conversation_options(Some(&harness.workspace_id)).unwrap();
    assert_eq!(options.global_default_prompt_preset.as_deref(), Some(preset_a.id.as_str()));
    assert_eq!(options.workspace_default_prompt_preset.as_deref(), Some(preset_b.id.as_str()));
    assert_eq!(options.resolved_default_prompt_preset_id, preset_b.id);
    let conv_ws = orch.create_conversation(Some(&harness.workspace_id), "用工作区默认").unwrap();
    assert_eq!(conv_ws.prompt_preset_id.as_deref(), Some(preset_b.id.as_str()));

    // 显式指定优先，并校验存在（不存在报 NotFound 且不创建会话）。
    let before = orch.list_conversations(Some(&harness.workspace_id)).unwrap().len();
    let explicit = orch
        .create_conversation_with_preset(Some(&harness.workspace_id), "显式预设", Some(&preset_a.id))
        .unwrap();
    assert_eq!(explicit.prompt_preset_id.as_deref(), Some(preset_a.id.as_str()));
    let err = orch
        .create_conversation_with_preset(Some(&harness.workspace_id), "坏预设", Some("preset-missing"))
        .expect_err("missing preset");
    assert_eq!(err.code(), "not_found");
    assert_eq!(orch.list_conversations(Some(&harness.workspace_id)).unwrap().len(), before + 1);
    let builtin = orch
        .create_conversation_with_preset(Some(&harness.workspace_id), "内置", Some("pi-default"))
        .unwrap();
    assert_eq!(builtin.prompt_preset_id.as_deref(), Some("pi-default"));

    // 已创建会话不随默认变化被追改。
    settings.set_workspace_default_prompt_preset(&harness.workspace_id, Some(&preset_a.id)).unwrap();
    assert_eq!(
        orch.get_conversation(&conv_ws.id).unwrap().prompt_preset_id.as_deref(),
        Some(preset_b.id.as_str())
    );
    let newest = orch.create_conversation(Some(&harness.workspace_id), "追新默认").unwrap();
    assert_eq!(newest.prompt_preset_id.as_deref(), Some(preset_a.id.as_str()));
    // 无工作区时使用全局默认。
    let detached = orch.create_conversation(None, "无工作区").unwrap();
    assert_eq!(detached.prompt_preset_id.as_deref(), Some(preset_a.id.as_str()));
    assert_eq!(detached.workspace_id, None);
}

#[test]
fn send_modes_idle_steer_followup_pending_and_handled() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let conv = harness.new_conversation();

    // 空闲：两种模式都等同普通发送，创建回合/用户条目。
    let first = orch.send_with_mode(&conv, "stream", SendMode::Steer).expect("idle steer");
    assert_eq!(first.disposition, SendDisposition::Started);
    assert_eq!(first.mode, SendMode::Steer);
    let report = orch.wait_turn(&conv, first.turn_id, WAIT).expect("first turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("你好，世界"));
    let second = orch.send_with_mode(&conv, "stream", SendMode::FollowUp).expect("idle followup");
    assert_eq!(second.disposition, SendDisposition::Started);
    assert_eq!(second.turn_id, first.turn_id + 1);
    let report = orch.wait_turn(&conv, second.turn_id, WAIT).expect("second turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);

    // 运行中：Steer / FollowUp 走 pi prompt.streamingBehavior，回执反映真实处置。
    let running = orch.send_with_mode(&conv, "delay:800:第一段", SendMode::Steer).expect("start slow");
    assert_eq!(running.disposition, SendDisposition::Started);
    let steer = orch.send_with_mode(&conv, "插话引导", SendMode::Steer).expect("steer while running");
    assert_eq!(steer.disposition, SendDisposition::Steered);
    assert_eq!(steer.turn_id, running.turn_id);
    assert_eq!(steer.mode, SendMode::Steer);
    let follow = orch.send_with_mode(&conv, "排队消息", SendMode::FollowUp).expect("followup while running");
    assert_eq!(follow.disposition, SendDisposition::Queued);
    assert_eq!(follow.turn_id, running.turn_id);
    assert_eq!(follow.mode, SendMode::FollowUp);
    // 运行中 last_turn_outcome 保留上一次终态（Completed），不写 Running。
    assert_eq!(orch.get_conversation(&conv).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));
    let report = orch.wait_turn(&conv, running.turn_id, WAIT).expect("slow turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("处理中：第一段 引导:插话引导"), "{}", report.assistant_text);
    assert!(report.assistant_text.contains("排队回复：排队消息"), "{}", report.assistant_text);
    let snap = snapshot(orch, &conv);
    for needle in ["delay:800:第一段", "插话引导", "排队消息"] {
        assert!(
            snap.entries
                .iter()
                .any(|entry| matches!(entry, TranscriptEntry::User { text, .. } if text == needle)),
            "transcript 缺失用户条目 {needle}"
        );
    }
    // fake pi 收到的方法/参数断言：prompt + streamingBehavior=steer / followUp。
    let session_path = orch.get_conversation(&conv).unwrap().session_path.unwrap();
    let commands = fs::read_to_string(format!("{session_path}.commands.jsonl")).expect("command log");
    let parsed: Vec<serde_json::Value> = commands
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("command json"))
        .collect();
    assert!(parsed.iter().any(|cmd| cmd["type"] == "prompt"
        && cmd["message"] == "插话引导"
        && cmd["streamingBehavior"] == "steer"));
    assert!(parsed.iter().any(|cmd| cmd["type"] == "prompt"
        && cmd["message"] == "排队消息"
        && cmd["streamingBehavior"] == "followUp"));
    assert!(parsed.iter().any(|cmd| cmd["type"] == "prompt"
        && cmd["message"] == "stream"
        && cmd.get("streamingBehavior").is_none()));

    // 等待审批/交互：发送模式返回 Conflict，不吞消息、不改变待回答交互。
    let waiting_turn = orch.send_with_mode(&conv, "ask", SendMode::Steer).expect("ask");
    let waiting = orch.wait_turn(&conv, waiting_turn.turn_id, WAIT).expect("waiting");
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    assert_eq!(
        orch.get_conversation(&conv).unwrap().last_turn_outcome,
        Some(TurnOutcome::WaitingForInteraction)
    );
    for mode in [SendMode::Steer, SendMode::FollowUp] {
        let err = orch.send_with_mode(&conv, "等待中发送", mode).expect_err("must conflict");
        assert_eq!(err.code(), "conflict", "{mode:?}");
    }
    let pending = orch.pending_interactions(&conv).unwrap();
    assert_eq!(pending.len(), 1);
    orch.respond_interaction(
        &conv,
        &pending[0].interaction_id,
        InteractionResponse::Value("just-agent".into()),
    )
    .unwrap();
    let done = orch.wait_turn(&conv, waiting_turn.turn_id, WAIT).expect("after answer");
    assert_eq!(done.outcome, TurnOutcome::Completed);
    assert_eq!(orch.get_conversation(&conv).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));

    // 运行中 pi 返回 handled：回执明确，不记用户条目。
    let handled_run = orch.send_with_mode(&conv, "delay:600:处理", SendMode::Steer).expect("delay");
    let handled = orch.send_with_mode(&conv, "handled-queued", SendMode::Steer).expect("handled running");
    assert_eq!(handled.disposition, SendDisposition::Handled);
    assert_eq!(handled.turn_id, handled_run.turn_id);
    let finished = orch.wait_turn(&conv, handled_run.turn_id, WAIT).expect("delay done");
    assert_eq!(finished.outcome, TurnOutcome::Completed);
    assert!(!snapshot(orch, &conv)
        .entries
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::User { text, .. } if text == "handled-queued")));

    // 空闲 pi 返回 handled：不创建回合/条目，状态回滚，last_turn_outcome 不变。
    let before_snap = snapshot(orch, &conv);
    let before_outcome = orch.get_conversation(&conv).unwrap().last_turn_outcome;
    let before_turns = before_snap.last_turn.as_ref().map(|t| t.turn_id);
    let handled_idle = orch.send_with_mode(&conv, "handled-idle", SendMode::Steer).expect("handled idle");
    assert_eq!(handled_idle.disposition, SendDisposition::Handled);
    let after_snap = snapshot(orch, &conv);
    assert_eq!(after_snap.entries.len(), before_snap.entries.len());
    assert_eq!(after_snap.last_turn.as_ref().map(|t| t.turn_id), before_turns);
    assert_eq!(after_snap.conversation.last_turn_outcome, before_outcome);
    assert_eq!(after_snap.status, ConversationStatus::Idle);
    assert!(after_snap
        .entries
        .iter()
        .all(|entry| !matches!(entry, TranscriptEntry::User { text, .. } if text == "handled-idle")));
    // handled 之后仍可正常发送。
    let again = orch.send_with_mode(&conv, "继续", SendMode::Steer).expect("after handled");
    assert_eq!(again.disposition, SendDisposition::Started);
    let done = orch.wait_turn(&conv, again.turn_id, WAIT).expect("turn");
    assert_eq!(done.outcome, TurnOutcome::Completed);
}

#[test]
fn unread_move_and_fork_preserve_and_reset_the_right_data() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let conv = harness.new_conversation();
    let sub = orch.subscribe();
    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("stream");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let model_id = harness.add_model();

    // 未读：持久化 + 发布 ConversationUpdated 事件。
    let unread = orch.set_conversation_unread(&conv, true).expect("unread");
    assert!(unread.unread);
    let events = drain(&sub);
    assert!(events.iter().any(|event| event.conversation_id == conv && matches!(&event.kind, SessionEventKind::ConversationUpdated { conversation } if conversation.unread)));
    assert!(orch
        .list_conversations(Some(&harness.workspace_id))
        .unwrap()
        .iter()
        .any(|c| c.id == conv && c.unread));
    assert!(!orch.set_conversation_unread(&conv, false).unwrap().unread);
    assert_eq!(orch.set_conversation_unread("missing", true).unwrap_err().code(), "not_found");

    // 配置与状态设置，用于验证移动保留/分叉规则。
    let preset =
        orch.settings().create_prompt_preset(PromptPresetInput::append("分叉预设", "保持简洁。")).unwrap();
    orch.set_prompt_preset(&conv, Some(&preset.id)).unwrap();
    orch.set_model(&conv, Some(&model_id)).unwrap();
    orch.set_thinking(&conv, Some("low")).unwrap();
    let custom_permission = orch.set_permission(&conv, PermissionPreset::WorkspaceWrite).unwrap();
    assert_eq!(custom_permission.permission, PermissionPreset::WorkspaceWrite);
    let mut meta = orch.get_conversation(&conv).unwrap();
    meta.computer_use = true;
    meta.archived = true;
    meta.pinned = true;
    orch.store().update_conversation(&meta).unwrap();
    orch.set_conversation_unread(&conv, true).unwrap();
    orch.store().create_task(&conv, None, "分叉不复制任务", Default::default(), 0, 0, "", "").unwrap();
    let source_before = orch.get_conversation(&conv).unwrap();
    let source_file = source_before.session_path.clone().unwrap();
    let source_bytes = fs::read(&source_file).unwrap();
    let source_messages = orch.messages(&conv).unwrap();

    // 分叉：同工作区、配置复制、标题后缀、pin/archive/unread/状态点重置、任务不复制、源不被修改。
    let forked: ForkConversationResult = orch.fork_conversation(&conv).expect("fork");
    assert!(forked.pi_session_copied);
    assert_eq!(forked.note_zh, None);
    let fork = &forked.conversation;
    assert_ne!(fork.id, conv);
    assert_eq!(fork.title, "测试对话 · 分叉");
    assert_eq!(fork.workspace_id, source_before.workspace_id);
    assert_eq!(fork.model_ref, source_before.model_ref);
    assert_eq!(fork.thinking, source_before.thinking);
    assert_eq!(fork.prompt_preset_id, source_before.prompt_preset_id);
    assert_eq!(fork.permission, source_before.permission);
    assert_eq!(fork.computer_use, source_before.computer_use);
    assert_eq!(fork.origin, ConversationOrigin::Main);
    assert!(!fork.pinned && !fork.archived && !fork.unread);
    assert_eq!(fork.last_turn_outcome, None);
    assert_eq!(fork.status, ConversationStatus::Idle);
    assert_ne!(fork.session_path.as_deref(), Some(source_file.as_str()));
    assert!(fork.session_path.as_deref().is_some_and(|path| Path::new(path).is_file()));
    assert_eq!(
        fs::read(fork.session_path.as_deref().unwrap()).unwrap(),
        source_bytes,
        "pi 会话文件按字节复制"
    );
    // 源会话未被修改。
    let source_after = orch.get_conversation(&conv).unwrap();
    assert_eq!(source_after, source_before, "分叉不修改源会话元数据");
    assert_eq!(fs::read(&source_file).unwrap(), source_bytes);
    let fork_messages = orch.messages(&fork.id).unwrap();
    assert_eq!(fork_messages.len(), source_messages.len());
    assert_eq!(fork_messages[0].text, source_messages[0].text);
    let fork_snap = snapshot(orch, &fork.id);
    assert_eq!(fork_snap.entries.len(), snapshot(orch, &conv).entries.len());
    assert!(fork_snap.entries.iter().all(|entry| entry.id() != ""));
    assert!(orch.store().list_tasks(&fork.id).unwrap().is_empty(), "不复制任务");
    assert_eq!(orch.store().list_tasks(&conv).unwrap().len(), 1);
    let tokens: HashSet<&str> = fork_snap.entries.iter().map(|entry| entry.id()).collect();
    let _ = tokens;
    // 分叉会话可继续发送（fake pi 从复制出的会话文件恢复历史并继续）。
    let fork_turn = orch.send_and_wait(&fork.id, "分叉后继续", WAIT).expect("fork continue");
    assert_eq!(fork_turn.outcome, TurnOutcome::Completed);
    assert!(orch.messages(&fork.id).unwrap().iter().any(|m| m.text == "分叉后继续"));
    assert_eq!(fs::read(&source_file).unwrap(), source_bytes, "在分叉里发送不改源会话文件");
    assert_eq!(orch.messages(&conv).unwrap().len(), source_messages.len());
    assert_eq!(orch.get_conversation(&conv).unwrap(), source_before);

    // 从未启动的会话分叉：明确 pi_session_copied=false，创建空的新会话（不假装复制）。
    let empty_conv = orch.create_conversation(Some(&harness.workspace_id), "未启动").unwrap();
    let empty_fork = orch.fork_conversation(&empty_conv.id).expect("fork unstarted");
    assert!(!empty_fork.pi_session_copied);
    assert!(empty_fork.note_zh.as_deref().unwrap_or("").contains("未复制任何 pi 历史"));
    assert_eq!(empty_fork.conversation.title, "未启动 · 分叉");
    assert_eq!(empty_fork.conversation.workspace_id, empty_conv.workspace_id);
    assert_eq!(empty_fork.conversation.prompt_preset_id, empty_conv.prompt_preset_id);
    assert!(snapshot(orch, &empty_fork.conversation.id).entries.is_empty());
    assert!(orch.messages(&empty_fork.conversation.id).unwrap().is_empty());

    // 移动会话到另一工作区：metadata/消息/任务保留，源可空，列表归属正确。
    let target_dir = harness.temp.path().join("target-ws");
    fs::create_dir_all(&target_dir).unwrap();
    let target = orch.store().create_workspace(target_dir.to_string_lossy().as_ref(), "目标", true).unwrap();
    let _ = &orch;
    let moved = orch.move_conversation_to_workspace(&conv, &target.id).expect("move");
    assert_eq!(moved.id, conv);
    assert_eq!(moved.workspace_id.as_deref(), Some(target.id.as_str()));
    assert!(moved.pinned && moved.archived && moved.unread);
    assert_eq!(moved.last_turn_outcome, Some(TurnOutcome::Completed));
    assert_eq!(moved.model_ref, source_before.model_ref);
    assert!(orch.list_conversations(Some(&harness.workspace_id)).unwrap().iter().all(|c| c.id != conv));
    assert!(orch.list_conversations(Some(&target.id)).unwrap().iter().any(|c| c.id == conv));
    assert_eq!(orch.list_conversations(Some(&target.id)).unwrap().len(), 1);
    assert_eq!(orch.messages(&conv).unwrap().len(), source_messages.len());
    assert_eq!(orch.store().list_tasks(&conv).unwrap().len(), 1);
    let events = drain(&sub);
    assert!(events.iter().any(|event| event.conversation_id == conv && matches!(&event.kind, SessionEventKind::ConversationUpdated { conversation } if conversation.workspace_id.as_deref() == Some(target.id.as_str()))));
    // 目标不存在 → NotFound 且不改归属。
    assert_eq!(orch.move_conversation_to_workspace(&conv, "ws-missing").unwrap_err().code(), "not_found");
    assert_eq!(orch.get_conversation(&conv).unwrap().workspace_id.as_deref(), Some(target.id.as_str()));
    // 运行中移动 → Conflict。
    let turn = orch.send_with_mode(&conv, "delay:800:移动保护", SendMode::Steer).unwrap();
    let err = orch.move_conversation_to_workspace(&conv, &harness.workspace_id).unwrap_err();
    assert_eq!(err.code(), "conflict");
    let _ = orch.wait_turn(&conv, turn.turn_id, WAIT).unwrap();
    // 运行中分叉 → Conflict。
    let turn = orch.send_with_mode(&conv, "delay:800:分叉保护", SendMode::Steer).unwrap();
    let err = orch.fork_conversation(&conv).unwrap_err();
    assert_eq!(err.code(), "conflict");
    let _ = orch.wait_turn(&conv, turn.turn_id, WAIT).unwrap();
}

#[test]
fn polish_prompt_uses_isolated_one_shot_pi_without_polluting_conversation() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let conv = harness.new_conversation();
    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("stream");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let oneshot_log = harness.data_dir.join("oneshot.jsonl");
    let _ = fs::remove_file(&oneshot_log);
    let before_meta = orch.get_conversation(&conv).unwrap();
    let before_snap = snapshot(orch, &conv);
    let before_count = orch.list_conversations(None).unwrap().len();
    let source_file = before_meta.session_path.clone().unwrap();
    let source_before = fs::read(&source_file).unwrap();

    let polished =
        orch.polish_prompt(&conv, "  请 帮我 看看 这个 代码 有没有 问题  ", "concise").expect("polish");
    assert_eq!(polished, "润色结果：请 帮我 看看 这个 代码 有没有 问题");
    // 空 style 按 concise 处理。
    let polished_default = orch.polish_prompt(&conv, "hello world", "").expect("polish default style");
    assert_eq!(polished_default, "润色结果：hello world");

    // 不产生可见会话、不改会话元数据/transcript/事件，不写当前 pi 会话文件。
    assert_eq!(orch.list_conversations(None).unwrap().len(), before_count);
    assert_eq!(orch.get_conversation(&conv).unwrap(), before_meta);
    let after_snap = snapshot(orch, &conv);
    assert_eq!(after_snap.entries, before_snap.entries);
    assert_eq!(after_snap.last_turn, before_snap.last_turn);
    assert_eq!(fs::read(&source_file).unwrap(), source_before);
    assert!(!String::from_utf8_lossy(&source_before).contains("润色结果"));

    // 一次性会话确实用隔离参数启动：--no-tools/--no-extensions/--no-context-files/--no-session，且没有 -e。
    let log = fs::read_to_string(&oneshot_log).expect("oneshot log");
    let records: Vec<serde_json::Value> = log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("oneshot json"))
        .collect();
    assert_eq!(records.len(), 2, "两次润色各启动一个一次性会话");
    for record in &records {
        let argv: Vec<&str> =
            record["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        for flag in ["--no-extensions", "--no-tools", "--no-context-files", "--no-session"] {
            assert!(argv.contains(&flag), "一次性会话缺少 {flag}: {argv:?}");
        }
        assert!(!argv.contains(&"-e"));
        assert!(!argv.contains(&"--session"));
    }
    // 润色不污染当前会话上下文：之后的正常回合里 fake pi 的 stored 历史不含润色文本。
    let next = orch.send_and_wait(&conv, "after-polish", WAIT).expect("next turn");
    assert_eq!(next.outcome, TurnOutcome::Completed);
    let messages_now = orch.messages(&conv).unwrap();
    assert!(messages_now.iter().any(|m| m.text == "after-polish"));
    assert!(messages_now.iter().all(|m| !m.text.contains("润色结果")));
    let source_after = fs::read_to_string(&source_file).unwrap();
    assert!(!source_after.contains("润色结果"));
    assert!(!source_after.contains("请 帮我 看看"));

    // 失败形态：结构化错误，且不改会话。
    let meta_before_fail = orch.get_conversation(&conv).unwrap();
    let err = orch.polish_prompt(&conv, "POLISH_FAIL", "concise").expect_err("fail");
    assert_eq!(err.code(), "unavailable");
    assert!(err.message().contains("polish") || err.message().contains("没有可用模型"), "{err}");
    let err = orch.polish_prompt(&conv, "POLISH_EMPTY", "concise").expect_err("empty");
    assert_eq!(err.code(), "unavailable");
    assert!(err.message().contains("为空"), "{err}");
    let err = orch.polish_prompt(&conv, "POLISH_HANG", "concise").expect_err("timeout");
    assert_eq!(err.code(), "timeout");
    assert_eq!(orch.polish_prompt(&conv, "   ", "concise").unwrap_err().code(), "invalid_input");
    assert_eq!(orch.polish_prompt(&conv, "abc", "formal").unwrap_err().code(), "invalid_input");
    assert_eq!(orch.polish_prompt("conv-missing", "abc", "concise").unwrap_err().code(), "not_found");
    assert_eq!(orch.get_conversation(&conv).unwrap(), meta_before_fail);
    assert_eq!(orch.list_conversations(None).unwrap().len(), before_count);
    // 超时后一次性进程被清理：再次润色仍能正常工作。
    let again = orch.polish_prompt(&conv, "最后再试一次", "concise").expect("polish after timeout");
    assert_eq!(again, "润色结果：最后再试一次");
}

#[test]
fn context_usage_prefers_real_pi_stats_and_marks_unknown_states() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let model_id = harness.add_model();
    let conv = harness.new_conversation();
    assert_eq!(orch.get_conversation(&conv).unwrap().model_ref.as_deref(), Some(model_id.as_str()));

    // 空会话（未启动）：明确不可用，不伪造数字。
    let empty = orch.context_usage(&conv).expect("empty usage");
    assert_eq!(empty.used_tokens, None);
    assert_eq!(empty.remaining_tokens, None);
    assert_eq!(empty.used_percent, None);
    assert_eq!(empty.used_precision, UsagePrecision::Unavailable);
    assert_eq!(empty.totals_precision, UsagePrecision::Unavailable);
    assert_eq!(empty.cache_hit_rate, None);
    assert_eq!(empty.context_window, Some(128_000));
    assert_eq!(empty.max_output_tokens, Some(8_000));
    assert_eq!(empty.model_name.as_deref(), Some("模型甲"));
    assert_eq!(empty.turns, 0);
    assert_eq!(empty.steps, 0);
    assert!(empty.notes.iter().any(|n| n.contains("未启动") || n.contains("未运行")));
    assert_eq!(empty.categories.len(), 10);
    assert!(empty
        .categories
        .iter()
        .all(|c| c.precision == UsagePrecision::Unavailable && c.tokens.is_none()));
    assert_eq!(orch.context_usage("conv-missing").unwrap_err().code(), "not_found");

    // 真实 pi get_session_stats/get_entries 驱动。
    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("stream");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let usage = orch.context_usage(&conv).expect("live usage");
    let assistant_text = "你好，世界。我是 Just Agent。";
    let user_text = "stream";
    let injected = "fake injected ctx!!";
    let expected_context = 100
        + utf16_len(user_text).div_ceil(4)
        + utf16_len(assistant_text).div_ceil(4)
        + utf16_len(injected).div_ceil(4);
    assert_eq!(usage.used_tokens, Some(expected_context as u64));
    assert_eq!(usage.used_precision, UsagePrecision::Estimated);
    assert_eq!(usage.context_window, Some(128_000));
    assert_eq!(usage.remaining_tokens, Some(128_000 - expected_context as u64));
    assert!((usage.used_percent.unwrap() - expected_context as f64 / 128_000.0 * 100.0).abs() < 1e-9);
    assert!(
        (usage.remaining_percent.unwrap() - (128_000 - expected_context) as f64 / 128_000.0 * 100.0).abs()
            < 1e-9
    );
    assert_eq!(usage.totals.input, Some(100));
    assert_eq!(usage.totals.output, Some(utf16_len(assistant_text).div_ceil(4) as u64));
    assert_eq!(usage.totals.cache_read, Some(20));
    assert_eq!(usage.totals.cache_write, Some(5));
    let expected_total = 100 + utf16_len(assistant_text).div_ceil(4) as u64 + 25;
    assert_eq!(usage.totals.total, Some(expected_total));
    assert_eq!(usage.totals_precision, UsagePrecision::Exact);
    assert!((usage.cache_hit_rate.unwrap() - 20.0 / 125.0).abs() < 1e-9);
    assert_eq!(usage.turns, 1);
    assert_eq!(usage.steps, 1);
    assert!(usage.session_id.as_deref().is_some_and(|id| id.starts_with("fake-")));
    let elapsed = usage.elapsed_ms.expect("elapsed");
    assert!(elapsed > 0);
    assert!(
        (usage.tokens_per_second.unwrap() - expected_total as f64 / (elapsed as f64 / 1000.0)).abs() < 1e-9
    );
    let category =
        |category: ContextCategory| usage.categories.iter().find(|c| c.category == category).unwrap();
    assert_eq!(category(ContextCategory::UserMessages).tokens, Some(utf16_len(user_text).div_ceil(4) as u64));
    assert_eq!(
        category(ContextCategory::AssistantOutput).tokens,
        Some(utf16_len(assistant_text).div_ceil(4) as u64)
    );
    assert_eq!(
        category(ContextCategory::InjectedContext).tokens,
        Some(utf16_len(injected).div_ceil(4) as u64)
    );
    assert_eq!(category(ContextCategory::InjectedContext).precision, UsagePrecision::Estimated);
    assert_eq!(category(ContextCategory::Reasoning).tokens, Some(0));
    assert_eq!(category(ContextCategory::SystemPrompt).tokens, None);
    assert_eq!(category(ContextCategory::SystemPrompt).precision, UsagePrecision::Unavailable);
    assert_eq!(category(ContextCategory::ToolDefinitions).precision, UsagePrecision::Unavailable);
    assert!(category(ContextCategory::UserMessages).percent_of_window.is_some());
    assert!(category(ContextCategory::UserMessages).percent_of_used.is_some());
    assert!(usage
        .notes
        .iter()
        .any(|n| n.contains("最大") || n.contains("contextUsage") || n.contains("chars/4")));

    // 关闭进程（恢复后的会话）：仍返回结构化快照，轮次/步数来自本地持久状态，实时用量明确不可用。
    orch.close_conversation(&conv).expect("close");
    let offline = orch.context_usage(&conv).expect("offline usage");
    assert_eq!(offline.used_tokens, None);
    assert_eq!(offline.used_precision, UsagePrecision::Unavailable);
    assert_eq!(offline.totals_precision, UsagePrecision::Unavailable);
    assert_eq!(offline.cache_hit_rate, None);
    assert_eq!(offline.context_window, Some(128_000));
    assert_eq!(offline.turns, 1);
    assert_eq!(offline.steps, 1, "回退到本地 Assistant 条目数");
    assert!(offline.notes.iter().any(|n| n.contains("未启动") || n.contains("未运行")));

    // 重启编排器（新进程）仍能给出结构化快照；继续发送后重新读取真实统计。
    orch.close_all().unwrap();
    let restarted = Harness::open_orchestrator(&harness.data_dir);
    let restored = restarted.context_usage(&conv).expect("restored usage");
    assert_eq!(restored.turns, 1);
    assert_eq!(restored.steps, 1);
    assert_eq!(restored.used_tokens, None);
    let report = restarted.send_and_wait(&conv, "继续", WAIT).expect("continue");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let usage2 = restarted.context_usage(&conv).expect("usage after restart");
    assert_eq!(usage2.turns, 2);
    assert_eq!(usage2.steps, 2);
    assert_eq!(usage2.totals.input, Some(200));
    assert!(usage2.used_tokens.is_some());
    restarted.close_all().unwrap();
}

#[test]
fn export_markdown_and_real_session_log_with_safe_names() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let conv = harness.new_conversation();
    // 尚未开始：JSONL 导出返回结构化“会话尚未开始”。
    let err = orch.export_session_log(&conv).expect_err("no log yet");
    assert_eq!(err.code(), "not_found");
    assert!(err.message().contains("会话尚未开始"), "{err}");
    let empty_md = orch.export_conversation_markdown(&conv).expect("empty md");
    assert!(empty_md.contains(&format!("session_id: \"{conv}\"")));
    assert!(empty_md.contains("# 测试对话"));
    assert!(empty_md.contains("测试工作区"));
    assert!(empty_md.contains("_（暂无可见对话内容）_"));

    let report = orch.send_and_wait(&conv, "stream", WAIT).expect("stream");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let tool_report = orch.send_and_wait(&conv, "tool", WAIT).expect("tool");
    assert_eq!(tool_report.outcome, TurnOutcome::Completed);
    let meta_before = orch.get_conversation(&conv).unwrap();
    let snap_before = snapshot(orch, &conv);
    let md = orch.export_conversation_markdown(&conv).expect("markdown");
    assert!(md.starts_with("---\n"));
    assert!(md.contains(&format!("session_id: \"{conv}\"")));
    assert!(md.contains("# 测试对话"));
    assert!(md.contains("测试工作区"));
    assert!(md.contains("模型："));
    assert!(md.contains("Agent 预设："));
    assert!(md.contains("创建时间："));
    assert!(md.contains("### 用户"));
    assert!(md.contains("stream"));
    assert!(md.contains("tool"));
    assert!(md.contains("你好，世界。我是 Just Agent。"));
    assert!(md.contains("先想一想：答案很简单。"));
    assert!(md.contains("<summary>思考（已完成）</summary>"));
    assert!(md.contains("<summary>工具：bash（已完成）"));
    assert!(md.contains("echo hi"));
    assert!(md.contains("完成：hi"));
    assert!(md.contains("```json"));
    assert!(md.contains("```text"));
    assert!(!md.contains("api_key"));
    assert!(!md.contains("system prompt"));
    assert_eq!(md, orch.export_conversation_markdown(&conv).unwrap(), "导出内容确定");
    assert_eq!(orch.get_conversation(&conv).unwrap(), meta_before, "导出只读，不改元数据/updated_at");
    assert_eq!(snapshot(orch, &conv).entries, snap_before.entries, "导出只读，不改 transcript");

    // JSONL：真实 pi 会话文件字节。
    let source_path = meta_before.session_path.clone().unwrap();
    let export = orch.export_session_log(&conv).expect("session log");
    assert_eq!(export.media_type, "application/x-ndjson");
    assert!(export.filename.starts_with(&format!("session-{conv}-")));
    assert!(export.filename.ends_with(".jsonl"));
    assert!(!export.filename.contains('/') && !export.filename.contains('\\'));
    assert_eq!(export.bytes, fs::read(&source_path).unwrap(), "原始日志字节，不脱敏不修改");

    // 恶意标题不会导致路径穿越；文件名只保留安全字符。
    let renamed = orch.rename_conversation(&conv, "../../evil / title: x").expect("rename");
    assert_eq!(renamed.title, "../../evil / title: x");
    let export = orch.export_session_log(&conv).expect("log after rename");
    assert!(export.filename.starts_with(&format!("session-{conv}-")));
    assert!(export.filename.ends_with(".jsonl"));
    assert!(
        !export.filename.contains('/') && !export.filename.contains('\\') && !export.filename.contains(':')
    );
    assert!(!export.filename.contains(".."));
    assert!(!Path::new(&export.filename).is_absolute());
    let md2 = orch.export_conversation_markdown(&conv).expect("md after rename");
    assert!(md2.contains("../../evil / title: x"));

    // 关闭进程后导出仍工作（不启动 pi，只读磁盘与持久状态）。
    orch.close_conversation(&conv).expect("close");
    let export = orch.export_session_log(&conv).expect("log after close");
    assert_eq!(export.bytes, fs::read(&source_path).unwrap());
    let md3 = orch.export_conversation_markdown(&conv).expect("md after close");
    assert!(md3.contains("你好，世界。我是 Just Agent。"));
    assert!(!snapshot(orch, &conv).process_running, "导出不启动 pi");
    // session_path 指向不存在的文件 → 明确错误。
    let mut meta = orch.get_conversation(&conv).unwrap();
    meta.session_path =
        Some(harness.temp.path().join("missing-session.jsonl").to_string_lossy().into_owned());
    orch.store().update_conversation(&meta).unwrap();
    let err = orch.export_session_log(&conv).expect_err("missing file");
    assert_eq!(err.code(), "not_found");
    assert!(err.message().contains("会话尚未开始"), "{err}");
    assert_eq!(orch.export_session_log("conv-missing").unwrap_err().code(), "not_found");
}

#[test]
fn last_turn_outcome_persists_for_completed_aborted_interrupted_failed_and_waiting() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;

    // Completed
    let completed = harness.new_conversation();
    let report = orch.send_and_wait(&completed, "stream", WAIT).expect("stream");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert_eq!(orch.get_conversation(&completed).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));
    assert_eq!(
        orch.list_conversations(Some(&harness.workspace_id))
            .unwrap()
            .iter()
            .find(|c| c.id == completed)
            .unwrap()
            .last_turn_outcome,
        Some(TurnOutcome::Completed)
    );

    // Running 保留上一次终态（不写 Running）
    let turn = orch.send_with_mode(&completed, "delay:800:运行中", SendMode::Steer).unwrap();
    assert_eq!(orch.get_conversation(&completed).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));
    let _ = orch.wait_turn(&completed, turn.turn_id, WAIT).unwrap();
    assert_eq!(orch.get_conversation(&completed).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));

    // Aborted
    let aborted = harness.new_conversation();
    let turn = orch.send_with_mode(&aborted, "slow", SendMode::Steer).unwrap();
    let _ = orch.stop(&aborted).expect("stop");
    let report = orch.wait_turn(&aborted, turn.turn_id, WAIT).expect("aborted");
    assert_eq!(report.outcome, TurnOutcome::Aborted);
    assert_eq!(orch.get_conversation(&aborted).unwrap().last_turn_outcome, Some(TurnOutcome::Aborted));

    // Failed
    let failed = harness.new_conversation();
    let err = orch.send_with_mode(&failed, "failprompt", SendMode::Steer).expect_err("fail");
    assert!(err.message().contains("没有可用模型"), "{err}");
    assert_eq!(orch.get_conversation(&failed).unwrap().last_turn_outcome, Some(TurnOutcome::Failed));

    // Interrupted（进程崩溃）
    let interrupted = harness.new_conversation();
    let turn = orch.send_with_mode(&interrupted, "crash", SendMode::Steer).unwrap();
    let report = orch.wait_turn(&interrupted, turn.turn_id, WAIT).expect("interrupted");
    assert_eq!(report.outcome, TurnOutcome::Interrupted);
    assert_eq!(
        orch.get_conversation(&interrupted).unwrap().last_turn_outcome,
        Some(TurnOutcome::Interrupted)
    );

    // WaitingForInteraction（持久化到会话元数据）
    let waiting = harness.new_conversation();
    let turn = orch.send_with_mode(&waiting, "ask", SendMode::Steer).unwrap();
    let report = orch.wait_turn(&waiting, turn.turn_id, WAIT).expect("waiting");
    assert_eq!(report.outcome, TurnOutcome::WaitingForInteraction);
    assert_eq!(
        orch.get_conversation(&waiting).unwrap().last_turn_outcome,
        Some(TurnOutcome::WaitingForInteraction)
    );
    assert_eq!(
        snapshot(orch, &waiting).conversation.last_turn_outcome,
        Some(TurnOutcome::WaitingForInteraction)
    );
    // 等待解除回到 Running：恢复上一次终态（这里是 None），不写 Running。
    let pending = orch.pending_interactions(&waiting).unwrap();
    orch.respond_interaction(
        &waiting,
        &pending[0].interaction_id,
        InteractionResponse::Value("just-agent".into()),
    )
    .unwrap();
    let during = orch.get_conversation(&waiting).unwrap().last_turn_outcome;
    assert_ne!(during, Some(TurnOutcome::Running));
    assert_ne!(during, Some(TurnOutcome::WaitingForInteraction));
    let done = orch.wait_turn(&waiting, turn.turn_id, WAIT).expect("after answer");
    assert_eq!(done.outcome, TurnOutcome::Completed);
    assert_eq!(orch.get_conversation(&waiting).unwrap().last_turn_outcome, Some(TurnOutcome::Completed));

    // 重启后仍能读出（列表与单条）。
    orch.close_all().unwrap();
    let restarted = Harness::open_orchestrator(&harness.data_dir);
    let expect = |id: &str, outcome: TurnOutcome| {
        let meta = restarted.get_conversation(id).expect("meta after restart");
        assert_eq!(meta.last_turn_outcome, Some(outcome), "{id}");
        let listed = restarted.list_conversations(Some(&harness.workspace_id)).unwrap();
        assert_eq!(
            listed.iter().find(|c| c.id == id).unwrap().last_turn_outcome,
            Some(outcome),
            "{id} listed"
        );
    };
    expect(&completed, TurnOutcome::Completed);
    expect(&aborted, TurnOutcome::Aborted);
    expect(&failed, TurnOutcome::Failed);
    expect(&interrupted, TurnOutcome::Interrupted);
    expect(&waiting, TurnOutcome::Completed);
    restarted.close_all().unwrap();
}

#[test]
fn reopening_repairs_unfinished_turn_and_persists_interrupted_outcome() {
    let harness = Harness::new();
    let orch = &harness.orchestrator;
    let conv = harness.new_conversation();
    let turn = orch.send_with_mode(&conv, "delay:2000:中断测试", SendMode::Steer).unwrap();
    // 模拟应用崩溃：不 stop，直接关闭（shutdown_live 会把活动回合标为 Interrupted）。
    orch.close_all().unwrap();
    assert_eq!(orch.get_conversation(&conv).unwrap().last_turn_outcome, Some(TurnOutcome::Interrupted));
    let restarted = Harness::open_orchestrator(&harness.data_dir);
    let snap = restarted.snapshot(&conv).expect("snapshot after restart");
    assert_eq!(snap.last_turn.as_ref().unwrap().outcome, TurnOutcome::Interrupted);
    assert_eq!(snap.conversation.last_turn_outcome, Some(TurnOutcome::Interrupted));
    assert_eq!(restarted.get_conversation(&conv).unwrap().last_turn_outcome, Some(TurnOutcome::Interrupted));
    let _ = turn;
    restarted.close_all().unwrap();
}
