#![allow(unused_assignments, unused_variables)]

mod common;

use std::collections::HashSet;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use just_app::app::{AppUiState, CenterView};
use just_app::backend::{AppAction, AppCommand, AppNotice, UiPreferencesSnapshot, WorkflowSnapshot};
use just_contracts::PermissionPreset;
use just_flow_core::*;
use just_flow_ui::{ThinkingLevel, WorkflowIntent};
use just_session::{InteractionResponse, SessionOrchestrator, TurnOutcome};
use just_settings::SettingsService;
use just_store::SqliteStore;
use just_ui::shell::{REVIEW_PANEL_WIDTH, ReviewTab, SIDEBAR_WIDTH};
use just_ui::theme::{Theme, ThemeMode, contrast_ratio};
use just_workbench::{NewTask, TaskPatch, TaskService, TimelineEntry, TimelinePhase};
use serde_json::json;

const T: Duration = Duration::from_secs(15);

fn node_name(snapshot: &WorkflowSnapshot, node_id: &NodeId) -> String {
    snapshot.document.node(node_id).expect("node in document").name.clone()
}

fn create_node(
    harness: &Harness,
    snapshot: &WorkflowSnapshot,
    type_id: &str,
    position: Point,
    conversation_id: Option<ConversationId>,
) -> (WorkflowSnapshot, NodeId) {
    let before: HashSet<NodeId> = snapshot.document.nodes.iter().map(|node| node.id.clone()).collect();
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::CreateNode {
        type_id: NodeTypeId::from(type_id),
        position,
        conversation_id,
    }));
    let next = harness
        .wait_workflow(T, |snapshot| snapshot.document.nodes.iter().any(|node| !before.contains(&node.id)));
    let id = next.document.nodes.iter().find(|node| !before.contains(&node.id)).expect("new node").id.clone();
    (next, id)
}

fn connect(
    harness: &Harness,
    from: &NodeId,
    from_port: &str,
    to: &NodeId,
    to_port: &str,
) -> WorkflowSnapshot {
    harness.submit(AppCommand::WorkflowIntent(link(from, from_port, to, to_port)));
    harness.wait_workflow(T, |snapshot| {
        snapshot.document.edges.iter().any(|edge| {
            &edge.from.node_id == from
                && edge.from.port == from_port
                && &edge.to.node_id == to
                && edge.to.port == to_port
        })
    })
}

fn update_config(
    harness: &Harness,
    node_id: &NodeId,
    kind: NodeKind,
    mut predicate: impl FnMut(&WorkflowSnapshot) -> bool,
) -> WorkflowSnapshot {
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::UpdateNodeConfig {
        node_id: node_id.clone(),
        kind,
    }));
    harness.wait_workflow(T, &mut predicate)
}

fn wait_flag(harness: &Harness, conversation_id: &str, key: &str, expected: bool) {
    let deadline = Instant::now() + T;
    loop {
        let value = harness
            .sidecar_opt(conversation_id)
            .and_then(|sidecar| sidecar.get(key).and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        if value == expected {
            return;
        }
        assert!(Instant::now() < deadline, "等待 sidecar {conversation_id}.{key} == {expected} 超时");
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_action_failed(harness: &Harness, action: AppAction) -> String {
    let deadline = Instant::now() + T;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "等待 {action:?} 失败通知超时");
        let notice = harness.backend.recv_notice_timeout(remaining).expect("后台通知");
        if let AppNotice::ActionFailed { action: failed_action, message } = notice {
            if failed_action == action {
                return message;
            }
        }
    }
}

fn build_dispatch_graph(
    harness: &Harness,
    leader_conv: &str,
    role_convs: &[String],
    with_merge: bool,
) -> (WorkflowSnapshot, NodeId, Vec<NodeId>, NodeId, Option<NodeId>) {
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, leader_conv);
    let roles: Vec<NodeId> =
        role_convs.iter().map(|conversation_id| node_for_conversation(&snapshot, conversation_id)).collect();
    let role_names: Vec<String> = roles.iter().map(|role| node_name(&snapshot, role)).collect();
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetLeader { node_id: leader.clone() }));
    snapshot = harness.wait_workflow(T, |s| s.document.leader_node_id.as_ref() == Some(&leader));
    let (next, dispatch) = create_node(harness, &snapshot, "dispatch", Point::new(620.0, 80.0), None);
    snapshot = next;
    let expected = role_names.clone();
    snapshot = update_config(harness, &dispatch, NodeKind::dispatch(role_names.clone()), |s| {
        matches!(
            s.document.node(&dispatch).map(|node| &node.kind),
            Some(NodeKind::Dispatch { targets })
                if targets.iter().map(String::as_str).collect::<Vec<_>>()
                    == expected.iter().map(String::as_str).collect::<Vec<_>>()
        )
    });
    let merge = if with_merge {
        let (next, merge) = create_node(harness, &snapshot, "merge", Point::new(900.0, 240.0), None);
        snapshot = next;
        Some(merge)
    } else {
        None
    };
    snapshot = connect(harness, &leader, "output", &dispatch, "input");
    for (name, role) in role_names.iter().zip(roles.iter()) {
        snapshot = connect(harness, &dispatch, name, role, "input");
    }
    if let Some(merge) = &merge {
        for role in &roles {
            snapshot = connect(harness, role, "output", merge, "input");
        }
        snapshot = connect(harness, merge, "output", &leader, "input");
    }
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);
    (snapshot, leader, roles, dispatch, merge)
}

fn pid_alive(pid: u64) -> bool {
    let filter = format!("PID eq {pid}");
    let output =
        std::process::Command::new("tasklist").args(["/FI", &filter, "/NH"]).output().expect("tasklist");
    String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
}

fn timeline_contains(entries: &[TimelineEntry], phase: TimelinePhase, needle: &str) -> bool {
    entries.iter().any(|entry| {
        (entry.phase == phase && entry.title.contains(needle))
            || timeline_contains(&entry.children, phase, needle)
    })
}

#[test]
fn two_round_dispatch_merge_completes_with_real_runner() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let _leader_conv = harness.create_named_conversation("首领");
    let _role1_conv = harness.create_named_conversation("研究员");
    let _role2_conv = harness.create_named_conversation("写作者");
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &_leader_conv);
    let role1 = node_for_conversation(&snapshot, &_role1_conv);
    let role2 = node_for_conversation(&snapshot, &_role2_conv);
    let leader_name = node_name(&snapshot, &leader);
    let role1_name = node_name(&snapshot, &role1);
    let role2_name = node_name(&snapshot, &role2);
    assert_eq!(leader_name, "首领");
    assert_eq!(role1_name, "研究员");
    assert_eq!(role2_name, "写作者");

    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetLeader { node_id: leader.clone() }));
    snapshot = harness.wait_workflow(T, |s| s.document.leader_node_id.as_ref() == Some(&leader));

    let (next, dispatch) = create_node(&harness, &snapshot, "dispatch", Point::new(620.0, 80.0), None);
    snapshot = next;
    snapshot = update_config(
        &harness,
        &dispatch,
        NodeKind::dispatch([role1_name.clone(), role2_name.clone()]),
        |s| matches!(s.document.node(&dispatch).map(|node| &node.kind), Some(NodeKind::Dispatch { targets }) if targets.iter().map(String::as_str).collect::<Vec<_>>() == vec![role1_name.as_str(), role2_name.as_str()]),
    );
    let (next, merge) = create_node(&harness, &snapshot, "merge", Point::new(900.0, 240.0), None);
    snapshot = next;
    snapshot = connect(&harness, &leader, "output", &dispatch, "input");
    snapshot = connect(&harness, &dispatch, &role1_name, &role1, "input");
    snapshot = connect(&harness, &dispatch, &role2_name, &role2, "input");
    snapshot = connect(&harness, &role1, "output", &merge, "input");
    snapshot = connect(&harness, &role2, "output", &merge, "input");
    snapshot = connect(&harness, &merge, "output", &leader, "input");
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("TWO_ROUNDS 开始任务", Some(8));
    let final_snapshot = harness.wait_workflow(Duration::from_secs(45), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let projection = final_snapshot.run.as_ref().expect("projection");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.rounds.len(), 2, "rounds: {:?}", projection.rounds);
    assert!(projection.rounds.iter().all(|round| round.status == RoundStatus::Completed));
    assert_eq!(
        projection.final_answer.as_ref().map(|value| value.text.as_str()),
        Some("最终答复：两轮已完成")
    );
    for node in [&leader, &role1, &role2, &dispatch, &merge] {
        assert_eq!(node_status(&final_snapshot, node), Some(NodeRunStatus::Completed), "节点 {node:?}");
    }
    assert!(final_snapshot.editable, "Completed 后地图应恢复可编辑");

    let leader_prompts = harness.prompts(&_leader_conv);
    assert_eq!(leader_prompts.len(), 3, "首次启动 + 两轮汇合批值");
    assert!(leader_prompts[0]["text"].as_str().unwrap().starts_with("TWO_ROUNDS"));
    let first_batch = leader_prompts[1]["text"].as_str().expect("first batch text");
    assert!(first_batch.contains("汇合节点收到的批值"));
    assert!(first_batch.contains("来源节点：研究员"));
    assert!(first_batch.contains("研究员结果"));
    assert!(first_batch.contains("来源节点：写作者"));
    assert!(first_batch.contains("写作者结果"));
    let second_batch = leader_prompts[2]["text"].as_str().expect("second batch text");
    assert!(second_batch.contains("研究员第二轮结果"));
    assert!(second_batch.contains("写作者第二轮结果"));

    let role1_prompts = harness.prompt_texts(&_role1_conv);
    let role2_prompts = harness.prompt_texts(&_role2_conv);
    assert_eq!(role1_prompts.len(), 2);
    assert_eq!(role2_prompts.len(), 2);
    assert!(role1_prompts[0].contains("第一轮"));
    assert!(role1_prompts[1].contains("第二轮"));
    assert!(role2_prompts[0].contains("第一轮"));
    assert!(role2_prompts[1].contains("第二轮"));
    // 两轮各一条用户提示 + 一条助手答复；桥接工具调用不额外回显成用户气泡。
    assert_eq!(harness.messages(&_role1_conv).len(), 4);
    assert_eq!(harness.messages(&_role2_conv).len(), 4);
    harness.close();
}

