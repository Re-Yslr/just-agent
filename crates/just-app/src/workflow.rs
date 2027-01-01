//! Workflow runtime adapter owned by `just-app`.
//!
//! The adapter assembles the existing crates without changing their contracts:
//! `just-catalog` + `just-plugin-host` discover process-external workflow nodes, `just-flow-engine`
//! is the deterministic scheduler, `just-flow-bridge` executes agent/judge work on real sessions,
//! and this module keeps the non-`Send` engine on a dedicated background thread. The backend worker
//! remains responsive for pause/stop/cancel and UI commands while a long agent turn is running.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use just_catalog::Catalog;
use just_contracts::ServiceResult;
use just_flow_bridge::{FlowSessionBridge, FlowSessionDriver};
use just_flow_core::{NodeKind, NodeTypeRegistry, RunId};
use just_flow_engine::{Engine, RunProjection, StartRequest, SystemClock};
use just_plugin_host::{HostConfig, PluginHost, WorkflowNodeRegistry, WorkflowNodeRuntime, discover_plugins};
use just_session::{InteractionResponse, SessionOrchestrator};
use just_settings::ApprovalAnswer;
use just_store::SqliteStore;

const FLOW_TOOLS_ENV: &str = "JUST_AGENT_FLOW_TOOLS_EXTENSION";
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Commands sent to the single workflow runner thread.
#[derive(Debug)]
pub enum RunnerCommand {
    Start {
        workspace_id: String,
        instruction: String,
        max_rounds: Option<u32>,
        workspace_root: Option<PathBuf>,
    },
    Continue {
        run_id: RunId,
    },
    DeliverApproval {
        run_id: RunId,
        interaction_id: String,
        answer: ApprovalAnswer,
    },
    DeliverInteraction {
        run_id: RunId,
        interaction_id: String,
        response: InteractionResponse,
    },
    Shutdown,
}

/// Notices emitted by the runner thread back to the backend worker.
#[derive(Debug)]
pub enum RunnerNotice {
    /// Projection after a start/continue/delivery call finished driving to a safe point.
    Projection(Box<RunProjection>),
    /// Chinese error with enough context to refresh the affected workspace.
    Error { workspace_id: Option<String>, run_id: Option<RunId>, message: String },
}

/// Handle to the workflow runtime owned by the backend worker.
pub struct WorkflowRuntime {
    command_sender: Option<Sender<RunnerCommand>>,
    notices: Receiver<RunnerNotice>,
    bridge: Option<FlowSessionBridge>,
    node_types: NodeTypeRegistry,
    plugin_registry: WorkflowNodeRegistry,
    plugin_host: PluginHost,
    plugin_diagnostics: Vec<String>,
    init_error: Option<String>,
}

