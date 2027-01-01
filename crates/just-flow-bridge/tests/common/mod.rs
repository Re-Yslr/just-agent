#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use just_catalog::{Catalog, McpServerDraft, McpTransport, StdioServerConfig};
use just_contracts::{ModelSpec, ProviderApi};
use just_flow_bridge::{FlowSessionBridge, FlowSessionDriver};
use just_flow_core::*;
use just_flow_engine::{Engine, EngineAction, StartRequest, SystemClock};
use just_pi::PiConfig;
use just_session::{PiSupervisor, SessionOrchestrator};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_store::SqliteStore;
use serde_json::Value;
use tempfile::TempDir;

pub fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("workflow")
        .join("fake-pi.mjs")
}

pub struct Harness {
    pub temp: TempDir,
    pub data_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub workspace_id: String,
    pub orchestrator: SessionOrchestrator,
    pub catalog: Catalog,
    pub bridge: FlowSessionBridge,
}

impl Harness {
    pub fn new() -> Self {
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
            .create_workspace(workspace_root.to_string_lossy().as_ref(), "工作流测试工作区", true)
            .expect("workspace");
        let catalog = Catalog::new(store, data_dir.join("skills"));
        let bridge = FlowSessionBridge::new(orchestrator.clone(), catalog.clone(), data_dir.join("bridge"))
            .expect("bridge")
            .with_timeouts(Duration::from_secs(25), Duration::from_secs(15));
        Self { temp, data_dir, workspace_root, workspace_id: workspace.id, orchestrator, catalog, bridge }
    }