#[test]
fn invalid_graph_rejects_start_and_running_map_is_locked() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("首领");
    let snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &leader_conv);
    let (snapshot, dispatch) = create_node(&harness, &snapshot, "dispatch", Point::new(500.0, 100.0), None);
    let _snapshot = connect(&harness, &leader, "output", &dispatch, "input");

    harness.start_run("INVALID_GRAPH_SHOULD_NOT_RUN", None);
    let error = harness.wait_for_error(T);
    assert!(error.contains("无法启动工作流"), "error: {error}");
    assert!(error.contains("工作流图校验失败"), "error: {error}");
    assert!(
        harness.store.list_runs_for_workspace(&harness.workspace_id).expect("runs").is_empty(),
        "校验失败不得创建 Run"
    );

    // 单 Agent 图跑 SLOW_WAIT，验证运行中地图只读、不能删除参与对话，并可停止。
    let harness2 = Harness::new();
    let _model2 = harness2.configure_fake_model();
    let leader_conv2 = harness2.create_named_conversation("首领");
    let snapshot2 = harness2.refresh_workflow();
    let leader2 = node_for_conversation(&snapshot2, &leader_conv2);
    let original_position = snapshot2.document.node(&leader2).expect("leader node").position.clone();
    harness2.start_run("SLOW_WAIT 开始", None);
    harness2.wait_prompt_count(&leader_conv2, 1);
    harness2.submit(AppCommand::WorkflowIntent(WorkflowIntent::MoveNode {
        node_id: leader2.clone(),
        position: Point::new(777.0, 777.0),
    }));
    let error = harness2.wait_for_error(T);
    assert!(error.contains("地图为只读"), "error: {error}");
    let refreshed = harness2.refresh_workflow();
    assert_eq!(
        refreshed.document.node(&leader2).expect("leader node").position,
        original_position,
        "运行中 MoveNode 不得落盘"
    );

    harness2.submit(AppCommand::DeleteConversation { conversation_id: leader_conv2.clone() });
    let failed = loop {
        let notice = harness2.backend.recv_notice_timeout(T).expect("backend notice");
        if let AppNotice::ActionFailed { action, message } = notice {
            if action == AppAction::DeleteConversation {
                break message;
            }
        }
    };
    assert!(failed.contains("工作流运行进行中"), "failed: {failed}");

    harness2.submit(AppCommand::StopRun { workspace_id: harness2.workspace_id.clone() });
    let stopped = harness2.wait_workflow(Duration::from_secs(20), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Stopped)
    });
    assert!(stopped.editable, "Stopped 后地图应恢复可编辑");
    wait_flag(&harness2, &leader_conv2, "aborted", true);
    assert_eq!(harness2.prompt_texts(&leader_conv2).len(), 1, "停止后不应重发提示");
    harness2.submit(AppCommand::WorkflowIntent(WorkflowIntent::MoveNode {
        node_id: leader2.clone(),
        position: Point::new(777.0, 777.0),
    }));
    let moved = harness2.wait_workflow(T, |s| {
        s.document.node(&leader2).is_some_and(|node| node.position == Point::new(777.0, 777.0))
    });
    assert_eq!(moved.document.node(&leader2).unwrap().position, Point::new(777.0, 777.0));
    harness.close();
    harness2.close();
}

#[test]
fn pause_and_continue_resume_without_resending_agent_prompt() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let _leader_conv = harness.create_named_conversation("首领");
    let role_conv = harness.create_named_conversation("研究员");
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &_leader_conv);
    let role = node_for_conversation(&snapshot, &role_conv);
    let role_name = node_name(&snapshot, &role);
    let (next, dispatch) = create_node(&harness, &snapshot, "dispatch", Point::new(620.0, 80.0), None);
    snapshot = update_config(
        &harness,
        &dispatch,
        NodeKind::dispatch([role_name.clone()]),
        |s| matches!(s.document.node(&dispatch).map(|node| &node.kind), Some(NodeKind::Dispatch { targets }) if targets.iter().map(String::as_str).collect::<Vec<_>>() == vec![role_name.as_str()]),
    );
    let _ = next;
    let (next, merge) = create_node(&harness, &snapshot, "merge", Point::new(900.0, 220.0), None);
    snapshot = next;
    snapshot = connect(&harness, &leader, "output", &dispatch, "input");
    snapshot = connect(&harness, &dispatch, &role_name, &role, "input");
    snapshot = connect(&harness, &role, "output", &merge, "input");
    snapshot = connect(&harness, &merge, "output", &leader, "input");
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("PAUSE_DISPATCH 暂停测试", None);
    harness.wait_prompt_count(&_leader_conv, 1);
    harness.submit(AppCommand::PauseRun { workspace_id: harness.workspace_id.clone() });
    let paused = harness.wait_workflow(Duration::from_secs(20), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Paused)
    });
    assert!(!paused.editable, "Paused 时地图仍只读");
    assert_eq!(harness.prompt_texts(&_leader_conv).len(), 1, "暂停不应重发提示");
    assert!(harness.prompts(&role_conv).is_empty(), "暂停安全点后不得启动下游 Agent");
    assert_eq!(harness.sidecar(&_leader_conv)["toolCalls"].as_array().map(Vec::len), Some(1));

    harness.submit(AppCommand::ContinueRun { workspace_id: harness.workspace_id.clone() });
    let completed = harness.wait_workflow(Duration::from_secs(20), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert!(completed.editable, "继续完成后地图可编辑");
    let leader_prompts = harness.prompt_texts(&_leader_conv);
    assert_eq!(leader_prompts.len(), 2, "首领只应收到初始提示与最终汇合批值，不重发初始提示");
    assert_eq!(leader_prompts[0], "PAUSE_DISPATCH 暂停测试");
    assert_eq!(harness.prompt_texts(&role_conv).len(), 1, "角色只应在继续后被调度一次");
    assert_eq!(
        harness.sidecar(&_leader_conv)["toolCalls"].as_array().map(Vec::len),
        Some(1),
        "继续不得重发分发工具调用"
    );
    assert!(completed.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed));
    harness.close();
}