impl WorkflowRuntime {
    /// Discover plugins, attach catalog/bridge, and start the dedicated runner thread.
    pub fn spawn(orchestrator: SessionOrchestrator, data_dir: &Path, plugins_dir: &Path) -> Self {
        let catalog = Catalog::new(orchestrator.store().clone(), data_dir.join("skills"))
            .with_default_external_skill_roots();
        let plugin_catalog = discover_plugins(plugins_dir);
        let mut diagnostics: Vec<String> = plugin_catalog
            .diagnostics
            .iter()
            .map(|diagnostic| format!("{}：{}", diagnostic.path.display(), diagnostic.message))
            .collect();
        let mut plugin_registry = WorkflowNodeRegistry::new();
        for diagnostic in plugin_registry.register_catalog(&plugin_catalog) {
            diagnostics.push(format!("{}：{}", diagnostic.path.display(), diagnostic.message));
        }
        let plugin_host = PluginHost::new(HostConfig::default());
        if let Err(err) = plugin_host.add_plugins(plugin_catalog.plugins) {
            diagnostics.push(format!("加载插件失败：{err}"));
        }
        let mut node_types = NodeTypeRegistry::builtin();
        if let Err(err) = plugin_registry.register_into(&mut node_types) {
            diagnostics.push(format!("注册工作流节点失败：{}", err.message()));
        }

        let (bridge, mut init_error) = match build_bridge(orchestrator.clone(), catalog, data_dir) {
            Ok(bridge) => (Some(bridge), None),
            Err(err) => (None, Some(format!("工作流桥接初始化失败：{}", err.message()))),
        };
        let (command_sender, command_receiver) = mpsc::channel::<RunnerCommand>();
        let (notice_sender, notices) = mpsc::channel::<RunnerNotice>();
        if let Some(bridge_for_thread) = bridge.clone() {
            let node_types_for_thread = node_types.clone();
            let runtime = WorkflowNodeRuntime::new(plugin_host.clone(), plugin_registry.clone());
            let spawned = thread::Builder::new().name("just-app-workflow".to_owned()).spawn(move || {
                run_runner(
                    bridge_for_thread,
                    node_types_for_thread,
                    runtime,
                    command_receiver,
                    notice_sender,
                );
            });
            if let Err(err) = spawned {
                init_error = Some(format!("启动工作流执行线程失败：{err}"));
            }
        }
        Self {
            command_sender: Some(command_sender),
            notices,
            bridge,
            node_types,
            plugin_registry,
            plugin_host,
            plugin_diagnostics: diagnostics,
            init_error,
        }
    }

    /// Initialization error, if bridge or runner thread could not be created.
    pub fn init_error(&self) -> Option<&str> {
        self.init_error.as_deref()
    }

    /// Bridge handle used for cancellation and pending interaction queries.
    pub fn bridge(&self) -> Option<&FlowSessionBridge> {
        self.bridge.as_ref()
    }

    /// Node type registry (built-ins + discovered plugin nodes).
    pub fn node_types(&self) -> &NodeTypeRegistry {
        &self.node_types
    }

    /// Discovered plugin diagnostics shown honestly in the UI/acceptance report.
    pub fn plugin_diagnostics(&self) -> &[String] {
        &self.plugin_diagnostics
    }

    /// Registered third-party workflow node type ids.
    pub fn plugin_node_types(&self) -> Vec<String> {
        self.plugin_registry
            .list()
            .into_iter()
            .map(|definition| definition.descriptor.type_id.as_str().to_owned())
            .collect()
    }

    /// Non-blocking read of runner notices.
    pub fn try_recv_notice(&self) -> Option<RunnerNotice> {
        self.notices.try_recv().ok()
    }

    /// Queue a new run start on the runner thread.
    pub fn start(
        &self,
        workspace_id: String,
        instruction: String,
        max_rounds: Option<u32>,
        workspace_root: Option<PathBuf>,
    ) -> Result<(), String> {
        if let Some(err) = &self.init_error {
            return Err(err.clone());
        }
        self.send(RunnerCommand::Start { workspace_id, instruction, max_rounds, workspace_root })
    }

    /// Queue continue for a paused/interrupted run.
    pub fn continue_run(&self, run_id: RunId) -> Result<(), String> {
        if let Some(err) = &self.init_error {
            return Err(err.clone());
        }
        self.send(RunnerCommand::Continue { run_id })
    }

    /// Queue an approval answer for a waiting workflow agent.
    pub fn deliver_approval(
        &self,
        run_id: RunId,
        interaction_id: String,
        answer: ApprovalAnswer,
    ) -> Result<(), String> {
        if let Some(err) = &self.init_error {
            return Err(err.clone());
        }
        self.send(RunnerCommand::DeliverApproval { run_id, interaction_id, answer })
    }

    /// Queue a generic extension dialog answer for a waiting workflow agent.
    pub fn deliver_interaction(
        &self,
        run_id: RunId,
        interaction_id: String,
        response: InteractionResponse,
    ) -> Result<(), String> {
        if let Some(err) = &self.init_error {
            return Err(err.clone());
        }
        self.send(RunnerCommand::DeliverInteraction { run_id, interaction_id, response })
    }