    pub fn reopen(&self) -> (SessionOrchestrator, Catalog, FlowSessionBridge) {
        self.orchestrator.close_all().expect("close old orchestrator");
        let store = SqliteStore::open(self.data_dir.join("just-agent.sqlite")).expect("reopen store");
        let settings = SettingsService::new(store.clone());
        let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), self.data_dir.join("pi"));
        let orchestrator = SessionOrchestrator::new(store.clone(), settings, supervisor)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
        let catalog = Catalog::new(store, self.data_dir.join("skills"));
        let bridge =
            FlowSessionBridge::new(orchestrator.clone(), catalog.clone(), self.data_dir.join("bridge"))
                .expect("reopen bridge")
                .with_timeouts(Duration::from_secs(25), Duration::from_secs(15));
        (orchestrator, catalog, bridge)
    }

    pub fn new_engine(&self) -> Engine {
        Engine::new(Box::new(self.orchestrator.store().clone()), Box::new(SystemClock))
    }

    pub fn driver(&self) -> FlowSessionDriver {
        FlowSessionDriver::new(self.new_engine(), self.bridge.clone())
    }

    pub fn create_conversation(&self, title: &str) -> String {
        self.orchestrator
            .create_conversation(Some(&self.workspace_id), title)
            .expect("create conversation")
            .id
    }

    pub fn save_graph(&self, doc: &WorkflowDocument) -> u64 {
        let mut store = self.orchestrator.store().clone();
        store.save_graph(&self.workspace_id, 0, doc).expect("save graph")
    }

    pub fn configure_fake_model(&self) -> ModelSpec {
        let settings = self.orchestrator.settings();
        let provider = settings
            .create_provider(ProviderInput::new(
                "测试供应商",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            ))
            .expect("provider");
        let model = settings
            .create_model(&provider.id, ModelInput::new("测试模型", "fake-model", 128_000, 16_000))
            .expect("model");
        settings.set_global_default_model(Some(&model.id)).expect("default model");
        model
    }

    pub fn start(&self, run_id: &RunId, instruction: &str) -> StartRequest {
        StartRequest::new(run_id.clone(), self.workspace_id.clone(), instruction)
            .with_workspace_root(self.workspace_root.clone())
    }

    pub fn session_path(&self, conversation_id: &str) -> PathBuf {
        let meta = self.orchestrator.get_conversation(conversation_id).expect("conversation meta");
        PathBuf::from(meta.session_path.expect("session path"))
    }

    pub fn sidecar_opt(&self, conversation_id: &str) -> Option<Value> {
        let path = self.session_path(conversation_id);
        let text = fs::read_to_string(path.with_file_name(format!(
            "{}.fake.json",
            path.file_name().and_then(|name| name.to_str()).unwrap_or("session")
        )))
        .ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn sidecar(&self, conversation_id: &str) -> Value {
        self.sidecar_opt(conversation_id).unwrap_or_else(|| panic!("缺少 fake pi sidecar：{conversation_id}"))
    }

    pub fn argv_record(&self, conversation_id: &str) -> Value {
        let path = self.session_path(conversation_id);
        let argv_path = PathBuf::from(format!("{}.argv.json", path.display()));
        let text = fs::read_to_string(&argv_path)
            .unwrap_or_else(|error| panic!("读取 argv 记录失败（{}）：{error}", argv_path.display()));
        serde_json::from_str(&text).expect("argv json")
    }

    pub fn prompts(&self, conversation_id: &str) -> Vec<Value> {
        self.sidecar_opt(conversation_id)
            .and_then(|value| value.get("prompts").and_then(Value::as_array).cloned())
            .unwrap_or_default()
    }

    pub fn prompt_texts(&self, conversation_id: &str) -> Vec<String> {
        self.prompts(conversation_id)
            .iter()
            .map(|prompt| prompt.get("text").and_then(Value::as_str).unwrap_or("").to_owned())
            .collect()
    }

    pub fn tool_calls(&self, conversation_id: &str) -> Vec<Value> {
        self.sidecar_opt(conversation_id)
            .and_then(|value| value.get("toolCalls").and_then(Value::as_array).cloned())
            .unwrap_or_default()
    }

    pub fn argv(&self, conversation_id: &str) -> Vec<String> {
        self.sidecar_opt(conversation_id)
            .and_then(|value| value.get("argv").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect()
    }

    pub fn message_texts(&self, conversation_id: &str) -> Vec<String> {
        self.orchestrator
            .messages(conversation_id)
            .expect("messages")
            .into_iter()
            .map(|message| message.text)
            .collect()
    }

    pub fn add_skill(&self, body_marker: &str) -> String {
        let source = self.temp.path().join("source-skill.md");
        fs::write(
            &source,
            format!(
                "---\nname: workflow-helper\ndescription: 工作流桥接测试技能\n---\n# Workflow Helper\n技能正文 {body_marker}\n"
            ),
        )
        .expect("write skill source");
        let entry = self.catalog.add_skill_markdown(&source).expect("add skill");
        let snapshot = self.catalog.snapshot(Some(&self.workspace_id)).expect("catalog snapshot");
        let item = snapshot
            .items
            .iter()
            .find(|item| item.name == entry.name && item.kind == just_contracts::CapabilityKind::Skill)
            .expect("skill item");
        let id = item.id.clone();
        self.catalog.set_capability_enabled(&id, Some(&self.workspace_id), Some(true)).expect("enable skill");
        id
    }

    pub fn add_mcp(&self, env_var: &str) -> String {
        let mut env = BTreeMap::new();
        let variable = ["$", env_var].concat();
        env.insert("DOCS_TOKEN".to_owned(), variable);
        let draft = McpServerDraft {
            name: "workflow-docs".to_owned(),
            description: "工作流桥接测试 MCP".to_owned(),
            transport: McpTransport::Stdio(StdioServerConfig {
                command: "node".to_owned(),
                args: vec!["fake-mcp.mjs".to_owned()],
                env,
                cwd: None,
            }),
        };
        let record = self.catalog.add_mcp_server(Some(&self.workspace_id), draft).expect("add mcp");
        self.catalog
            .set_capability_enabled(&record.id, Some(&self.workspace_id), Some(true))
            .expect("enable mcp");
        record.id
    }

    pub fn wait_for_prompt(&self, conversation_id: &str, count: usize) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(8);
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
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn agent_node(id: &str, name: &str, conversation: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::agent(conversation))
}

pub fn dispatch_node(id: &str, name: &str, targets: &[&str]) -> FlowNode {
    FlowNode::new(id, name, NodeKind::dispatch(targets.iter().copied()))
}

pub fn merge_node(id: &str, name: &str) -> FlowNode {
    FlowNode::new(id, name, NodeKind::merge())
}

pub fn loader_node(id: &str, name: &str, config: LoaderConfig) -> FlowNode {
    FlowNode::new(id, name, NodeKind::loader(config))
}

pub fn link(id: &str, from_node: &str, from_port: &str, to_node: &str, to_port: &str) -> FlowEdge {
    FlowEdge::new(id, PortRef::new(from_node, from_port), PortRef::new(to_node, to_port))
}

pub fn leader_roles_graph(leader_conv: &str, role1_conv: &str, role2_conv: &str) -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![
        agent_node("leader", "首领", leader_conv),
        agent_node("role1", "研究员", role1_conv),
        agent_node("role2", "写作者", role2_conv),
        dispatch_node("dispatch", "分发", &["研究员", "写作者"]),
        merge_node("merge", "汇合"),
    ];
    doc.edges = vec![
        link("e1", "leader", "output", "dispatch", "input"),
        link("e2", "dispatch", "研究员", "role1", "input"),
        link("e3", "dispatch", "写作者", "role2", "input"),
        link("e4", "role1", "output", "merge", "input"),
        link("e5", "role2", "output", "merge", "input"),
        link("e6", "merge", "output", "leader", "input"),
    ];
    doc.set_leader("leader");
    doc
}