#[test]
fn hidden_loaders_include_prompt_file_skill_mcp_and_reread_file() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let skill_id = harness.add_skill("SKILL_BODY_MARKER_E2E");
    let mcp_id = harness.add_mcp("E2E_DOCS_TOKEN");
    fs::write(harness.workspace_root.join("notes.md"), "FILE_CTX_E2E_V1").expect("write notes");
    let leader_conv = harness.create_named_conversation("首领");
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &leader_conv);

    let mut loaders = Vec::new();
    for (index, kind) in [
        LoaderConfig::prompt("PROMPT_CTX_E2E"),
        LoaderConfig::file("notes.md"),
        LoaderConfig::skill(skill_id),
        LoaderConfig::mcp(mcp_id),
    ]
    .into_iter()
    .enumerate()
    {
        let (next, loader) =
            create_node(&harness, &snapshot, "loader", Point::new(220.0, 120.0 + index as f32 * 120.0), None);
        snapshot = update_config(&harness, &loader, NodeKind::loader(kind), |s| {
            matches!(s.document.node(&loader).map(|node| &node.kind), Some(NodeKind::Loader { .. }))
        });
        let _ = next;
        snapshot = connect(&harness, &loader, "context", &leader, "context");
        loaders.push(loader);
    }
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("PLAIN_E2E_LOADER_ONE", None);
    let first = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let first_run_id = first.run.as_ref().expect("first run").run.id.clone();
    let leader_prompts = harness.prompts(&leader_conv);
    assert_eq!(leader_prompts.len(), 1);
    let hidden_one = leader_prompts[0]["hidden_context_text"].as_str().expect("hidden context");
    assert!(hidden_one.contains("PROMPT_CTX_E2E"));
    assert!(hidden_one.contains("FILE_CTX_E2E_V1"));
    assert!(hidden_one.contains("SKILL_BODY_MARKER_E2E"));
    assert!(!hidden_one.contains("E2E_DOCS_TOKEN"));
    assert!(!hidden_one.contains("fake-mcp.mjs"));
    assert!(!hidden_one.contains("mcpServers"));
    let mcp_servers = leader_prompts[0]["mcp_servers"].as_array().expect("mcp servers");
    assert_eq!(mcp_servers.len(), 1);
    assert_eq!(mcp_servers[0]["name"], json!("workflow-docs"));
    let user_messages = harness.messages(&leader_conv);
    assert!(user_messages.iter().any(|message| message == "PLAIN_E2E_LOADER_ONE"));
    for marker in ["PROMPT_CTX_E2E", "FILE_CTX_E2E_V1", "SKILL_BODY_MARKER_E2E", "fake-mcp.mjs"] {
        assert!(
            user_messages.iter().all(|message| !message.contains(marker)),
            "隐藏上下文不得进入用户气泡：{marker}"
        );
    }

    fs::write(harness.workspace_root.join("notes.md"), "FILE_CTX_E2E_V2").expect("update notes");
    harness.start_run("PLAIN_E2E_LOADER_TWO", None);
    let _second = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.id != first_run_id && run.run.status == RunStatus::Completed)
    });
    let leader_prompts = harness.prompts(&leader_conv);
    assert_eq!(leader_prompts.len(), 2, "第二轮启动应产生新提示");
    let hidden_two = leader_prompts[1]["hidden_context_text"].as_str().expect("hidden context two");
    assert!(hidden_two.contains("FILE_CTX_E2E_V2"));
    assert!(!hidden_two.contains("FILE_CTX_E2E_V1"));
    let _ = loaders;
    harness.close();
}

#[test]
fn plugin_node_runs_real_process_and_rejects_bad_params() {
    let harness = Harness::with_text_stats_plugin();
    let _model = harness.configure_fake_model();
    let _leader_conv = harness.create_named_conversation("首领");
    let receiver_conv = harness.create_named_conversation("接收者");
    let mut snapshot = harness.refresh_workflow();
    assert!(
        snapshot.plugin_node_types.iter().any(|type_id| type_id == "text-stats.summarize"),
        "plugin types: {:?} diags: {:?}",
        snapshot.plugin_node_types,
        snapshot.plugin_diagnostics
    );
    assert!(snapshot.plugin_diagnostics.is_empty(), "diagnostics: {:?}", snapshot.plugin_diagnostics);
    let leader = node_for_conversation(&snapshot, &_leader_conv);
    let receiver = node_for_conversation(&snapshot, &receiver_conv);

    let (next, plugin) =
        create_node(&harness, &snapshot, "text-stats.summarize", Point::new(620.0, 140.0), None);
    snapshot = next;
    assert!(matches!(
        snapshot.document.node(&plugin).map(|node| &node.kind),
        Some(NodeKind::Plugin { type_id, params })
            if type_id.as_str() == "text-stats.summarize" && params.get("label").is_some()
    ));
    let revision_before_bad = snapshot.revision;
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::UpdateNodeConfig {
        node_id: plugin.clone(),
        kind: NodeKind::plugin(
            "text-stats.summarize",
            json!({"label": "", "includeWhitespace": "not-a-bool"}),
        ),
    }));
    let error = harness.wait_for_error(T);
    assert!(error.contains("参数无效"), "error: {error}");
    let after_bad = harness.refresh_workflow();
    assert_eq!(after_bad.revision, revision_before_bad, "无效参数不得改写地图");
    snapshot = after_bad;

    snapshot = connect(&harness, &leader, "output", &plugin, "input");
    snapshot = connect(&harness, &plugin, "summary", &receiver, "input");
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("PLUGIN_E2E 统计我", None);
    let final_snapshot = harness.wait_workflow(Duration::from_secs(40), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    for node in [&leader, &plugin, &receiver] {
        assert_eq!(node_status(&final_snapshot, node), Some(NodeRunStatus::Completed), "节点 {node:?}");
    }
    let receiver_prompts = harness.prompts(&receiver_conv);
    assert_eq!(receiver_prompts.len(), 1, "接收者应收到插件下游的一次输入");
    let receiver_prompt = receiver_prompts[0]["text"].as_str().expect("receiver prompt");
    assert!(receiver_prompt.contains("文本统计："), "receiver prompt: {receiver_prompt}");
    assert!(receiver_prompt.contains("完成：PLUGIN_E2E 统计我"), "receiver prompt: {receiver_prompt}");
    assert!(final_snapshot.run.as_ref().is_some_and(|run| run.final_answer.is_some()));
    harness.close();
}

#[test]
fn model_and_thinking_intents_update_session_without_touching_graph() {
    let harness = Harness::new();
    let model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("首领");
    let _snapshot = harness.refresh_workflow();
    let snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &leader_conv);
    let revision_before = snapshot.revision;
    let document_before = snapshot.document.clone();

    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetAgentModel {
        node_id: leader.clone(),
        conversation_id: leader_conv.clone().into(),
        model_id: Some(model.id.clone()),
    }));
    let after_model = harness.wait_workflow(T, |s| {
        s.conversation_settings.iter().any(|option| {
            option.conversation_id.as_str() == leader_conv
                && option.selected_model.as_deref() == Some(model.id.as_str())
        })
    });
    assert_eq!(after_model.revision, revision_before, "模型选择不得写图");
    assert_eq!(after_model.document, document_before);

    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetAgentThinking {
        node_id: leader.clone(),
        conversation_id: leader_conv.clone().into(),
        thinking_level: Some(ThinkingLevel::High),
    }));
    let after_thinking = harness.wait_workflow(T, |s| {
        s.conversation_settings.iter().any(|option| {
            option.conversation_id.as_str() == leader_conv
                && option.selected_thinking.as_deref() == Some(ThinkingLevel::High.as_str())
        })
    });
    assert_eq!(after_thinking.revision, revision_before, "思考强度选择不得写图");
    assert_eq!(after_thinking.document, document_before);
    let options = harness.orchestrator.session_options(&leader_conv).expect("session options");
    assert_eq!(options.selected_model.as_deref(), Some(model.id.as_str()));
    assert_eq!(options.selected_thinking.as_deref(), Some(ThinkingLevel::High.as_str()));

    // 无效模型必须报错误，且不产生乐观更新。
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetAgentModel {
        node_id: leader.clone(),
        conversation_id: leader_conv.clone().into(),
        model_id: Some("missing-model".to_owned()),
    }));
    let error = harness.wait_for_error(T);
    assert!(error.contains("模型失败"), "error: {error}");
    let options_after =
        harness.orchestrator.session_options(&leader_conv).expect("session options after failure");
    assert_eq!(options_after.selected_model.as_deref(), Some(model.id.as_str()));
    harness.close();
}