    /// Ask the runner thread to stop accepting work and shut down plugins (non-blocking).
    pub fn shutdown(&self) {
        let _ = self.send(RunnerCommand::Shutdown);
        self.plugin_host.shutdown();
    }

    fn send(&self, command: RunnerCommand) -> Result<(), String> {
        let Some(sender) = &self.command_sender else {
            return Err("工作流执行线程不可用".to_owned());
        };
        sender.send(command).map_err(|_| "工作流执行线程已停止".to_owned())
    }
}

fn build_bridge(
    orchestrator: SessionOrchestrator,
    catalog: Catalog,
    data_dir: &Path,
) -> ServiceResult<FlowSessionBridge> {
    let bridge_dir = data_dir.join("bridge");
    let bridge = match resolve_flow_tools_extension() {
        Some(extension) => {
            FlowSessionBridge::with_tools_extension(orchestrator, catalog, bridge_dir, extension)?
        }
        None => FlowSessionBridge::new(orchestrator, catalog, bridge_dir)?,
    };
    Ok(bridge.with_timeouts(Duration::from_secs(120), Duration::from_secs(60)))
}

/// Resolve the installed/source-tree just-flow-tools extension without touching pi runtime files.
fn resolve_flow_tools_extension() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(FLOW_TOOLS_ENV) {
        return Some(PathBuf::from(path));
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(6) {
            candidates.push(ancestor.join("extensions").join("just-flow-tools").join("index.js"));
        }
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("extensions")
            .join("just-flow-tools")
            .join("index.js"),
    );
    candidates.into_iter().find(|path| path.is_file())
}

fn make_engine(bridge: &FlowSessionBridge, node_types: &NodeTypeRegistry) -> Engine {
    Engine::with_node_types(
        Box::new(bridge.orchestrator().store().clone()),
        Box::new(SystemClock),
        node_types.clone(),
    )
}

fn next_run_id() -> RunId {
    let millis =
        SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_millis()).unwrap_or_default();
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    RunId::from(format!("run-{millis}-{seq}"))
}

