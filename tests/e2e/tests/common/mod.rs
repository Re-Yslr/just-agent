#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use just_app::backend::{AppBackend, AppCommand, AppNotice, WorkbenchSnapshot, WorkflowSnapshot};
use just_catalog::{Catalog, McpServerDraft, McpTransport, StdioServerConfig};
use just_contracts::{ModelSpec, ProviderApi, ThinkingLevel};
use just_flow_core::*;
use just_flow_ui::WorkflowIntent;
use just_pi::PiConfig;
use just_session::{PiSupervisor, SessionOrchestrator};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_store::SqliteStore;
use serde_json::Value;
use tempfile::TempDir;

pub fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures").join("fake-pi-e2e.mjs")
}

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

pub struct Harness {
    pub temp: TempDir,
    pub data_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub workspace_id: String,
    pub store: SqliteStore,
    pub orchestrator: SessionOrchestrator,
    pub backend: AppBackend,
    pub plugins_dir: PathBuf,
}

impl Harness {
    pub fn new() -> Self {
        let plugins_dir = tempfile::tempdir().expect("plugins temp").keep();
        Self::with_plugins(plugins_dir)
    }

    pub fn with_text_stats_plugin() -> Self {
        let plugins_dir = tempfile::tempdir().expect("plugins temp").keep();
        let source = repo_root().join("examples").join("workflow-plugins").join("text-stats");
        copy_dir_all(&source, &plugins_dir.join("text-stats"));
        Self::with_plugins(plugins_dir)
    }