#[test]
fn workspace_conversations_map_and_ui_preferences_persist_across_restart() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let conversation_id = harness.create_named_conversation("持久对话");
    let snapshot = harness.refresh_workflow();
    let node = node_for_conversation(&snapshot, &conversation_id);
    assert_eq!(node_name(&snapshot, &node), "持久对话");
    let revision = snapshot.revision;
    let preferences = UiPreferencesSnapshot {
        appearance: "dark".to_owned(),
        font_size: "medium".to_owned(),
        reduce_motion: true,
        language: "simplified_chinese".to_owned(),
        startup: "restore_last_session".to_owned(),
        density: "comfortable".to_owned(),
        ..UiPreferencesSnapshot::default()
    };
    preferences.save(&harness.store).expect("save ui preferences");
    let data_dir = harness.data_dir.clone();
    let plugins_dir = harness.plugins_dir.clone();
    let workspace_id = harness.workspace_id.clone();
    harness.backend.shutdown_nonblocking();
    harness.orchestrator.close_all().expect("close old orchestrator");

    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("reopen store");
    let settings = SettingsService::new(store.clone());
    let supervisor =
        just_session::PiSupervisor::new(just_pi::PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let backend = just_app::backend::AppBackend::spawn(orchestrator.clone(), data_dir, plugins_dir);
    // 初始 State
    let mut state = None;
    for _ in 0..20 {
        if let Ok(AppNotice::State(snapshot)) = backend.recv_notice_timeout(Duration::from_secs(5)) {
            let snapshot = *snapshot;
            if snapshot.workspaces.iter().any(|workspace| workspace.id == workspace_id) {
                state = Some(snapshot);
                break;
            }
        }
    }
    let state = state.expect("initial State after restart");
    assert_eq!(state.settings.default_permission, PermissionPreset::FullAccess);
    assert!(state.ui_preferences.reduce_motion, "ui preferences must load from SQLite");
    assert!(state.conversations.is_empty(), "选择工作区前不加载对话");
    backend
        .submit(AppCommand::SelectWorkspace { workspace_id: Some(workspace_id.clone()) })
        .expect("select workspace");
    let mut workflow = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(AppNotice::WorkflowState(snapshot)) = backend.recv_notice_timeout(Duration::from_secs(2)) {
            let snapshot = *snapshot;
            if snapshot.workspace_id == workspace_id {
                workflow = Some(snapshot);
                break;
            }
        }
    }
    let workflow = workflow.expect("WorkflowState after restart");
    assert_eq!(workflow.revision, revision, "地图 revision 应保留");
    let node_after = node_for_conversation(&workflow, &conversation_id);
    assert_eq!(node_name(&workflow, &node_after), "持久对话");
    assert_eq!(orchestrator.get_conversation(&conversation_id).expect("conversation meta").title, "持久对话");
    backend.shutdown_nonblocking();
    let _ = orchestrator.close_all();
}
#[test]
fn layout_benchmark_100_nodes_200_edges_is_within_50fps_cpu_budget() {
    let mut document = WorkflowDocument::new();
    for index in 0..100u32 {
        let name = format!("relay-{index}");
        let id = NodeId::from(name.clone());
        let column = index % 10;
        let row = index / 10;
        document.nodes.push(
            FlowNode::new(id, name, NodeKind::relay())
                .with_position(Point::new(column as f32 * 240.0, row as f32 * 150.0)),
        );
    }
    for index in 0..200u32 {
        let from = (index % 100) as usize;
        let mut to = ((index as usize * 7 + 13) % 100) as usize;
        if to == from {
            to = (to + 1) % 100;
        }
        document.edges.push(FlowEdge::new(
            format!("edge-{index}"),
            PortRef::new(document.nodes[from].id.clone(), "output"),
            PortRef::new(document.nodes[to].id.clone(), "input"),
        ));
    }
    let registry = NodeTypeRegistry::builtin();
    let benchmark = just_flow_ui::measure_layout(&document, &registry, 200);
    let per_iteration_ms = benchmark.micros_per_iteration() / 1000.0;
    eprintln!(
        "layout benchmark: nodes={} edges={} iterations={} micros_per_iteration={:.1} ({per_iteration_ms:.2} ms, CPU scene build only; GPU frame rate not measured)",
        benchmark.nodes,
        benchmark.edges,
        benchmark.iterations,
        benchmark.micros_per_iteration()
    );
    assert_eq!(benchmark.nodes, 100);
    assert_eq!(benchmark.edges, 200);
    // 50 fps 的每帧预算是 20 ms；这里仅测派生场景构建的 CPU 时间，不是 GPU 帧率。
    assert!(per_iteration_ms < 20.0, "100 节点 / 200 边场景构建超过 20 ms 预算：{per_iteration_ms:.2} ms");
}

#[test]
fn safe_defaults_and_reduce_motion_reveal_contract() {
    assert_eq!(PermissionPreset::default(), PermissionPreset::FullAccess);
    let computer_state = just_computer::ComputerUseState::default();
    assert!(!computer_state.enabled, "电脑操作默认必须关闭");
    assert!(computer_state.grants.is_empty());
    let computer_settings = just_computer::ComputerUseSettings::default();
    assert!(!computer_settings.allow_system_input, "系统输入默认必须关闭");
    let preferences = UiPreferencesSnapshot::default();
    assert!(!preferences.reduce_motion, "减弱动效默认关闭");

    let theme = just_ui::theme::Theme::dark();
    assert!(
        just_ui::motion::RevealSpec::fade(&theme, just_ui::motion::MotionSpeed::Fast, true).is_none(),
        "reduce_motion=true 时不得生成淡入动画规格"
    );
    assert!(
        just_ui::motion::RevealSpec::rise(&theme, just_ui::motion::MotionSpeed::Fast, true, 2.0).is_none(),
        "reduce_motion=true 时不得生成上浮动画规格"
    );
    assert!(just_ui::motion::RevealSpec::fade(&theme, just_ui::motion::MotionSpeed::Fast, false).is_some());
    let ui = just_app::app::AppUiState::default();
    assert_eq!(ui.center_view, just_app::app::CenterView::Conversation);
}
#[test]
fn workflow_approval_and_interaction_answers_resume_same_turn() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("审批首领");
    harness
        .orchestrator
        .set_permission(&leader_conv, PermissionPreset::WorkspaceWrite)
        .expect("set limited permission");
    let _snapshot = harness.refresh_workflow();

    harness.start_run("APPROVAL_WAIT 请审批", None);
    let waiting = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser)
            && s.pending_interactions.len() == 1
    });
    let run = waiting.run.as_ref().expect("waiting run");
    let pending = &waiting.pending_interactions[0];
    assert!(pending.is_approval(), "pending: {pending:?}");
    assert_eq!(pending.method, "confirm");
    let interaction_id = pending.interaction_id.clone();
    let run_id = run.run.id.clone();
    let prompts_before = harness.prompt_texts(&leader_conv).len();
    assert_eq!(prompts_before, 1);

    harness.submit(AppCommand::AnswerWorkflowApproval {
        workspace_id: harness.workspace_id.clone(),
        run_id,
        interaction_id,
        answer: just_settings::ApprovalAnswer::ApproveOnce,
    });
    let completed = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert_eq!(
        completed.run.as_ref().and_then(|run| run.final_answer.as_ref()).map(|value| value.text.as_str()),
        Some("审批后完成")
    );
    assert_eq!(harness.sidecar(&leader_conv)["approval"]["confirmed"], json!(true));
    assert_eq!(harness.prompt_texts(&leader_conv).len(), 1, "审批回答继续同一回合，不新增用户提示");
    assert!(
        harness.messages(&leader_conv).iter().all(|message| message != "继续"),
        "审批回答不得以“继续”新回合提交"
    );

    harness.start_run("ASK_WAIT 请补充信息", None);
    let waiting = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser)
            && s.pending_interactions.len() == 1
    });
    let run = waiting.run.as_ref().expect("waiting run");
    let pending = &waiting.pending_interactions[0];
    assert!(!pending.is_approval(), "pending: {pending:?}");
    assert_eq!(pending.method, "input");
    let interaction_id = pending.interaction_id.clone();
    let run_id = run.run.id.clone();
    assert_eq!(harness.prompt_texts(&leader_conv).len(), 2);

    harness.submit(AppCommand::AnswerWorkflowInteraction {
        workspace_id: harness.workspace_id.clone(),
        run_id,
        interaction_id,
        response: InteractionResponse::Value("E2E 补充回答".to_owned()),
    });
    let completed = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert_eq!(
        completed.run.as_ref().and_then(|run| run.final_answer.as_ref()).map(|value| value.text.as_str()),
        Some("已收到补充：E2E 补充回答")
    );
    assert_eq!(harness.sidecar(&leader_conv)["ask"]["answer"], json!("E2E 补充回答"));
    assert_eq!(harness.prompt_texts(&leader_conv).len(), 2, "交互回答继续同一回合，不新增用户提示");
    harness.close();
}
#[test]
fn restart_recovery_continues_only_interrupted_conversation() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("首领");
    let role1_conv = harness.create_named_conversation("研究员");
    let role2_conv = harness.create_named_conversation("写作者");
    let _ = build_dispatch_graph(&harness, &leader_conv, &[role1_conv.clone(), role2_conv.clone()], true);

    harness.start_run("DISPATCH_TWO_WITH_CRASH 开始任务", None);
    let interrupted = harness.wait_workflow(Duration::from_secs(40), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Interrupted)
    });
    let projection = interrupted.run.as_ref().expect("interrupted projection");
    assert_eq!(
        node_status(&interrupted, &node_for_conversation(&interrupted, &leader_conv)),
        Some(NodeRunStatus::Interrupted)
    );
    assert_eq!(
        node_status(&interrupted, &node_for_conversation(&interrupted, &role1_conv)),
        Some(NodeRunStatus::Completed)
    );
    assert_eq!(
        node_status(&interrupted, &node_for_conversation(&interrupted, &role2_conv)),
        Some(NodeRunStatus::Completed)
    );
    assert_eq!(projection.rounds.len(), 1, "首轮角色已完成");
    let leader_prompts_before = harness.prompt_texts(&leader_conv);
    let role1_prompts_before = harness.prompt_texts(&role1_conv);
    let role2_prompts_before = harness.prompt_texts(&role2_conv);
    let role1_messages_before = harness.messages(&role1_conv).len();
    let role2_messages_before = harness.messages(&role2_conv).len();
    assert_eq!(leader_prompts_before.len(), 2, "首领先启动一次，再收到首轮汇合批值后崩溃");
    assert_eq!(role1_prompts_before.len(), 1);
    assert_eq!(role2_prompts_before.len(), 1);

    // 关闭 backend/orchestrator 并重建：backend 启动时执行 recover_workflows_after_restart。
    let harness = harness.reopen();
    let recovered = harness.select_workspace();
    assert!(
        recovered.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Interrupted),
        "重启后应保持可继续的 Interrupted 状态：{:?}",
        recovered.run.as_ref().map(|run| run.run.status)
    );
    assert_eq!(harness.prompt_texts(&role1_conv), role1_prompts_before, "重启不得重调已完成角色");
    assert_eq!(harness.prompt_texts(&role2_conv), role2_prompts_before, "重启不得重调已完成角色");

    harness.submit(AppCommand::ContinueRun { workspace_id: harness.workspace_id.clone() });
    let completed = harness.wait_workflow(Duration::from_secs(40), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let role1_prompts_after = harness.prompt_texts(&role1_conv);
    let role2_prompts_after = harness.prompt_texts(&role2_conv);
    assert_eq!(role1_prompts_after, role1_prompts_before, "继续后已完成角色调用数不得增加");
    assert_eq!(role2_prompts_after, role2_prompts_before, "继续后已完成角色调用数不得增加");
    assert_eq!(harness.messages(&role1_conv).len(), role1_messages_before);
    assert_eq!(harness.messages(&role2_conv).len(), role2_messages_before);
    let leader_prompts_after = harness.prompt_texts(&leader_conv);
    assert_eq!(leader_prompts_after.len(), leader_prompts_before.len() + 1, "只向被中断的首领发一次继续");
    assert_eq!(leader_prompts_after.last().map(String::as_str), Some("继续"));
    let projection = completed.run.as_ref().expect("completed projection");
    assert_eq!(projection.run.status, RunStatus::Completed);
    assert_eq!(projection.final_answer.as_ref().map(|value| value.text.as_str()), Some("继续后完成"));
    harness.close();
}