fn run_runner(
    bridge: FlowSessionBridge,
    node_types: NodeTypeRegistry,
    mut plugin_runtime: WorkflowNodeRuntime,
    commands: Receiver<RunnerCommand>,
    notices: Sender<RunnerNotice>,
) {
    while let Ok(command) = commands.recv() {
        match command {
            RunnerCommand::Shutdown => break,
            RunnerCommand::Start { workspace_id, instruction, max_rounds, workspace_root } => {
                let run_id = next_run_id();
                let mut engine = make_engine(&bridge, &node_types);
                let mut request = StartRequest::new(run_id.clone(), workspace_id.clone(), instruction);
                if let Some(max_rounds) = max_rounds {
                    request = request.with_max_rounds(max_rounds);
                }
                if let Some(root) = workspace_root {
                    request = request.with_workspace_root(root);
                }
                match engine.start(request) {
                    Ok(_) => {
                        let mut driver = FlowSessionDriver::new(engine, bridge.clone());
                        match driver.drive_with_plugin(&run_id, Some(&mut plugin_runtime)) {
                            Ok(projection) => {
                                let _ = notices.send(RunnerNotice::Projection(Box::new(projection)));
                            }
                            Err(err) => {
                                let _ = notices.send(RunnerNotice::Error {
                                    workspace_id: Some(workspace_id.clone()),
                                    run_id: Some(run_id.clone()),
                                    message: format!("工作流执行失败：{}", err.message()),
                                });
                            }
                        }
                    }
                    Err(err) => {
                        let _ = notices.send(RunnerNotice::Error {
                            workspace_id: Some(workspace_id.clone()),
                            run_id: None,
                            message: format!("无法启动工作流：{}", err.message()),
                        });
                    }
                }
            }
            RunnerCommand::Continue { run_id } => {
                let engine = make_engine(&bridge, &node_types);
                match continue_runner(engine, &bridge, &mut plugin_runtime, &run_id) {
                    Ok(projection) => {
                        let _ = notices.send(RunnerNotice::Projection(Box::new(projection)));
                    }
                    Err(err) => {
                        let _ = notices.send(runner_error(
                            &bridge,
                            &run_id,
                            format!("继续工作流失败：{}", err.message()),
                        ));
                    }
                }
            }
            RunnerCommand::DeliverApproval { run_id, interaction_id, answer } => {
                let engine = make_engine(&bridge, &node_types);
                let mut driver = FlowSessionDriver::new(engine, bridge.clone());
                let result = if bridge.pending_interaction_delivery(&interaction_id).is_some() {
                    // 桥接已经消费过回答但交回引擎失败：重发同一命令等价于重试待交付结果，
                    // 不再向 pi 发送任何内容；错误 run 由 driver 自身冲突校验拒绝。
                    driver.retry_interaction_delivery(&run_id, &interaction_id)
                } else {
                    driver.deliver_approval_answer(&run_id, &interaction_id, answer)
                };
                match result {
                    Ok(projection) => {
                        let _ = notices.send(RunnerNotice::Projection(Box::new(projection)));
                    }
                    Err(err) => {
                        let _ = notices.send(runner_error(
                            &bridge,
                            &run_id,
                            format!("提交审批回答失败：{}", err.message()),
                        ));
                    }
                }
            }
            RunnerCommand::DeliverInteraction { run_id, interaction_id, response } => {
                let engine = make_engine(&bridge, &node_types);
                let mut driver = FlowSessionDriver::new(engine, bridge.clone());
                let result = if bridge.pending_interaction_delivery(&interaction_id).is_some() {
                    driver.retry_interaction_delivery(&run_id, &interaction_id)
                } else {
                    driver.deliver_interaction_answer(&run_id, &interaction_id, response)
                };
                match result {
                    Ok(projection) => {
                        let _ = notices.send(RunnerNotice::Projection(Box::new(projection)));
                    }
                    Err(err) => {
                        let _ = notices.send(runner_error(
                            &bridge,
                            &run_id,
                            format!("提交交互回答失败：{}", err.message()),
                        ));
                    }
                }
            }
        }
    }
}

/// 普通（无插件节点）Run 的 Continue 一律走 JA-23 的 continue_and_drive，保留陈旧等待点识别与
/// 只对中断 Agent 发“继续”的一致语义；图中确有插件节点时保留 PluginRuntime 注入。
fn continue_runner(
    engine: Engine,
    bridge: &FlowSessionBridge,
    plugin_runtime: &mut WorkflowNodeRuntime,
    run_id: &RunId,
) -> ServiceResult<RunProjection> {
    let has_plugin_node = bridge.orchestrator().store().load_run(run_id).ok().flatten().is_some_and(|run| {
        run.snapshot.nodes.iter().any(|node| matches!(node.kind, NodeKind::Plugin { .. }))
    });
    let mut driver = FlowSessionDriver::new(engine, bridge.clone());
    if has_plugin_node {
        driver.engine_mut().continue_run(run_id)?;
        driver.drive_with_plugin(run_id, Some(plugin_runtime))
    } else {
        driver.continue_and_drive(run_id)
    }
}

fn runner_error(bridge: &FlowSessionBridge, run_id: &RunId, message: String) -> RunnerNotice {
    let workspace_id =
        bridge.orchestrator().store().load_run(run_id).ok().flatten().map(|run| run.workspace_id);
    RunnerNotice::Error { workspace_id, run_id: Some(run_id.clone()), message }
}

/// Shared store clone used by tests to simulate a restart while reusing the same SQLite file.
pub fn reopen_store(data_dir: &Path) -> ServiceResult<SqliteStore> {
    SqliteStore::open(data_dir.join("just-agent.sqlite"))
}