pub fn leader_roles_loader_graph(
    leader_conv: &str,
    role1_conv: &str,
    role2_conv: &str,
    skill_ref: &str,
    mcp_ref: &str,
) -> WorkflowDocument {
    let mut doc = leader_roles_graph(leader_conv, role1_conv, role2_conv);
    doc.nodes.push(loader_node("lp", "提示词", LoaderConfig::prompt("PROMPT_CTX_MARKER_123")));
    doc.nodes.push(loader_node("lf", "文件", LoaderConfig::file("notes.md")));
    doc.nodes.push(loader_node("ls", "技能", LoaderConfig::skill(skill_ref)));
    doc.nodes.push(loader_node("lm", "MCP", LoaderConfig::mcp(mcp_ref)));
    doc.edges.push(link("ctx1", "lp", "context", "leader", "context"));
    doc.edges.push(link("ctx2", "lf", "context", "leader", "context"));
    doc.edges.push(link("ctx3", "ls", "context", "leader", "context"));
    doc.edges.push(link("ctx4", "lm", "context", "leader", "context"));
    doc
}

pub fn leader_only_graph(leader_conv: &str) -> WorkflowDocument {
    let mut doc = WorkflowDocument::new();
    doc.nodes = vec![agent_node("leader", "首领", leader_conv)];
    doc.set_leader("leader");
    doc
}

pub fn leader_only_prompt_loader_graph(leader_conv: &str) -> WorkflowDocument {
    let mut doc = leader_only_graph(leader_conv);
    doc.nodes.push(loader_node("lp", "提示词", LoaderConfig::prompt("NO_DISPATCH_PROMPT")));
    doc.edges.push(link("ctx1", "lp", "context", "leader", "context"));
    doc
}

pub fn drain_agents(engine: &mut Engine, bridge: &mut FlowSessionBridge, run_id: &RunId) {
    loop {
        let action = engine.claim_next_action(run_id).expect("claim");
        let Some(action) = action else {
            break;
        };
        match action {
            EngineAction::Agent(request) => {
                let attempt_id = request.attempt_id.clone();
                let outcome = bridge
                    .execute_turn_with_dispatch(&request, &mut |call| engine.submit_dispatch_call(call));
                engine.deliver_agent_outcome(run_id, &attempt_id, outcome).expect("deliver agent");
            }
            other => panic!("drain_agents 只处理 Agent 动作，实际为 {other:?}"),
        }
    }
}

pub fn find_files_named(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, name: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, name, out);
            } else if path.file_name().and_then(|value| value.to_str()) == Some(name) {
                out.push(path);
            }
        }
    }
    walk(root, name, &mut out);
    out
}