#[test]
fn judge_yes_and_no_routes_and_skipped_branch_do_not_block() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let _leader_conv = harness.create_named_conversation("首领");
    let yes_conv = harness.create_named_conversation("合格分支");
    let no_conv = harness.create_named_conversation("不合格分支");
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &_leader_conv);
    let yes_role = node_for_conversation(&snapshot, &yes_conv);
    let no_role = node_for_conversation(&snapshot, &no_conv);
    let (next, judge) = create_node(&harness, &snapshot, "judge", Point::new(620.0, 100.0), None);
    snapshot = next;
    snapshot = update_config(
        &harness,
        &judge,
        NodeKind::judge("FAKE_JUDGE_YES 是否合格"),
        |s| matches!(s.document.node(&judge).map(|node| &node.kind), Some(NodeKind::Judge { condition, .. }) if condition == "FAKE_JUDGE_YES 是否合格"),
    );
    snapshot = connect(&harness, &leader, "output", &judge, "input");
    snapshot = connect(&harness, &judge, "yes", &yes_role, "input");
    snapshot = connect(&harness, &judge, "no", &no_role, "input");
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("JUDGE_YES 任务", None);
    let first = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let first_run_id = first.run.as_ref().expect("first run").run.id.clone();
    assert_eq!(node_status(&first, &leader), Some(NodeRunStatus::Completed));
    assert_eq!(
        node_status(&first, &judge),
        Some(NodeRunStatus::Completed),
        "真实 bridge/engine judge 路径已执行"
    );
    assert_eq!(node_status(&first, &yes_role), Some(NodeRunStatus::Completed));
    assert_eq!(node_status(&first, &no_role), Some(NodeRunStatus::Skipped), "no 出口应被跳过且不阻塞");
    let yes_prompts = harness.prompt_texts(&yes_conv);
    assert_eq!(yes_prompts.len(), 1);
    assert!(yes_prompts[0].contains("完成：JUDGE_YES 任务"), "yes 分支应收到原值：{yes_prompts:?}");
    assert!(harness.prompt_texts(&no_conv).is_empty());

    snapshot = update_config(
        &harness,
        &judge,
        NodeKind::judge("FAKE_JUDGE_NO 是否通过"),
        |s| matches!(s.document.node(&judge).map(|node| &node.kind), Some(NodeKind::Judge { condition, .. }) if condition == "FAKE_JUDGE_NO 是否通过"),
    );
    let _ = snapshot;
    harness.start_run("JUDGE_NO 任务", None);
    let second = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.id != first_run_id && run.run.status == RunStatus::Completed)
    });
    assert_eq!(node_status(&second, &judge), Some(NodeRunStatus::Completed));
    assert_eq!(node_status(&second, &yes_role), Some(NodeRunStatus::Skipped));
    assert_eq!(node_status(&second, &no_role), Some(NodeRunStatus::Completed));
    assert_eq!(harness.prompt_texts(&yes_conv).len(), 1, "yes 分支在 no 判定下不得执行");
    let no_prompts = harness.prompt_texts(&no_conv);
    assert_eq!(no_prompts.len(), 1);
    assert!(no_prompts[0].contains("完成：JUDGE_NO 任务"), "no 分支应收到原值：{no_prompts:?}");
    harness.close();
}

#[test]
fn non_dispatch_role_output_only_broadcasts_to_connected_targets() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("首领");
    let role1_conv = harness.create_named_conversation("研究员");
    let role2_conv = harness.create_named_conversation("写作者");
    let observer_conv = harness.create_named_conversation("观察者");
    let (snapshot, _leader, roles, _dispatch, _merge) =
        build_dispatch_graph(&harness, &leader_conv, &[role1_conv.clone(), role2_conv.clone()], true);
    let observer = node_for_conversation(&snapshot, &observer_conv);
    let _snapshot = connect(&harness, &roles[0], "output", &observer, "input");

    harness.start_run("DISPATCH_TWO 广播测试", None);
    let completed = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let projection = completed.run.as_ref().expect("projection");
    assert_eq!(projection.rounds.len(), 1);
    let role1_prompts = harness.prompts(&role1_conv);
    let role2_prompts = harness.prompts(&role2_conv);
    let observer_prompts = harness.prompts(&observer_conv);
    assert_eq!(role1_prompts.len(), 1);
    assert_eq!(role2_prompts.len(), 1);
    assert_eq!(observer_prompts.len(), 1, "观察者只应收到与它相连的研究员输出一次");
    assert_eq!(role1_prompts[0]["dispatch_tools"], json!([]), "角色无分发能力");
    assert_eq!(role2_prompts[0]["dispatch_tools"], json!([]), "角色无分发能力");
    assert_eq!(observer_prompts[0]["dispatch_tools"], json!([]), "下游普通 Agent 无分发能力");
    let observer_text = observer_prompts[0]["text"].as_str().expect("observer prompt");
    assert!(observer_text.contains("研究员结果"), "observer prompt: {observer_text}");
    assert!(!observer_text.contains("写作者结果"), "未连接的写作者输出不得误投给观察者");
    assert_eq!(harness.messages(&role1_conv).len(), 2, "角色只收到一次分发消息与一次答复");
    assert_eq!(harness.messages(&role2_conv).len(), 2);
    assert_eq!(harness.messages(&observer_conv).len(), 2, "观察者只执行一次");
    harness.close();
}

