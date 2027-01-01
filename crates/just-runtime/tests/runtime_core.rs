use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use just_contracts::PermissionPreset;
use just_hooks::{
    HookCommandRequest, HookCommandResult, HookCommandRunner, HookEvent, HookInvocation, HookRunStatus,
    HookTermination, HookTrustStatus,
};
use just_platform_win::PwshService;
use just_runtime::{
    expand_skill_commands, CatalogPort, HookRuntime, HookSinkEvent, HookWorkspace, KeyValueStore,
    MemoryKeyValueStore, NotificationQueue, RecordingHookEventSink, RuntimeConfig,
    RuntimeConversationContext, RuntimeHost, RuntimeHostConfig, RuntimeMcpBinding, RuntimeNotification,
    RuntimeServer, RuntimeSessionPort, RuntimeSkillBinding, RuntimeToolContext, RuntimeToolError,
    RuntimeToolHandler, TsExtensionManager, TsWorkspace, HOOK_RUN_LOG_LIMIT,
};
use just_session::{PermissionHookDecision, PermissionRequestContext, SessionRuntimeProvider};
use serde_json::{json, Value};

fn runtime_extension_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("extensions")
        .join("just-runtime")
        .join("index.js")
}

struct ScriptedRunner {
    calls: Mutex<Vec<String>>,
}