    fn with_plugins(plugins_dir: PathBuf) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        let workspace_root = temp.path().join("workspace");
        fs::create_dir_all(&data_dir).expect("data dir");
        fs::create_dir_all(&workspace_root).expect("workspace root");
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        let orchestrator = SessionOrchestrator::new(store.clone(), settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_root.to_string_lossy().as_ref(), "E2E 工作区", true)
            .expect("workspace");
        let backend = AppBackend::spawn(orchestrator.clone(), data_dir.clone(), plugins_dir.clone());
        let harness = Self {
            temp,
            data_dir,
            workspace_root,
            workspace_id: workspace.id,
            store,
            orchestrator,
            backend,
            plugins_dir,
        };
        harness.drain_initial();
        harness
    }

    fn drain_initial(&self) {
        // 初始 State 通知在后台线程加载；不强制等待，由 wait_state 消费。
    }

    pub fn configure_fake_model(&self) -> ModelSpec {
        let settings = self.orchestrator.settings();
        let provider = settings
            .create_provider(ProviderInput::new(
                "E2E 测试供应商",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .expect("provider");
        let model = settings
            .create_model(
                &provider.id,
                ModelInput::new("E2E 测试模型", "fake-model", 128_000, 16_000)
                    .with_reasoning_levels(ThinkingLevel::ALL.to_vec()),
            )
            .expect("model");
        settings.set_global_default_model(Some(&model.id)).expect("default model");
        model
    }

    pub fn catalog(&self) -> Catalog {
        Catalog::new(self.store.clone(), self.data_dir.join("skills"))
    }

    pub fn add_skill(&self, body_marker: &str) -> String {
        let catalog = self.catalog();
        let source = self.temp.path().join("source-skill.md");
        fs::write(
            &source,
            format!(
                "---\nname: workflow-helper\ndescription: E2E 工作流技能\n---\n# Workflow Helper\n技能正文 {body_marker}\n"
            ),
        )
        .expect("write skill source");
        let entry = catalog.add_skill_markdown(&source).expect("add skill");
        let snapshot = catalog.snapshot(Some(&self.workspace_id)).expect("catalog snapshot");
        let item = snapshot
            .items
            .iter()
            .find(|item| item.name == entry.name && item.kind == just_contracts::CapabilityKind::Skill)
            .expect("skill item");
        let id = item.id.clone();
        catalog.set_capability_enabled(&id, Some(&self.workspace_id), Some(true)).expect("enable skill");
        id
    }

    pub fn add_mcp(&self, env_var: &str) -> String {
        let catalog = self.catalog();
        let mut env = BTreeMap::new();
        env.insert("DOCS_TOKEN".to_owned(), ["$", env_var].concat());
        let draft = McpServerDraft {
            name: "workflow-docs".to_owned(),
            description: "E2E 工作流 MCP".to_owned(),
            transport: McpTransport::Stdio(StdioServerConfig {
                command: "node".to_owned(),
                args: vec!["fake-mcp.mjs".to_owned()],
                env,
                cwd: None,
            }),
        };
        let record = catalog.add_mcp_server(Some(&self.workspace_id), draft).expect("add mcp");
        catalog.set_capability_enabled(&record.id, Some(&self.workspace_id), Some(true)).expect("enable mcp");
        record.id
    }

    pub fn submit(&self, command: AppCommand) {
        self.backend.submit(command).expect("submit command");
    }

    pub fn wait_for<F>(&self, timeout: Duration, mut predicate: F) -> AppNotice
    where
        F: FnMut(&AppNotice) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待后台通知超时");
            let notice = self.backend.recv_notice_timeout(remaining).expect("后台通知");
            if predicate(&notice) {
                return notice;
            }
        }
    }

    pub fn wait_state<F>(&self, timeout: Duration, mut predicate: F) -> just_app::backend::AppStateSnapshot
    where
        F: FnMut(&just_app::backend::AppStateSnapshot) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待 State 通知超时");
            let notice = self.backend.recv_notice_timeout(remaining).expect("后台通知");
            if let AppNotice::State(snapshot) = notice {
                let snapshot = *snapshot;
                if predicate(&snapshot) {
                    return snapshot;
                }
            }
        }
    }

    pub fn wait_workflow<F>(&self, timeout: Duration, mut predicate: F) -> WorkflowSnapshot
    where
        F: FnMut(&WorkflowSnapshot) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待 WorkflowState 通知超时");
            let notice = self.backend.recv_notice_timeout(remaining).expect("后台通知");
            if let AppNotice::WorkflowState(snapshot) = notice {
                let snapshot = *snapshot;
                if predicate(&snapshot) {
                    return snapshot;
                }
            }
        }
    }

    pub fn wait_for_error(&self, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待 WorkflowError 通知超时");
            let notice = self.backend.recv_notice_timeout(remaining).expect("后台通知");
            if let AppNotice::WorkflowError { message } = notice {
                return message;
            }
        }
    }

    pub fn create_named_conversation(&self, title: &str) -> String {
        let before = self.orchestrator.list_conversations(Some(&self.workspace_id)).expect("conversations");
        let before_ids: Vec<String> = before.iter().map(|conversation| conversation.id.clone()).collect();
        self.submit(AppCommand::CreateConversation {
            workspace_id: self.workspace_id.clone(),
            preset_id: None,
        });
        let snapshot = self.wait_state(Duration::from_secs(10), |snapshot| {
            snapshot.conversations.iter().any(|conversation| !before_ids.contains(&conversation.id))
        });
        let created = snapshot
            .conversations
            .iter()
            .find(|conversation| !before_ids.contains(&conversation.id))
            .expect("new conversation");
        let id = created.id.clone();
        self.submit(AppCommand::RenameConversation { conversation_id: id.clone(), title: title.to_owned() });
        self.wait_state(Duration::from_secs(10), |snapshot| {
            snapshot
                .conversations
                .iter()
                .any(|conversation| conversation.id == id && conversation.title == title)
        });
        self.wait_workflow(Duration::from_secs(10), |snapshot| snapshot.workspace_id == self.workspace_id);
        id
    }

    pub fn workflow_snapshot_now(&self) -> WorkflowSnapshot {
        // 返回下一次后台发布的当前工作区快照（通常是 Refresh/操作后的 WorkflowState）。
        self.wait_workflow(Duration::from_secs(10), |_| true)
    }

    pub fn select_workspace(&self) -> WorkflowSnapshot {
        self.submit(AppCommand::SelectWorkspace { workspace_id: Some(self.workspace_id.clone()) });
        self.wait_state(Duration::from_secs(10), |snapshot| {
            snapshot.selected_workspace_id.as_deref() == Some(self.workspace_id.as_str())
        });
        self.wait_workflow(Duration::from_secs(10), |snapshot| snapshot.workspace_id == self.workspace_id)
    }

    pub fn refresh_workflow(&self) -> WorkflowSnapshot {
        self.submit(AppCommand::Refresh);
        self.wait_workflow(Duration::from_secs(10), |snapshot| snapshot.workspace_id == self.workspace_id)
    }

    pub fn apply_intent_and_wait<F>(&self, intent: WorkflowIntent, wait_for: F) -> WorkflowSnapshot
    where
        F: FnMut(&WorkflowSnapshot) -> bool,
    {
        self.submit(AppCommand::WorkflowIntent(intent));
        self.wait_workflow(Duration::from_secs(10), wait_for)
    }

    pub fn start_run(&self, instruction: &str, max_rounds: Option<u32>) {
        self.submit(AppCommand::StartRun {
            workspace_id: self.workspace_id.clone(),
            instruction: instruction.to_owned(),
            max_rounds,
        });
    }

    pub fn session_path(&self, conversation_id: &str) -> PathBuf {
        let meta = self.orchestrator.get_conversation(conversation_id).expect("conversation meta");
        PathBuf::from(meta.session_path.expect("session path"))
    }

    pub fn sidecar_opt(&self, conversation_id: &str) -> Option<Value> {
        let path = self.session_path(conversation_id);
        let sidecar_path = path.with_file_name(format!(
            "{}.fake.json",
            path.file_name().and_then(|name| name.to_str()).unwrap_or("session")
        ));
        let text = fs::read_to_string(sidecar_path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn sidecar(&self, conversation_id: &str) -> Value {
        self.sidecar_opt(conversation_id).unwrap_or_else(|| panic!("缺少 fake pi sidecar：{conversation_id}"))
    }

    pub fn prompt_texts(&self, conversation_id: &str) -> Vec<String> {
        self.sidecar_opt(conversation_id)
            .unwrap_or_default()
            .get("prompts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|prompt| prompt.get("text").and_then(Value::as_str).unwrap_or("").to_owned())
            .collect()
    }

    pub fn prompts(&self, conversation_id: &str) -> Vec<Value> {
        self.sidecar_opt(conversation_id)
            .unwrap_or_default()
            .get("prompts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn messages(&self, conversation_id: &str) -> Vec<String> {
        self.orchestrator
            .messages(conversation_id)
            .expect("messages")
            .into_iter()
            .map(|message| message.text)
            .collect()
    }

    pub fn wait_prompt_count(&self, conversation_id: &str, count: usize) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let prompts = self.prompts(conversation_id);
            if prompts.len() >= count {
                return prompts;
            }
            assert!(
                Instant::now() < deadline,
                "等待 {conversation_id} 第 {count} 条提示超时（当前 {} 条）",
                prompts.len()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// 关闭当前 backend/orchestrator，并基于同一数据目录重建，模拟重启恢复。
    pub fn reopen(self) -> Self {
        let Harness {
            temp,
            data_dir,
            workspace_root,
            workspace_id,
            store: _,
            orchestrator,
            backend,
            plugins_dir,
        } = self;
        backend.shutdown_nonblocking();
        let _ = orchestrator.close_all();
        // 给后台 worker 一点时间处理 Shutdown 并停止 bridge/插件线程，避免与旧连接竞争。
        std::thread::sleep(Duration::from_millis(250));
        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("reopen store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
        let orchestrator = SessionOrchestrator::new(store.clone(), settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
        let backend = AppBackend::spawn(orchestrator.clone(), data_dir.clone(), plugins_dir.clone());
        Self { temp, data_dir, workspace_root, workspace_id, store, orchestrator, backend, plugins_dir }
    }

    pub fn load_workbench(&self, conversation_id: Option<&str>) -> WorkbenchSnapshot {
        self.submit(AppCommand::LoadWorkbench { conversation_id: conversation_id.map(str::to_owned) });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "等待 WorkbenchState 通知超时");
            let notice = self.backend.recv_notice_timeout(remaining).expect("后台通知");
            if let AppNotice::WorkbenchState(snapshot) = notice {
                let snapshot = *snapshot;
                if snapshot.conversation_id.as_deref() == conversation_id {
                    return snapshot;
                }
            }
        }
    }

    pub fn close(self) {
        self.backend.shutdown_nonblocking();
        let _ = self.orchestrator.close_all();
    }
}

pub fn copy_dir_all(source: &Path, target: &Path) {
    fs::create_dir_all(target).expect("create plugin target");
    for entry in fs::read_dir(source).expect("read plugin source") {
        let entry = entry.expect("plugin entry");
        let path = entry.path();
        let destination = target.join(entry.file_name());
        if path.is_dir() {
            copy_dir_all(&path, &destination);
        } else {
            fs::copy(&path, &destination).expect("copy plugin file");
        }
    }
}

pub fn node_for_conversation(snapshot: &WorkflowSnapshot, conversation_id: &str) -> NodeId {
    snapshot
        .document
        .nodes
        .iter()
        .find(|node| matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound.as_str() == conversation_id))
        .map(|node| node.id.clone())
        .expect("agent node for conversation")
}

pub fn node_by_name(snapshot: &WorkflowSnapshot, name: &str) -> NodeId {
    snapshot
        .document
        .nodes
        .iter()
        .find(|node| node.name == name)
        .map(|node| node.id.clone())
        .unwrap_or_else(|| panic!("node by name {name}"))
}

pub fn link(from: &NodeId, from_port: &str, to: &NodeId, to_port: &str) -> WorkflowIntent {
    WorkflowIntent::ConnectEdge {
        from: PortRef::new(from.clone(), from_port),
        to: PortRef::new(to.clone(), to_port),
    }
}

pub fn node_status(snapshot: &WorkflowSnapshot, node_id: &NodeId) -> Option<NodeRunStatus> {
    snapshot
        .run
        .as_ref()
        .and_then(|run| run.nodes.iter().find(|state| &state.node_id == node_id))
        .map(|state| state.status)
}