#[test]
fn disabled_bypassable_relay_and_disabled_dispatch_merge_are_skipped() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let _leader_conv = harness.create_named_conversation("首领");
    let role1_conv = harness.create_named_conversation("研究员");
    let role2_conv = harness.create_named_conversation("写作者");
    let mut snapshot = harness.refresh_workflow();
    let leader = node_for_conversation(&snapshot, &_leader_conv);
    let role1 = node_for_conversation(&snapshot, &role1_conv);
    let role2 = node_for_conversation(&snapshot, &role2_conv);
    let role1_name = node_name(&snapshot, &role1);
    let role2_name = node_name(&snapshot, &role2);

    let (next, relay) = create_node(&harness, &snapshot, "relay", Point::new(500.0, 60.0), None);
    snapshot = connect(&harness, &leader, "output", &relay, "input");
    snapshot = connect(&harness, &relay, "output", &role1, "input");
    let (next, dispatch) = create_node(&harness, &snapshot, "dispatch", Point::new(500.0, 180.0), None);
    snapshot = next;
    let expected_targets = vec![role1_name.clone(), role2_name.clone()];
    snapshot = update_config(
        &harness,
        &dispatch,
        NodeKind::dispatch(expected_targets.clone()),
        |s| matches!(s.document.node(&dispatch).map(|node| &node.kind), Some(NodeKind::Dispatch { targets }) if targets.iter().map(String::as_str).collect::<Vec<_>>() == expected_targets.iter().map(String::as_str).collect::<Vec<_>>()),
    );
    snapshot = connect(&harness, &leader, "output", &dispatch, "input");
    snapshot = connect(&harness, &dispatch, &role1_name, &role1, "input");
    snapshot = connect(&harness, &dispatch, &role2_name, &role2, "input");
    let (next, merge) = create_node(&harness, &snapshot, "merge", Point::new(860.0, 240.0), None);
    snapshot = next;
    snapshot = connect(&harness, &role1, "output", &merge, "input");
    snapshot = connect(&harness, &merge, "output", &leader, "input");

    for node in [&relay, &dispatch, &merge] {
        harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetNodeEnabled {
            node_id: node.clone(),
            enabled: false,
        }));
        snapshot = harness.wait_workflow(T, |s| s.document.node(node).is_some_and(|node| !node.enabled));
    }
    assert!(snapshot.validation_diagnostics.is_empty(), "诊断：{:?}", snapshot.validation_diagnostics);

    harness.start_run("BYPASS_E2E 任务", None);
    let completed = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert_eq!(node_status(&completed, &relay), Some(NodeRunStatus::Bypassed));
    assert_eq!(node_status(&completed, &dispatch), Some(NodeRunStatus::Skipped));
    assert_eq!(node_status(&completed, &merge), Some(NodeRunStatus::Skipped));
    assert_eq!(
        node_status(&completed, &role2),
        Some(NodeRunStatus::Idle),
        "被屏蔽的 Dispatch 不得启动角色 2"
    );
    assert_eq!(node_status(&completed, &role1), Some(NodeRunStatus::Completed));
    let projection = completed.run.as_ref().expect("projection");
    assert!(projection.rounds.is_empty(), "Dispatch 被屏蔽时不得创建分发轮次");
    let leader_prompts = harness.prompts(&_leader_conv);
    assert_eq!(leader_prompts.len(), 1, "Merge 被屏蔽后不得再调度首领");
    assert_eq!(leader_prompts[0]["dispatch_tools"], json!([]), "被屏蔽的 Dispatch 不得暴露工具");
    let role2_prompts = harness.prompts(&role2_conv);
    assert!(role2_prompts.is_empty(), "角色 2 不参与分发与汇合");
    let role1_prompts = harness.prompt_texts(&role1_conv);
    assert_eq!(role1_prompts.len(), 1);
    assert!(
        role1_prompts[0].contains("完成：BYPASS_E2E 任务"),
        "Relay 旁路后的值应原样到达角色 1：{role1_prompts:?}"
    );
    harness.close();
}

#[test]
fn dispatch_errors_are_corrected_or_rejected_without_duplicate_execution() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("首领");
    let role1_conv = harness.create_named_conversation("研究员");
    let role2_conv = harness.create_named_conversation("写作者");
    let _ = build_dispatch_graph(&harness, &leader_conv, &[role1_conv.clone(), role2_conv.clone()], true);

    harness.start_run("DISPATCH_CORRECT 开始任务", None);
    let completed = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    let projection = completed.run.as_ref().expect("projection");
    assert_eq!(projection.rounds.len(), 1);
    let leader_sidecar = harness.sidecar(&leader_conv);
    let calls = leader_sidecar["toolCalls"].as_array().expect("toolCalls");
    assert_eq!(calls.len(), 4, "unknown + first + duplicate + second");
    assert_eq!(calls[0]["receipt"]["ok"], json!(false));
    assert_eq!(calls[0]["receipt"]["error"]["code"], json!("invalid_input"), "未知目标被拒绝");
    assert_eq!(calls[1]["receipt"]["ok"], json!(true));
    assert_eq!(calls[1]["receipt"]["data"]["accepted_target"], json!("研究员"));
    assert_eq!(calls[1]["receipt"]["data"]["remaining_targets"], json!(["写作者"]));
    assert_eq!(calls[2]["receipt"]["ok"], json!(false));
    assert_eq!(calls[2]["receipt"]["error"]["code"], json!("conflict"), "重复分发被拒绝");
    assert_eq!(calls[3]["receipt"]["ok"], json!(true));
    assert_eq!(calls[3]["receipt"]["data"]["accepted_target"], json!("写作者"));
    assert_eq!(calls[3]["receipt"]["data"]["complete"], json!(true));
    let role1_prompts = harness.prompt_texts(&role1_conv);
    let role2_prompts = harness.prompt_texts(&role2_conv);
    assert_eq!(role1_prompts.len(), 1, "纠正后每个目标只执行一次");
    assert_eq!(role2_prompts.len(), 1);
    assert_eq!(harness.messages(&role1_conv).len(), 2);
    assert_eq!(harness.messages(&role2_conv).len(), 2);

    // 漏发：只发一个目标就结束 -> Interrupted，不重复执行且不启动任何角色。
    harness.start_run("DISPATCH_INCOMPLETE 开始任务", None);
    let interrupted = harness.wait_workflow(Duration::from_secs(30), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Interrupted)
    });
    let projection = interrupted.run.as_ref().expect("interrupted projection");
    assert!(projection.rounds.is_empty(), "漏发不得提交分发轮次");
    assert_eq!(harness.prompt_texts(&role1_conv), role1_prompts, "漏发后角色 1 调用数不得增加");
    assert_eq!(harness.prompt_texts(&role2_conv), role2_prompts, "漏发后角色 2 调用数不得增加");
    assert_eq!(harness.messages(&role1_conv).len(), 2);
    assert_eq!(harness.messages(&role2_conv).len(), 2);
    let calls_after_incomplete =
        harness.sidecar(&leader_conv)["toolCalls"].as_array().cloned().unwrap_or_default();
    assert_eq!(calls_after_incomplete.len(), 5, "漏发场景只新增一次成功分发调用");
    harness.close();
}

#[test]
fn plain_chat_workbench_tasks_and_timeline_persist_across_restart() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let conversation_id = harness.create_named_conversation("普通聊天");

    let report = harness
        .orchestrator
        .send_and_wait(&conversation_id, "你好 E2E", Duration::from_secs(10))
        .expect("普通聊天发送");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.assistant_text.contains("完成：你好 E2E"), "assistant: {:?}", report.assistant_text);
    let messages = harness.orchestrator.messages(&conversation_id).expect("messages");
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().any(|message| message.text == "你好 E2E"));
    assert!(messages.iter().any(|message| message.text.contains("完成：你好 E2E")));

    let task_service = TaskService::new(harness.store.clone());
    let task = task_service.create(NewTask::new(conversation_id.clone(), "真实任务 A")).expect("create task");
    let updated =
        task_service.update(&task.id, TaskPatch::new().title("真实任务 A 已更新")).expect("update task");
    assert_eq!(updated.title, "真实任务 A 已更新");

    let workbench = harness.load_workbench(Some(&conversation_id));
    assert!(workbench.load_error.is_none(), "load_error: {:?}", workbench.load_error);
    assert_eq!(workbench.tasks.len(), 1, "任务板应读取真实 SQLite tasks 表");
    assert_eq!(workbench.tasks[0].title, "真实任务 A 已更新");
    assert!(
        timeline_contains(&workbench.timeline, TimelinePhase::UserMessage, "你好 E2E"),
        "timeline: {:?}",
        workbench.timeline
    );
    assert!(
        timeline_contains(&workbench.timeline, TimelinePhase::AssistantMessage, "完成：你好 E2E"),
        "timeline: {:?}",
        workbench.timeline
    );
    assert!(workbench.timeline.iter().any(|entry| entry.phase == TimelinePhase::Turn));

    // 重启后历史、任务与时间线仍然可读回。
    let harness = harness.reopen();
    let _ = harness.select_workspace();
    let messages = harness.orchestrator.messages(&conversation_id).expect("messages after restart");
    assert_eq!(messages.len(), 2, "普通聊天历史应跨重启保留");
    assert!(messages.iter().any(|message| message.text == "你好 E2E"));
    assert!(messages.iter().any(|message| message.text.contains("完成：你好 E2E")));
    let workbench = harness.load_workbench(Some(&conversation_id));
    assert!(workbench.load_error.is_none(), "load_error: {:?}", workbench.load_error);
    assert_eq!(workbench.tasks.len(), 1);
    assert_eq!(workbench.tasks[0].title, "真实任务 A 已更新");
    assert!(
        timeline_contains(&workbench.timeline, TimelinePhase::UserMessage, "你好 E2E"),
        "timeline after restart: {:?}",
        workbench.timeline
    );
    assert!(
        timeline_contains(&workbench.timeline, TimelinePhase::AssistantMessage, "完成：你好 E2E"),
        "timeline after restart: {:?}",
        workbench.timeline
    );
    harness.close();
}