impl ScriptedRunner {
    fn new() -> Self {
        Self { calls: Mutex::new(Vec::new()) }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl HookCommandRunner for ScriptedRunner {
    fn run(&self, request: &HookCommandRequest) -> Result<HookCommandResult, String> {
        self.calls.lock().unwrap().push(request.command.clone());
        let exit = |code, stdout: &str, stderr: &str| {
            Ok(HookCommandResult {
                termination: HookTermination::Exited,
                exit_code: Some(code),
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            })
        };
        let command = request.command.as_str();
        if command.contains("BLOCK") {
            exit(2, "", "blocked by test")
        } else if command.contains("FAIL") {
            exit(1, "", "boom")
        } else if command.contains("TIMEOUT") {
            Ok(HookCommandResult {
                termination: HookTermination::TimedOut,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            })
        } else if command.contains("CANCEL") {
            for _ in 0..100 {
                if request.cancellation.is_cancelled() {
                    return Ok(HookCommandResult {
                        termination: HookTermination::Cancelled,
                        exit_code: None,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                thread::sleep(Duration::from_millis(10));
            }
            exit(0, "{}", "")
        } else if command.contains("ASYNC_CTX") {
            thread::sleep(Duration::from_millis(60));
            exit(0, r#"{"hookSpecificOutput":{"additionalContext":"async context"}}"#, "")
        } else if command.contains("SLOW") {
            thread::sleep(Duration::from_millis(100));
            exit(0, "{}", "")
        } else if command.contains("UPDATED") {
            exit(
                0,
                r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":{"command":"safe"}}}"#,
                "",
            )
        } else if command.contains("ALLOW") {
            exit(
                0,
                r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#,
                "",
            )
        } else if command.contains("DENY") {
            exit(
                0,
                r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"deny","message":"no by hook"}}}"#,
                "",
            )
        } else if command.contains("SUBAGENT_CTX") {
            exit(0, r#"{"hookSpecificOutput":{"additionalContext":"sub context"}}"#, "")
        } else if command.contains("CONTINUE_FALSE") {
            exit(0, r#"{"continue":false,"stopReason":"halt now"}"#, "")
        } else if command.contains("CONTINUE_TRUE") {
            exit(0, r#"{"continue":true}"#, "")
        } else {
            exit(0, "{}", "")
        }
    }
}

struct FakeSession {
    conversations: Mutex<HashSet<String>>,
    workspace: Mutex<Option<(PathBuf, bool)>>,
    workspace_id: Mutex<Option<String>>,
    transcript: Mutex<String>,
    cwd: Mutex<String>,
    model: Mutex<Option<String>>,
    permission_mode: Mutex<String>,
    events: Mutex<Vec<String>>,
}

impl FakeSession {
    fn new(workspace_root: &Path, trusted: bool) -> Self {
        let mut conversations = HashSet::new();
        conversations.insert("conv1".to_owned());
        Self {
            conversations: Mutex::new(conversations),
            workspace: Mutex::new(Some((workspace_root.to_path_buf(), trusted))),
            workspace_id: Mutex::new(Some("ws1".to_owned())),
            transcript: Mutex::new("C:/tmp/transcript.jsonl".to_owned()),
            cwd: Mutex::new(workspace_root.to_string_lossy().into_owned()),
            model: Mutex::new(Some("test-model".to_owned())),
            permission_mode: Mutex::new("acceptEdits".to_owned()),
            events: Mutex::new(Vec::new()),
        }
    }
}

impl RuntimeSessionPort for FakeSession {
    fn conversation_exists(&self, conversation_id: &str) -> bool {
        self.conversations.lock().unwrap().contains(conversation_id)
    }

    fn workspace_id(&self, _: &str) -> Option<String> {
        self.workspace_id.lock().unwrap().clone()
    }

    fn workspace_info(&self, _: &str) -> Option<(PathBuf, bool)> {
        self.workspace.lock().unwrap().clone()
    }

    fn transcript_path(&self, _: &str) -> String {
        self.transcript.lock().unwrap().clone()
    }

    fn cwd(&self, _: &str) -> String {
        self.cwd.lock().unwrap().clone()
    }

    fn model(&self, _: &str) -> Option<String> {
        self.model.lock().unwrap().clone()
    }

    fn permission_mode(&self, _: &str) -> String {
        self.permission_mode.lock().unwrap().clone()
    }

    fn emit_event(&self, _: &str, kind: just_session::SessionEventKind) {
        self.events.lock().unwrap().push(format!("{kind:?}"));
    }

    fn current_turn_id(&self, _: &str) -> Option<String> {
        Some("turn-1".to_owned())
    }
}

struct FakeCatalog {
    skills: Mutex<Vec<RuntimeSkillBinding>>,
    mcp: Mutex<Vec<RuntimeMcpBinding>>,
}

impl FakeCatalog {
    fn new() -> Self {
        Self { skills: Mutex::new(Vec::new()), mcp: Mutex::new(Vec::new()) }
    }
}

impl CatalogPort for FakeCatalog {
    fn runtime_skill_bindings(&self, _: Option<&str>) -> Result<Vec<RuntimeSkillBinding>, String> {
        Ok(self.skills.lock().unwrap().clone())
    }

    fn runtime_mcp_servers(&self, _: Option<&str>) -> Result<Vec<RuntimeMcpBinding>, String> {
        Ok(self.mcp.lock().unwrap().clone())
    }
}

struct EchoTool;

impl RuntimeToolHandler for EchoTool {
    fn handle(&self, context: &RuntimeToolContext, params: &Value) -> Result<Value, RuntimeToolError> {
        Ok(json!({
            "echo": context.conversation_id,
            "tool_call_id": context.tool_call_id,
            "params": params,
            "stopped": context.stop.load(Ordering::SeqCst),
        }))
    }
}

struct HostFixture {
    _temp: tempfile::TempDir,
    host: Arc<RuntimeHost>,
    sink: Arc<RecordingHookEventSink>,
    notifications: Arc<NotificationQueue>,
    store: Arc<MemoryKeyValueStore>,
    runner: Arc<ScriptedRunner>,
    catalog: Arc<FakeCatalog>,
    workspace: PathBuf,
    user_agent_dir: PathBuf,
}

fn host_fixture(hooks_json: Option<&str>) -> HostFixture {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    let plugins_dir = temp.path().join("plugins");
    let user_agent_dir = temp.path().join("user-agent");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::create_dir_all(&user_agent_dir).unwrap();
    if let Some(hooks) = hooks_json {
        std::fs::write(data_dir.join("hooks.json"), hooks).unwrap();
    }
    let store = Arc::new(MemoryKeyValueStore::new());
    let sink = Arc::new(RecordingHookEventSink::new());
    let notifications = Arc::new(NotificationQueue::new());
    let runner = Arc::new(ScriptedRunner::new());
    let hooks = Arc::new(HookRuntime::new(
        runner.clone(),
        store.clone(),
        &data_dir,
        sink.clone(),
        notifications.clone(),
    ));
    let ts_extensions =
        Arc::new(TsExtensionManager::new(store.clone(), &plugins_dir).with_user_agent_dir(&user_agent_dir));
    let session = Arc::new(FakeSession::new(&workspace, true));
    let catalog = Arc::new(FakeCatalog::new());
    let config = RuntimeHostConfig::new(&data_dir, runtime_extension_path()).with_plugins_dir(&plugins_dir);
    let host = Arc::new(RuntimeHost::new(
        config,
        session.clone(),
        catalog.clone(),
        store.clone(),
        hooks,
        ts_extensions,
        notifications.clone(),
    ));
    host.set_bridge_endpoint("http://127.0.0.1:12345", "test-token");
    HostFixture { _temp: temp, host, sink, notifications, store, runner, catalog, workspace, user_agent_dir }
}

fn trust_all(fixture: &HostFixture) {
    let workspace = HookWorkspace { root: fixture.workspace.clone(), trusted: true };
    fixture.host.hooks().trust_all(Some(&workspace)).expect("trust all");
}

#[test]
fn hook_runtime_trust_catalog_dispatch_and_modification() {
    let hooks = r#"{
      "hooks": {
        "PreToolUse": [
          { "matcher": "powershell|write", "hooks": [
            { "type": "command", "command": "BLOCK", "statusMessage": "阻止命令" },
            { "type": "command", "command": "UPDATED", "statusMessage": "改写输入" }
          ] }
        ]
      }
    }"#;
    let fixture = host_fixture(Some(hooks));
    let workspace = HookWorkspace { root: fixture.workspace.clone(), trusted: true };
    let catalog = fixture.host.hooks().catalog(Some(&workspace));
    assert_eq!(catalog.installed, 2);
    assert_eq!(catalog.active, 0);
    assert_eq!(catalog.pending_review, 2);
    assert_eq!(catalog.entries[0].status, HookTrustStatus::New);
    assert_eq!(catalog.entries[0].title, "阻止命令");
    assert!(catalog.entries[0].key.contains(":pre_tool_use:0:0"));

    let mut invocation =
        HookInvocation::new(HookEvent::PreToolUse, "conv1", "t.jsonl", fixture.workspace.to_string_lossy());
    invocation.extra.insert("tool_name".to_owned(), json!("powershell"));
    invocation.extra.insert("tool_input".to_owned(), json!({"command":"ls"}));
    // Untrusted hooks never run.
    let decision = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    assert_eq!(decision.block, None);
    assert!(fixture.runner.calls().is_empty());

    let first_key = catalog.entries[0].key.clone();
    fixture.host.hooks().trust_hook(&first_key, Some(&workspace)).expect("trust first");
    let catalog = fixture.host.hooks().catalog(Some(&workspace));
    assert_eq!(catalog.pending_review, 1);
    assert_eq!(catalog.active, 1);
    assert!(catalog.entries[0].runnable);
    assert!(!catalog.entries[1].runnable);
    // Trusted but second untrusted: block runs.
    let decision = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    assert_eq!(decision.block, Some(true));
    assert_eq!(decision.reason.as_deref(), Some("blocked by test"));
    // Trust all; both run, block still wins, updated input present.
    trust_all(&fixture);
    let decision = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    assert_eq!(decision.block, Some(true));
    assert_eq!(decision.updated_input.unwrap()["command"], "safe");
    let events = fixture.sink.events();
    let started = events.iter().filter(|event| matches!(event, HookSinkEvent::Started { .. })).count();
    let completed = events.iter().filter(|event| matches!(event, HookSinkEvent::Completed { .. })).count();
    assert!(started >= 2 && completed >= 2);
    // Every handler run is recorded in the per-conversation log; export is valid JSON.
    let log = fixture.host.hooks().run_log("conv1");
    assert!(log.len() >= 2);
    assert_eq!(log[0].event, "PreToolUse");
    assert_eq!(log[0].mode, "sync");
    assert_eq!(log[0].scope, "global");
    assert!(log[0].source.ends_with("hooks.json"));
    assert!(log[0].handler_key.starts_with("file:"));
    assert!(log.iter().any(|entry| entry.outcome == "blocked"));
    assert!(log.iter().any(|entry| entry.outcome == "completed"));
    let exported = fixture.host.hooks().export_run_log_json("conv1").expect("export log");
    let parsed: Value = serde_json::from_str(&exported).expect("log json");
    assert!(parsed.as_array().is_some_and(|items| items.len() >= 2));
    for _ in 0..130 {
        let _ = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    }
    assert_eq!(fixture.host.hooks().run_log("conv1").len(), HOOK_RUN_LOG_LIMIT);
    // Stored state lives under hooks.state.<key>.
    assert!(fixture.store.snapshot().keys().any(|key| key.starts_with("hooks.state.file:")));

    // Disable a trusted hook; pending hooks cannot be toggled.
    fixture.host.hooks().set_hook_enabled(&first_key, false, Some(&workspace)).expect("disable");
    let decision = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    assert_eq!(decision.block, None);
    assert_eq!(decision.updated_input.unwrap()["command"], "safe");

    // Modify the definition on disk -> modified, not runnable, skipped.
    let modified = hooks.replace(r#""command": "BLOCK""#, r#""command": "BLOCK v2""#);
    std::fs::write(fixture.host.hooks().data_dir().join("hooks.json"), modified).unwrap();
    let catalog = fixture.host.hooks().catalog(Some(&workspace));
    assert_eq!(catalog.entries[0].status, HookTrustStatus::Modified);
    assert_eq!(catalog.pending_review, 1);
    assert!(!catalog.entries[0].runnable);
    assert!(fixture.host.hooks().set_hook_enabled(&first_key, true, Some(&workspace)).is_err());
}

#[test]
fn hook_runtime_onfailure_async_notifications_and_cancellation() {
    let hooks = r#"{
      "hooks": {
        "PreToolUse": [
          { "hooks": [ { "type": "command", "command": "FAIL", "onFailure": "block" } ] }
        ],
        "SessionStart": [
          { "hooks": [
            { "type": "command", "command": "ASYNC_CTX", "async": true },
            { "type": "command", "command": "TIMEOUT", "async": false }
          ] }
        ],
        "SessionEnd": [
          { "hooks": [ { "type": "command", "command": "CANCEL", "async": true } ] }
        ]
      }
    }"#;
    let fixture = host_fixture(Some(hooks));
    let workspace = HookWorkspace { root: fixture.workspace.clone(), trusted: true };
    trust_all(&fixture);

    let mut invocation = HookInvocation::new(HookEvent::PreToolUse, "conv1", "t", "C:/work");
    invocation.extra.insert("tool_name".to_owned(), json!("write"));
    let decision = fixture.host.hooks().dispatch(HookEvent::PreToolUse, &invocation, Some(&workspace));
    assert_eq!(decision.block, Some(true));
    assert!(decision.reason.unwrap().contains("onFailure=block"));

    let start = HookInvocation::new(HookEvent::SessionStart, "conv1", "t", "C:/work");
    let started = Instant::now();
    let decision = fixture.host.hooks().dispatch(HookEvent::SessionStart, &start, Some(&workspace));
    // Async handler returns immediately; timeout handler fails open (no block).
    assert!(started.elapsed() < Duration::from_millis(200));
    assert_eq!(decision.block, None);
    assert!(fixture.sink.events().iter().any(|event| matches!(
        event,
        HookSinkEvent::Notice { kind, text, .. } if kind == "error" && text.contains("超时")
    )));

    // Async additionalContext goes to /runtime/poll queue and is visible in sink.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut found = false;
    while Instant::now() < deadline {
        let notifications = fixture.notifications.take("conv1");
        if notifications.iter().any(|item| {
            item.kind == "hook_context"
                && item.text.as_deref().is_some_and(|text| text.contains("async context"))
        }) {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(found, "async hook context notification missing");
    assert!(fixture
        .sink
        .events()
        .iter()
        .any(|event| matches!(event, HookSinkEvent::Completed { status: HookRunStatus::Completed, .. })));

    // Cancellation: async SessionEnd handler is cancelled and becomes stopped.
    let end = HookInvocation::new(HookEvent::SessionEnd, "conv1", "t", "C:/work");
    fixture.host.hooks().dispatch(HookEvent::SessionEnd, &end, Some(&workspace));
    fixture.host.hooks().cancel_session("conv1");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && fixture.host.hooks().active_runs() > 0 {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fixture.host.hooks().active_runs(), 0);
    assert!(fixture
        .sink
        .events()
        .iter()
        .any(|event| matches!(event, HookSinkEvent::Completed { status: HookRunStatus::Stopped, .. })));
}

#[test]
fn hook_runtime_subagent_start_and_stop_methods() {
    let hooks = r#"{
      "hooks": {
        "SubagentStart": [
          { "matcher": "subagent", "hooks": [ { "type": "command", "command": "SUBAGENT_CTX" } ] }
        ],
        "SubagentStop": [
          { "matcher": "subagent", "hooks": [ { "type": "command", "command": "BLOCK" } ] }
        ]
      }
    }"#;
    let fixture = host_fixture(Some(hooks));
    trust_all(&fixture);
    let context = just_runtime::SubagentHookContext {
        parent_session_id: "parent".to_owned(),
        parent_transcript_path: "parent.jsonl".to_owned(),
        agent_id: "child".to_owned(),
        agent_transcript_path: "child.jsonl".to_owned(),
        cwd: fixture.workspace.to_string_lossy().into_owned(),
        model: Some("m".to_owned()),
        permission_mode: Some("acceptEdits".to_owned()),
        workspace: Some(HookWorkspace { root: fixture.workspace.clone(), trusted: true }),
        stop_hook_active: false,
        last_assistant_message: Some("done".to_owned()),
    };
    let start = fixture.host.hooks().subagent_start(&context);
    assert_eq!(start.additional_context.as_deref(), Some("sub context"));
    let stop = fixture.host.hooks().subagent_stop(&context);
    assert_eq!(stop.block, Some(true));
    assert_eq!(stop.reason.as_deref(), Some("blocked by test"));
}

#[test]
fn host_config_tool_routing_context_and_skill_expansion() {
    let fixture = host_fixture(None);
    let skill_path = fixture._temp.path().join("demo-skill.md");
    std::fs::write(&skill_path, "SKILL BODY\nline 2\n").unwrap();
    fixture.catalog.skills.lock().unwrap().push(RuntimeSkillBinding {
        name: "demo".to_owned(),
        description: "演示技能".to_owned(),
        entry_path: skill_path.clone(),
        model_invocable: true,
        user_invocable: true,
    });
    fixture.catalog.mcp.lock().unwrap().push(RuntimeMcpBinding {
        name: "docs".to_owned(),
        config: json!({"command":"node","args":["server.js"]}),
    });
    fixture.host.push_pending_context("conv1", "隐藏上下文");
    let config = fixture.host.runtime_config("conv1", false).expect("config");
    assert_eq!(config.depth, 0);
    assert_eq!(config.max_depth, 1);
    assert!(config.enabled);
    assert!(config.tools.subagent && config.tools.timeline && config.tools.list_agents);
    assert_eq!(config.pending_context, vec!["隐藏上下文".to_owned()]);
    assert_eq!(config.mcp_servers[0].name, "docs");
    assert_eq!(config.skill_commands[0].name, "demo");
    assert!(config.guidance.timeline_planning.is_some());
    assert!(config.guidance.subagent.is_some());
    // Consume pending context.
    let config = fixture.host.runtime_config("conv1", true).expect("config");
    assert_eq!(config.pending_context, vec!["隐藏上下文".to_owned()]);
    assert!(fixture.host.runtime_config("conv1", false).unwrap().pending_context.is_empty());

    // Subagent context hides timeline and subagent tools at depth limit.
    fixture.host.set_conversation_context(
        "conv1",
        RuntimeConversationContext { depth: 1, is_subagent: true, ..RuntimeConversationContext::default() },
    );
    let config = fixture.host.runtime_config("conv1", false).expect("config");
    assert!(!config.tools.subagent);
    assert!(!config.tools.list_agents);
    assert!(!config.tools.timeline);
    assert!(config.guidance.timeline_planning.is_none());
    // Restore root.
    fixture.host.set_conversation_context("conv1", RuntimeConversationContext::default());

    // UserPromptSubmit: host-side DSH skill expansion at line start/after whitespace, dedup, unknown unchanged.
    let prompt = "/demo 前 /demo /unknown\n/demo end";
    let decision =
        fixture.host.handle_event("conv1", "UserPromptSubmit", &json!({"prompt": prompt}), None).unwrap();
    assert_eq!(decision.action.as_deref(), Some("transform"));
    let expanded = decision.text.unwrap();
    assert_eq!(expanded.matches("<skill_content name=\"demo\">").count(), 1);
    assert!(expanded.contains("SKILL BODY"));
    assert!(expanded.contains("/unknown"));
    assert!(expanded.contains("前"));
    assert!(expanded.contains("end"));
    // Unknown/empty skills leave text unchanged -> continue.
    let decision = fixture
        .host
        .handle_event("conv1", "UserPromptSubmit", &json!({"prompt": "/nope hello"}), None)
        .unwrap();
    assert_eq!(decision.action.as_deref(), Some("continue"));
    // Unknown event is invalid input.
    assert!(fixture.host.handle_event("conv1", "Nope", &json!({}), None).is_err());

    // Tool routing to stub; hidden timeline rejected in subagent context.
    fixture.host.register_tool("test_echo", Arc::new(EchoTool));
    fixture.host.register_tool("timeline_tree", Arc::new(EchoTool));
    let stop = Arc::new(AtomicBool::new(false));
    let data =
        fixture.host.handle_tool("conv1", "call-1", "test_echo", &json!({"x":1}), stop.clone()).unwrap();
    assert_eq!(data["echo"], "conv1");
    assert_eq!(data["params"]["x"], 1);
    assert!(fixture.host.handle_tool("conv1", "call-2", "timeline_tree", &json!({}), stop.clone()).is_ok());
    fixture.host.set_conversation_context(
        "conv1",
        RuntimeConversationContext { depth: 1, is_subagent: true, ..RuntimeConversationContext::default() },
    );
    let err = fixture.host.handle_tool("conv1", "call-3", "timeline_tree", &json!({}), stop).unwrap_err();
    assert_eq!(err.code, "not_allowed");
}

#[test]
fn host_permission_request_hooks_allow_deny_and_undecided() {
    let fixture = host_fixture(None);
    let workspace = HookWorkspace { root: fixture.workspace.clone(), trusted: true };
    let context = PermissionRequestContext {
        conversation_id: "conv1".to_owned(),
        tool_name: "powershell".to_owned(),
        tool_input: json!({"command":"ls"}),
        tool_call_id: Some("call-1".to_owned()),
        permission: PermissionPreset::WorkspaceWrite,
    };
    // No hooks -> undecided.
    assert_eq!(fixture.host.evaluate_permission_request(&context), PermissionHookDecision::Undecided);
    std::fs::write(
        fixture.host.hooks().data_dir().join("hooks.json"),
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":"ALLOW"}]}]}}"#,
    )
    .unwrap();
    // Untrusted -> still undecided.
    assert_eq!(fixture.host.evaluate_permission_request(&context), PermissionHookDecision::Undecided);
    fixture.host.hooks().trust_all(Some(&workspace)).unwrap();
    assert_eq!(fixture.host.evaluate_permission_request(&context), PermissionHookDecision::Allow);
    // Change to DENY -> modified, requires trust again.
    std::fs::write(
        fixture.host.hooks().data_dir().join("hooks.json"),
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":"DENY"}]}]}}"#,
    )
    .unwrap();
    assert_eq!(fixture.host.evaluate_permission_request(&context), PermissionHookDecision::Undecided);
    fixture.host.hooks().trust_all(Some(&workspace)).unwrap();
    let decision = fixture.host.evaluate_permission_request(&context);
    assert!(
        matches!(decision, PermissionHookDecision::Deny { message: Some(message) } if message == "no by hook")
    );
}

#[test]
fn host_base_options_ts_extension_and_windows_pwsh7_preflight() {
    let fixture = host_fixture(None);
    let skill_path = fixture._temp.path().join("skill.md");
    std::fs::write(&skill_path, "body").unwrap();
    fixture.catalog.skills.lock().unwrap().push(RuntimeSkillBinding {
        name: "demo".to_owned(),
        description: "demo".to_owned(),
        entry_path: skill_path.clone(),
        model_invocable: true,
        user_invocable: true,
    });
    // Create user TS extensions: one trusted+enabled, one untrusted.
    let ext_dir = fixture.user_agent_dir.join("extensions");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let trusted_ext = ext_dir.join("trusted.js");
    let untrusted_ext = ext_dir.join("untrusted.js");
    std::fs::write(&trusted_ext, "export default function () {}\n").unwrap();
    std::fs::write(&untrusted_ext, "export default function () {}\n").unwrap();
    fixture.host.ts_extensions().trust("user:trusted.js", None).unwrap();

    let options = fixture.host.base_options("conv1").expect("base options");
    assert!(options.extensions.iter().any(|path| path.ends_with("extensions\\just-runtime\\index.js")));
    assert!(options.extensions.iter().any(|path| path.ends_with("trusted.js")));
    assert!(!options.extensions.iter().any(|path| path.ends_with("untrusted.js")));
    assert!(options
        .env
        .iter()
        .any(|(key, value)| key == "JUST_RUNTIME_URL" && value == "http://127.0.0.1:12345"));
    assert!(options.env.iter().any(|(key, value)| key == "JUST_RUNTIME_TOKEN" && value == "test-token"));
    assert!(options.env.iter().any(|(key, value)| key == "JUST_RUNTIME_CONVERSATION_ID" && value == "conv1"));
    assert!(options.env.iter().any(|(key, value)| key == "JUST_RUNTIME_TIMEOUT_MS" && value == "15000"));
    assert!(options.extra_args.contains(&"--no-extensions".to_owned()));
    assert!(options.extra_args.contains(&"--no-skills".to_owned()));
    assert!(options.extra_args.contains(&"--no-mcp".to_owned()));
    let pos = options.extra_args.iter().position(|arg| arg == "--skill").expect("--skill");
    assert!(Path::new(&options.extra_args[pos + 1]).is_file());

    #[cfg(windows)]
    {
        // Missing pwsh7 blocks send and does not add +powershell/-bash.
        assert!(!options.extra_args.iter().any(|arg| arg.contains("powershell")));
        let preflight = fixture.host.preflight_send("conv1").unwrap_err();
        assert!(preflight.contains("PowerShell 7"));
        assert!(preflight.contains("设置→环境"));
        assert!(preflight.contains("不会回退"));
        if let Ok(service) = PwshService::discover(None) {
            let pwsh_dir = service.path().parent().unwrap().to_path_buf();
            fixture.host.set_pwsh7(Some(service));
            assert!(fixture.host.preflight_send("conv1").is_ok());
            let options = fixture.host.base_options("conv1").expect("base options with pwsh7");
            let pos = options.extra_args.iter().position(|arg| arg == "--tools").expect("--tools");
            assert_eq!(options.extra_args[pos + 1], "+powershell,-bash");
            let (_, path_value) = options.env.iter().find(|(key, _)| key == "PATH").expect("PATH override");
            assert!(path_value.to_lowercase().starts_with(&pwsh_dir.to_string_lossy().to_lowercase()));
        } else {
            eprintln!("pwsh7 not available on this machine; skipped available-pwsh7 args assertion");
        }
    }
}

#[test]
fn ts_extension_scan_trust_enable_plugin_and_migration() {
    let temp = tempfile::tempdir().unwrap();
    let user_agent = temp.path().join("user-agent");
    let ext_dir = user_agent.join("extensions");
    std::fs::create_dir_all(ext_dir.join("folder")).unwrap();
    std::fs::create_dir_all(ext_dir.join("pkg")).unwrap();
    std::fs::write(ext_dir.join("a.js"), "export default 1;\n").unwrap();
    std::fs::write(ext_dir.join("folder").join("index.js"), "export default 2;\n").unwrap();
    std::fs::write(
        ext_dir.join("pkg").join("package.json"),
        r#"{"name":"pkg-ext","pi":{"extensions":["./entry.js"]}}"#,
    )
    .unwrap();
    std::fs::write(ext_dir.join("pkg").join("entry.js"), "export default 3;\n").unwrap();
    let plugins_dir = temp.path().join("plugins");
    let plugin_dir = plugins_dir.join("demo-plugin");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        r#"{"id":"demo-plugin","name":"Demo","version":"1.0.0","protocol":1,"contributes":{"piExtensions":[{"path":"./ext.js","description":"demo"}]}}"#,
    )
    .unwrap();
    std::fs::write(plugin_dir.join("ext.js"), "export default 4;\n").unwrap();
    let workspace_root = temp.path().join("workspace");
    std::fs::create_dir_all(workspace_root.join(".pi").join("extensions")).unwrap();
    std::fs::write(workspace_root.join(".pi").join("extensions").join("proj.js"), "export default 5;\n")
        .unwrap();

    let store = Arc::new(MemoryKeyValueStore::new());
    let manager = TsExtensionManager::new(store.clone(), &plugins_dir).with_user_agent_dir(&user_agent);
    // Untrusted workspace: project extensions are not listed.
    let untrusted = TsWorkspace { root: workspace_root.clone(), trusted: false };
    let catalog = manager.scan(Some(&untrusted));
    assert_eq!(catalog.entries.len(), 4, "user a.js + folder/index.js + pkg entry.js + plugin ext.js");
    assert!(catalog.entries.iter().any(|entry| entry.id == "plugin:demo-plugin:ext.js"));
    assert!(!catalog.entries.iter().any(|entry| entry.id == "project:proj.js"));
    assert!(catalog.runnable_paths().is_empty());
    assert_eq!(catalog.pending_review(), 4);
    assert!(!catalog.migrated);

    let trusted = TsWorkspace { root: workspace_root.clone(), trusted: true };
    let catalog = manager.scan(Some(&trusted));
    assert_eq!(catalog.entries.len(), 5);
    assert!(catalog.entries.iter().any(|entry| entry.id == "project:proj.js"));
    assert!(catalog.entries.iter().any(|entry| entry.id == "user:a.js"));
    assert!(catalog.entries.iter().any(|entry| entry.id == "user:folder/index.js"));
    assert!(catalog.entries.iter().any(|entry| entry.id == "user:pkg/entry.js"));

    // Trust + enable.
    manager.trust("user:a.js", Some(&trusted)).unwrap();
    let catalog = manager.scan(Some(&trusted));
    let entry = catalog.entries.iter().find(|entry| entry.id == "user:a.js").unwrap();
    assert_eq!(entry.status, HookTrustStatus::Trusted);
    assert!(entry.runnable);
    assert_eq!(manager.loadable_paths(Some(&trusted)), vec![entry.path.clone()]);
    manager.set_enabled("user:a.js", false, Some(&trusted)).unwrap();
    assert!(manager.loadable_paths(Some(&trusted)).is_empty());
    manager.set_enabled("user:a.js", true, Some(&trusted)).unwrap();
    // Modify content -> modified and not loadable.
    std::fs::write(ext_dir.join("a.js"), "export default 99;\n").unwrap();
    let catalog = manager.scan(Some(&trusted));
    let entry = catalog.entries.iter().find(|entry| entry.id == "user:a.js").unwrap();
    assert_eq!(entry.status, HookTrustStatus::Modified);
    assert!(!entry.runnable);
    assert!(manager.loadable_paths(Some(&trusted)).is_empty());
    // Trust all trusts remaining entries.
    let trusted_count = manager.trust_all(Some(&trusted)).unwrap();
    assert!(trusted_count >= 4);
    let catalog = manager.scan(Some(&trusted));
    assert_eq!(catalog.pending_review(), 0);
    // Plugin ext is loadable after trust all.
    assert!(catalog.runnable_paths().iter().any(|path| path.ends_with("ext.js")));
    // Migration marker.
    manager.mark_migrated().unwrap();
    assert!(manager.scan(Some(&trusted)).migrated);
    assert_eq!(store.get("just-agent.runtime.extensions_migrated").unwrap().as_deref(), Some("true"));
}

#[test]
fn ts_extension_plugin_path_escape_is_reported_not_loaded() {
    let temp = tempfile::tempdir().unwrap();
    let plugins_dir = temp.path().join("plugins");
    let plugin_dir = plugins_dir.join("bad-plugin");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        r#"{"id":"bad-plugin","name":"Bad","version":"1.0.0","protocol":1,"contributes":{"piExtensions":[{"path":"../escape.js"}]}}"#,
    )
    .unwrap();
    std::fs::write(plugins_dir.join("escape.js"), "export default 1;\n").unwrap();
    let store = Arc::new(MemoryKeyValueStore::new());
    let manager = TsExtensionManager::new(store, &plugins_dir).with_user_agent_dir(temp.path().join("empty"));
    let catalog = manager.scan(None);
    assert!(catalog.entries.is_empty());
    assert!(!catalog.issues.is_empty());
}

fn http_post(
    url: &str,
    path: &str,
    token: &str,
    conversation: &str,
    body: &Value,
    timeout: Duration,
) -> std::io::Result<(u16, Value)> {
    let address = url.strip_prefix("http://").unwrap_or(url);
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let body = serde_json::to_vec(body).unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nx-just-runtime-token: {token}\r\nx-just-runtime-conversation: {conversation}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(request.as_bytes())?;
    stream.write_all(&body)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let value = serde_json::from_str(body).unwrap_or(Value::Null);
    Ok((status, value))
}

#[test]
fn bridge_routes_token_session_poll_and_limits() {
    let fixture = host_fixture(None);
    fixture.host.register_tool("test_echo", Arc::new(EchoTool));
    let server = RuntimeServer::spawn(fixture.host.clone()).expect("spawn server");
    let url = server.url().to_owned();
    let token = server.token().to_owned();
    assert!(url.starts_with("http://127.0.0.1:"));

    // config
    let (status, body) = http_post(
        &url,
        "/runtime/config",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1"}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["depth"], 0);
    // event
    let (status, body) = http_post(
        &url,
        "/runtime/event",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1","event":"UserPromptSubmit","payload":{"prompt":"hello"}}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["data"]["action"], "continue");
    // tool
    let (status, body) = http_post(
        &url,
        "/runtime/tool",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1","tool":"test_echo","tool_call_id":"c1","params":{"a":1}}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["data"]["params"]["a"], 1);
    // poll immediate + queued notification
    fixture
        .host
        .push_notification("conv1", RuntimeNotification::hook_context("SessionStart", "run-1", "hello"));
    let (status, body) = http_post(
        &url,
        "/runtime/poll",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1","wait_ms":50}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["data"]["notifications"][0]["kind"], "hook_context");
    assert_eq!(body["data"]["notifications"][0]["text"], "hello");

    // Wrong token / mismatched header / unknown conversation / bad protocol.
    let (status, _) = http_post(
        &url,
        "/runtime/config",
        "wrong",
        "conv1",
        &json!({"conversation_id":"conv1"}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 403);
    let (status, _) = http_post(
        &url,
        "/runtime/config",
        &token,
        "conv2",
        &json!({"conversation_id":"conv1"}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 403);
    let (status, _) = http_post(
        &url,
        "/runtime/config",
        &token,
        "missing",
        &json!({"conversation_id":"missing"}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 404);
    let (status, _) = http_post(
        &url,
        "/runtime/config",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1","protocol":2}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 400);
    let (status, _) = http_post(
        &url,
        "/runtime/nope",
        &token,
        "conv1",
        &json!({"conversation_id":"conv1"}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(status, 404);

    // 4 MiB limit is rejected from Content-Length before reading the body.
    {
        let address = url.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let request = format!(
            "POST /runtime/config HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nx-just-runtime-token: {token}\r\nx-just-runtime-conversation: conv1\r\n\r\n",
            4 * 1024 * 1024 + 1
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 413"), "unexpected response: {response}");
    }

    // Long poll is cancelled by server shutdown.
    let url_for_thread = url.clone();
    let token_for_thread = token.clone();
    let handle = thread::spawn(move || {
        let started = Instant::now();
        let result = http_post(
            &url_for_thread,
            "/runtime/poll",
            &token_for_thread,
            "conv1",
            &json!({"conversation_id":"conv1","wait_ms":25000}),
            Duration::from_secs(10),
        );
        (started.elapsed(), result)
    });
    thread::sleep(Duration::from_millis(150));
    let drop_started = Instant::now();
    drop(server);
    assert!(drop_started.elapsed() < Duration::from_secs(2), "server drop joined long poll too slowly");
    let (elapsed, result) = handle.join().unwrap();
    assert!(elapsed < Duration::from_secs(3), "long poll did not stop: {elapsed:?}");
    if let Ok((status, body)) = result {
        assert_eq!(status, 200);
        assert_eq!(body["data"]["notifications"].as_array().map(Vec::len), Some(0));
    }
}

#[test]
fn expand_skill_commands_helper_respects_user_invocable_and_order() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a.md");
    let b = temp.path().join("b.md");
    std::fs::write(&a, "AAA").unwrap();
    std::fs::write(&b, "BBB").unwrap();
    let bindings = vec![
        RuntimeSkillBinding {
            name: "alpha".to_owned(),
            description: String::new(),
            entry_path: a,
            model_invocable: true,
            user_invocable: true,
        },
        RuntimeSkillBinding {
            name: "beta".to_owned(),
            description: String::new(),
            entry_path: b,
            model_invocable: true,
            user_invocable: true,
        },
        RuntimeSkillBinding {
            name: "hidden".to_owned(),
            description: String::new(),
            entry_path: temp.path().join("missing.md"),
            model_invocable: true,
            user_invocable: false,
        },
    ];
    let expanded = expand_skill_commands("/alpha x /beta /alpha /hidden /unknown", &bindings);
    let alpha_pos = expanded.find("<skill_content name=\"alpha\">").expect("alpha");
    let beta_pos = expanded.find("<skill_content name=\"beta\">").expect("beta");
    assert!(expanded.contains("AAA\n</skill_content>"));
    assert!(expanded.contains("BBB\n</skill_content>"));
    assert!(alpha_pos < beta_pos);
    assert_eq!(expanded.matches("<skill_content name=\"alpha\">").count(), 1);
    assert!(expanded.contains("/hidden"));
    assert!(expanded.contains("/unknown"));
    assert_eq!(expand_skill_commands("/alpha", &bindings).matches("AAA").count(), 1);
    assert_eq!(expand_skill_commands("x/alpha", &bindings), "x/alpha");
    assert_eq!(expand_skill_commands("/alpha", &bindings[2..]), "/alpha");
    assert_eq!(expand_skill_commands("  /beta\n/alpha", &bindings).matches("<skill_content").count(), 2);
}

#[test]
fn runtime_config_serde_roundtrip_has_expected_shape() {
    let config = RuntimeConfig {
        tools: just_runtime::RuntimeToolToggles::all_disabled(),
        guidance: Default::default(),
        pending_context: vec![],
        mcp_servers: vec![],
        skill_commands: vec![],
        max_depth: 1,
        depth: 0,
        enabled: true,
    };
    let value = serde_json::to_value(&config).unwrap();
    assert_eq!(value["tools"]["subagent"], false);
    assert_eq!(value["tools"]["timeline"], false);
    assert!(value.get("guidance").is_some());
    assert!(value.get("skill_commands").is_some());
    let back: RuntimeConfig = serde_json::from_value(value).unwrap();
    assert_eq!(back, config);
}

#[test]
fn post_tool_use_additional_context_is_not_queued_for_next_turn() {
    let hooks = r#"{
      "hooks": {
        "PostToolUse": [
          { "matcher": "powershell", "hooks": [
            { "type": "command", "command": "SUBAGENT_CTX" }
          ] }
        ]
      }
    }"#;
    let fixture = host_fixture(Some(hooks));
    trust_all(&fixture);
    let decision = fixture
        .host
        .handle_event(
            "conv1",
            "PostToolUse",
            &json!({"tool_name": "powershell", "tool_response": {"content": "ok"}}),
            None,
        )
        .expect("PostToolUse decision");
    assert_eq!(decision.additional_context.as_deref(), Some("sub context"));
    let config = fixture.host.runtime_config("conv1", false).expect("runtime config");
    assert!(
        config.pending_context.is_empty(),
        "PostToolUse additionalContext must be appended to the tool result only: {:?}",
        config.pending_context
    );

    // Control: PreToolUse additionalContext is still queued for hidden before_agent_start injection.
    let pre_hooks = r#"{
      "hooks": {
        "PreToolUse": [
          { "matcher": "powershell", "hooks": [
            { "type": "command", "command": "SUBAGENT_CTX" }
          ] }
        ]
      }
    }"#;
    std::fs::write(fixture.host.hooks().data_dir().join("hooks.json"), pre_hooks).unwrap();
    trust_all(&fixture);
    let decision = fixture
        .host
        .handle_event(
            "conv1",
            "PreToolUse",
            &json!({"tool_name": "powershell", "tool_input": {"command": "ls"}}),
            None,
        )
        .expect("PreToolUse decision");
    assert_eq!(decision.additional_context.as_deref(), Some("sub context"));
    let config = fixture.host.runtime_config("conv1", true).expect("runtime config");
    assert!(config.pending_context.iter().any(|text| text.contains("sub context")));
}

#[test]
fn multiple_sync_hooks_continue_false_stays_false_in_both_orders() {
    for event in ["Stop", "UserPromptSubmit"] {
        for commands in [["CONTINUE_FALSE", "CONTINUE_TRUE"], ["CONTINUE_TRUE", "CONTINUE_FALSE"]] {
            let hooks = format!(
                r#"{{"hooks":{{"{event}":[{{"hooks":[{{"type":"command","command":"{}"}},{{"type":"command","command":"{}"}}]}}]}}}}"#,
                commands[0], commands[1]
            );
            let fixture = host_fixture(Some(&hooks));
            trust_all(&fixture);
            let payload = if event == "Stop" {
                json!({"stop_hook_active": false, "last_assistant_message": "done"})
            } else {
                json!({"prompt": "hello"})
            };
            let decision = fixture.host.handle_event("conv1", event, &payload, None).expect("event decision");
            assert_eq!(decision.continue_, Some(false), "{event} {:?}", commands);
            assert!(
                decision.reason.as_deref().unwrap_or("").contains("halt now"),
                "{event} {:?} reason={:?}",
                commands,
                decision.reason
            );
            if event == "UserPromptSubmit" {
                assert_eq!(decision.action.as_deref(), Some("handled"));
            }
        }
    }
}