#[test]
fn conversation_archive_delete_syncs_nodes_edges_leader_and_running_edit_is_rejected() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let conv_a = harness.create_named_conversation("甲");
    let conv_b = harness.create_named_conversation("乙");
    let conv_c = harness.create_named_conversation("丙");
    let mut snapshot = harness.refresh_workflow();
    let node_a = node_for_conversation(&snapshot, &conv_a);
    let node_b = node_for_conversation(&snapshot, &conv_b);
    let node_c = node_for_conversation(&snapshot, &conv_c);
    let node_b_name = node_name(&snapshot, &node_b);
    let node_c_name = node_name(&snapshot, &node_c);

    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::SetLeader { node_id: node_b.clone() }));
    snapshot = harness.wait_workflow(T, |s| s.document.leader_node_id.as_ref() == Some(&node_b));
    let (next, relay) = create_node(&harness, &snapshot, "relay", Point::new(700.0, 100.0), None);
    snapshot = next;
    snapshot = connect(&harness, &node_b, "output", &relay, "input");
    snapshot = connect(&harness, &relay, "output", &node_c, "input");
    snapshot = connect(&harness, &node_a, "output", &node_c, "input");
    assert_eq!(snapshot.document.edges.len(), 3);

    // 归档只改元数据，不删除节点/边/首领。
    harness.submit(AppCommand::SetConversationArchived { conversation_id: conv_a.clone(), archived: true });
    harness.wait_state(T, |state| {
        state.conversations.iter().any(|conversation| conversation.id == conv_a && conversation.archived)
    });
    let after_archive = harness.refresh_workflow();
    assert!(after_archive.document.node(&node_a).is_some());
    assert_eq!(after_archive.document.edges.len(), 3);
    assert_eq!(after_archive.document.leader_node_id.as_ref(), Some(&node_b));

    // 删除当前首领（乙）：移除其节点及连线，自动补选第一个可用 Agent（甲）。
    harness.submit(AppCommand::DeleteConversation { conversation_id: conv_b.clone() });
    harness.wait_state(T, |state| state.conversations.iter().all(|conversation| conversation.id != conv_b));
    let after_delete_b = harness.refresh_workflow();
    assert!(after_delete_b.document.node(&node_b).is_none());
    assert!(
        after_delete_b
            .document
            .edges
            .iter()
            .all(|edge| edge.from.node_id != node_b && edge.to.node_id != node_b)
    );
    assert_eq!(after_delete_b.document.edges.len(), 2);
    assert_eq!(after_delete_b.document.leader_node_id.as_ref(), Some(&node_a), "删除首领后应补选甲");

    // 继续删除新首领（甲）：节点与连线被移除，自动补选最后剩余的 Agent（丙）。
    harness.submit(AppCommand::DeleteConversation { conversation_id: conv_a.clone() });
    harness.wait_state(T, |state| state.conversations.iter().all(|conversation| conversation.id != conv_a));
    let after_delete_a = harness.refresh_workflow();
    assert!(after_delete_a.document.node(&node_a).is_none());
    assert!(after_delete_a.document.node(&node_b).is_none());
    assert_eq!(after_delete_a.document.edges.len(), 1, "仅保留 relay -> 丙 的连线");
    assert_eq!(after_delete_a.document.leader_node_id.as_ref(), Some(&node_c), "删除甲后应补选丙");
    assert_eq!(after_delete_a.document.node(&node_c).expect("丙节点").name, node_c_name);

    // 运行中拒绝会修改地图/参与对话的操作。
    let original_position = after_delete_a.document.node(&node_c).expect("丙节点").position.clone();
    harness.start_run("SLOW_WAIT 运行锁", None);
    harness.wait_prompt_count(&conv_c, 1);
    harness.submit(AppCommand::RenameConversation {
        conversation_id: conv_c.clone(),
        title: "新名字".to_owned(),
    });
    let message = wait_action_failed(&harness, AppAction::RenameConversation);
    assert!(message.contains("运行进行中"), "rename during run: {message}");
    harness.submit(AppCommand::CreateConversation {
        workspace_id: harness.workspace_id.clone(),
        preset_id: None,
    });
    let message = wait_action_failed(&harness, AppAction::CreateConversation);
    assert!(message.contains("运行进行中"), "create during run: {message}");
    harness.submit(AppCommand::DeleteConversation { conversation_id: conv_c.clone() });
    let message = wait_action_failed(&harness, AppAction::DeleteConversation);
    assert!(message.contains("运行进行中"), "delete during run: {message}");
    harness.submit(AppCommand::WorkflowIntent(WorkflowIntent::MoveNode {
        node_id: node_c.clone(),
        position: Point::new(888.0, 888.0),
    }));
    let error = harness.wait_for_error(T);
    assert!(error.contains("地图为只读"), "move during run: {error}");
    let still_running = harness.refresh_workflow();
    assert_eq!(
        still_running.document.node(&node_c).expect("丙节点").position,
        original_position,
        "运行中禁止移动节点"
    );
    assert_eq!(
        harness.orchestrator.get_conversation(&conv_c).expect("丙 meta").title,
        node_c_name,
        "运行中禁止重命名对话"
    );

    harness.submit(AppCommand::StopRun { workspace_id: harness.workspace_id.clone() });
    harness.wait_workflow(Duration::from_secs(20), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Stopped)
    });
    harness
        .submit(AppCommand::RenameConversation {
            conversation_id: conv_c.clone(), title: "丙新".to_owned()
        });
    harness.wait_state(T, |state| {
        state
            .conversations
            .iter()
            .any(|conversation| conversation.id == conv_c && conversation.title == "丙新")
    });
    let after_rename = harness.refresh_workflow();
    assert_eq!(after_rename.document.node(&node_c).expect("丙节点").name, "丙新", "停止后重命名同步节点名");
    let _ = node_b_name;
    harness.close();
}

#[test]
fn ui_dark_chinese_empty_layout_smoke_without_gpu_render() {
    // 仅验证纯状态、主题 token、中文空态与布局常量；不启动 GPU/窗口，因此不等同真实渲染。
    let ui = AppUiState::default();
    assert_eq!(ui.theme, ThemeMode::Dark);
    assert!(ui.sidebar_open);
    assert!(!ui.review_open);
    assert!(!ui.settings_open);
    assert!(ui.modal.is_none());
    assert_eq!(ui.center_view, CenterView::Conversation);
    assert!(ui.selected_workspace_id.is_none());
    assert!(ui.selected_conversation_id.is_none());
    let (title, hint) = ui.center_empty_copy(false, false);
    assert_eq!(title, "还没有工作区");
    assert!(hint.contains("工作区"));
    let mut ui = AppUiState::default();
    ui.select_workspace(Some("ws-ui-smoke".to_owned()));
    let (title, hint) = ui.center_empty_copy(true, false);
    assert_eq!(title, "这个工作区还没有对话");
    assert!(hint.contains("对话"));
    let (title, hint) = ui.center_empty_copy(true, true);
    assert_eq!(title, "选择一个对话");
    assert!(hint.contains("左侧"));

    let labels: Vec<&str> = ReviewTab::ALL.iter().map(|tab| tab.label_zh()).collect();
    assert_eq!(labels, ["会话", "审阅", "文件", "时间线", "侧边对话"]);
    for tab in ReviewTab::ALL {
        let (title, hint) = tab.empty_copy();
        assert!(!title.is_empty() && !hint.is_empty(), "中文空态不得为空：{tab:?}");
        assert!(title.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)), "空态应为中文：{title}");
    }
    assert_eq!(ReviewTab::Session.empty_copy().0, "暂无会话信息");
    assert_eq!(ReviewTab::Timeline.empty_copy().0, "暂无时间线");
    assert!(SIDEBAR_WIDTH + REVIEW_PANEL_WIDTH <= 960.0, "最小窗口宽度应容纳侧栏与审阅面板");

    let dark = Theme::dark();
    assert_eq!(dark.mode, ThemeMode::Dark);
    assert!(contrast_ratio(dark.colors.text_primary, dark.colors.background) >= 7.0);
    assert!(contrast_ratio(dark.colors.text_secondary, dark.colors.background) >= 4.5);
    assert!(!dark.motion.fast().is_zero(), "默认应保留短动效；reduce_motion 由偏好关闭");
}
#[test]
fn wrong_run_or_invalid_interaction_does_not_consume_answer_and_valid_retry_works() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let leader_conv = harness.create_named_conversation("审批首领");
    harness
        .orchestrator
        .set_permission(&leader_conv, PermissionPreset::WorkspaceWrite)
        .expect("set limited permission");
    let _snapshot = harness.refresh_workflow();

    harness.start_run("APPROVAL_WAIT 请审批", None);
    let waiting = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser)
            && s.pending_interactions.len() == 1
    });
    let run_id = waiting.run.as_ref().expect("waiting run").run.id.clone();
    let interaction_id = waiting.pending_interactions[0].interaction_id.clone();
    let valid_approval = AppCommand::AnswerWorkflowApproval {
        workspace_id: harness.workspace_id.clone(),
        run_id: run_id.clone(),
        interaction_id: interaction_id.clone(),
        answer: just_settings::ApprovalAnswer::ApproveOnce,
    };
    let wrong_run_approval = AppCommand::AnswerWorkflowApproval {
        workspace_id: harness.workspace_id.clone(),
        run_id: RunId::from("run-wrong-approval"),
        interaction_id: interaction_id.clone(),
        answer: just_settings::ApprovalAnswer::ApproveOnce,
    };
    let invalid_id_approval = AppCommand::AnswerWorkflowApproval {
        workspace_id: harness.workspace_id.clone(),
        run_id: run_id.clone(),
        interaction_id: "missing-approval-interaction".to_owned(),
        answer: just_settings::ApprovalAnswer::ApproveOnce,
    };

    // 错误 run：必须报错、不消费审批答案、不改 Run 状态。
    harness.submit(wrong_run_approval);
    let error = harness.wait_for_error(T);
    assert!(error.contains("提交审批回答失败"), "error: {error}");
    let still_waiting = harness.refresh_workflow();
    assert!(still_waiting.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser));
    assert_eq!(still_waiting.pending_interactions.len(), 1, "错误 run 不得消费等待点");
    assert!(harness.sidecar_opt(&leader_conv).is_some_and(|sidecar| sidecar.get("approval").is_none()));

    // 无效 interaction_id：同样拒绝且不消费。
    harness.submit(invalid_id_approval);
    let error = harness.wait_for_error(T);
    assert!(error.contains("提交审批回答失败"), "error: {error}");
    let still_waiting = harness.refresh_workflow();
    assert!(still_waiting.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser));
    assert_eq!(still_waiting.pending_interactions.len(), 1);
    assert!(harness.sidecar_opt(&leader_conv).is_some_and(|sidecar| sidecar.get("approval").is_none()));

    // 合法重试：仍可消费并完成同一回合。
    harness.submit(valid_approval);
    let completed = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert!(
        completed
            .run
            .as_ref()
            .and_then(|run| run.final_answer.as_ref())
            .is_some_and(|value| value.text == "审批后完成")
    );
    assert_eq!(harness.sidecar(&leader_conv)["approval"]["confirmed"], json!(true));

    // 普通追问交互走同样校验：错误 run / 无效 id 不消费，合法后重试成功。
    harness.start_run("ASK_WAIT 请补充信息", None);
    let waiting = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser)
            && s.pending_interactions.len() == 1
    });
    let run_id = waiting.run.as_ref().expect("waiting run").run.id.clone();
    let interaction_id = waiting.pending_interactions[0].interaction_id.clone();
    let valid_interaction = AppCommand::AnswerWorkflowInteraction {
        workspace_id: harness.workspace_id.clone(),
        run_id: run_id.clone(),
        interaction_id: interaction_id.clone(),
        response: InteractionResponse::Value("重试后补充回答".to_owned()),
    };
    let wrong_run_interaction = AppCommand::AnswerWorkflowInteraction {
        workspace_id: harness.workspace_id.clone(),
        run_id: RunId::from("run-wrong-interaction"),
        interaction_id: interaction_id.clone(),
        response: InteractionResponse::Value("不应被消费".to_owned()),
    };
    let invalid_id_interaction = AppCommand::AnswerWorkflowInteraction {
        workspace_id: harness.workspace_id.clone(),
        run_id: run_id.clone(),
        interaction_id: "missing-interaction".to_owned(),
        response: InteractionResponse::Value("不应被消费".to_owned()),
    };
    harness.submit(wrong_run_interaction);
    let error = harness.wait_for_error(T);
    assert!(error.contains("提交交互回答失败"), "error: {error}");
    harness.submit(invalid_id_interaction);
    let error = harness.wait_for_error(T);
    assert!(error.contains("提交交互回答失败"), "error: {error}");
    let still_waiting = harness.refresh_workflow();
    assert!(still_waiting.run.as_ref().is_some_and(|run| run.run.status == RunStatus::WaitingForUser));
    assert_eq!(still_waiting.pending_interactions.len(), 1);
    assert!(harness.sidecar_opt(&leader_conv).is_some_and(|sidecar| sidecar.get("ask").is_none()));

    harness.submit(valid_interaction);
    let completed = harness.wait_workflow(Duration::from_secs(25), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Completed)
    });
    assert!(
        completed
            .run
            .as_ref()
            .and_then(|run| run.final_answer.as_ref())
            .is_some_and(|value| value.text == "已收到补充：重试后补充回答")
    );
    assert_eq!(harness.sidecar(&leader_conv)["ask"]["answer"], json!("重试后补充回答"));
    harness.close();
}
#[test]
fn stop_run_and_delete_conversation_release_child_processes() {
    let harness = Harness::new();
    let _model = harness.configure_fake_model();
    let conversation_id = harness.create_named_conversation("停止释放");
    let _snapshot = harness.refresh_workflow();
    harness.start_run("SLOW_WAIT 停止释放", None);
    harness.wait_prompt_count(&conversation_id, 1);
    let sidecar = harness.sidecar(&conversation_id);
    let pids: Vec<u64> =
        sidecar["pids"].as_array().expect("sidecar pids").iter().filter_map(|pid| pid.as_u64()).collect();
    assert!(!pids.is_empty());
    assert!(pids.iter().all(|pid| pid_alive(*pid)), "启动 Run 后 fake pi 子进程应在运行：{pids:?}");
    harness.submit(AppCommand::StopRun { workspace_id: harness.workspace_id.clone() });
    harness.wait_workflow(Duration::from_secs(20), |s| {
        s.run.as_ref().is_some_and(|run| run.run.status == RunStatus::Stopped)
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    while pids.iter().any(|pid| pid_alive(*pid)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(pids.iter().all(|pid| !pid_alive(*pid)), "停止 Run 后应释放参与 Agent 的 pi 子进程：{pids:?}");
    assert_eq!(harness.prompt_texts(&conversation_id).len(), 1, "停止后不得重发提示");

    // 单独验证关闭普通聊天会话时的子进程释放：删除会话会关闭其 pi 会话并终止进程。
    harness.close();
    let chat_harness = Harness::new();
    let _ = chat_harness.configure_fake_model();
    let chat_conversation = chat_harness.create_named_conversation("关闭会话释放");
    let _turn_id =
        chat_harness.orchestrator.send(&chat_conversation, "SLOW_WAIT 对话关闭").expect("send chat");
    let deadline = Instant::now() + Duration::from_secs(10);
    let chat_pid = loop {
        if let Some(sidecar) = chat_harness.sidecar_opt(&chat_conversation) {
            if let Some(pid) =
                sidecar["pids"].as_array().and_then(|pids| pids.last()).and_then(|pid| pid.as_u64())
            {
                break pid;
            }
        }
        assert!(Instant::now() < deadline, "等待普通聊天 pi 子进程启动超时");
        thread::sleep(Duration::from_millis(25));
    };
    assert!(pid_alive(chat_pid), "普通聊天 pi 子进程应在运行：{chat_pid}");
    chat_harness.submit(AppCommand::DeleteConversation { conversation_id: chat_conversation.clone() });
    chat_harness.wait_state(T, |state| {
        state.conversations.iter().all(|conversation| conversation.id != chat_conversation)
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    while pid_alive(chat_pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!pid_alive(chat_pid), "关闭/删除会话后应释放其 pi 子进程：{chat_pid}");
    chat_harness.close();
}

#[test]
fn startup_safe_defaults_are_persisted_in_database() {
    let harness = Harness::new();
    let _ = harness.select_workspace();
    let permission_setting = harness
        .store
        .get_app_setting_optional("settings.permissions.default")
        .expect("read permission setting")
        .expect("启动应落库默认权限");
    assert_eq!(
        serde_json::from_str::<PermissionPreset>(&permission_setting.value).expect("permission json"),
        PermissionPreset::FullAccess,
        "默认权限落库必须为 FullAccess"
    );
    let computer_setting = harness
        .store
        .get_app_setting_optional("just-app.computer-use")
        .expect("read computer-use setting")
        .expect("启动应落库电脑操作默认值");
    let computer: serde_json::Value = serde_json::from_str(&computer_setting.value).expect("computer json");
    assert_eq!(computer["state"]["enabled"], json!(false), "电脑操作默认关闭并落库");
    assert_eq!(computer["settings"]["allow_system_input"], json!(false), "系统输入默认关闭并落库");
    assert_eq!(computer["settings"]["live_preview"], json!(true));

    let conversation_id = harness.create_named_conversation("默认权限会话");
    let meta = harness.orchestrator.get_conversation(&conversation_id).expect("conversation meta");
    assert_eq!(meta.permission, PermissionPreset::FullAccess, "新会话权限默认 FullAccess 并持久化");
    assert!(!meta.computer_use, "新会话电脑操作默认关闭并持久化");
    harness.close();
}
