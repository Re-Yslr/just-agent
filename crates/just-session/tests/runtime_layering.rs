//! JA-32: layered base+overlay runtime options, invalidation, preflight and PermissionRequest hooks.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use just_contracts::PermissionPreset;
use just_pi::PiConfig;
use just_session::{
    ConversationRuntimeOptions, PermissionHookDecision, PermissionRequestContext, PermissionRequestHooks,
    PiSupervisor, SessionOrchestrator, SessionRuntimeProvider, TranscriptEntry, TurnOutcome,
};
use just_settings::SettingsService;
use just_store::SqliteStore;
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(8);

fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn sidecar_for(orchestrator: &SessionOrchestrator, conversation: &str) -> PathBuf {
    let meta = orchestrator.get_conversation(conversation).expect("meta");
    let session_path = PathBuf::from(meta.session_path.expect("session path"));
    PathBuf::from(format!("{}.argv.json", session_path.display()))
}

fn read_sidecar(path: &PathBuf) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("argv json")).expect("json")
}

struct FakeProvider {
    base_extension: PathBuf,
    calls: AtomicUsize,
    base_version: AtomicUsize,
    preflight_error: Mutex<Option<String>>,
    closed: Mutex<Vec<String>>,
}

impl FakeProvider {
    fn new(base_extension: PathBuf) -> Self {
        Self {
            base_extension,
            calls: AtomicUsize::new(0),
            base_version: AtomicUsize::new(1),
            preflight_error: Mutex::new(None),
            closed: Mutex::new(Vec::new()),
        }
    }
}

impl SessionRuntimeProvider for FakeProvider {
    fn base_options(&self, _conversation_id: &str) -> Result<ConversationRuntimeOptions, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let version = self.base_version.load(Ordering::SeqCst);
        Ok(ConversationRuntimeOptions::default()
            .with_extension(self.base_extension.clone())
            .with_env("BASE_VERSION", version.to_string())
            .with_env("JUST_SESSION_TEST_ENV", "base")
            .with_env("SHARED", "base")
            .with_extra_args(["--no-extensions", "--no-skills", "--no-mcp"]))
    }

    fn on_conversation_closed(&self, conversation_id: &str) {
        self.closed.lock().unwrap().push(conversation_id.to_owned());
    }

    fn preflight_send(&self, _conversation_id: &str) -> Result<(), String> {
        match self.preflight_error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

struct FakePermissionHooks {
    decision: Mutex<PermissionHookDecision>,
    calls: AtomicUsize,
    last: Mutex<Option<PermissionRequestContext>>,
}

impl FakePermissionHooks {
    fn new(decision: PermissionHookDecision) -> Self {
        Self { decision: Mutex::new(decision), calls: AtomicUsize::new(0), last: Mutex::new(None) }
    }
}

impl PermissionRequestHooks for FakePermissionHooks {
    fn evaluate(&self, context: &PermissionRequestContext) -> PermissionHookDecision {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last.lock().unwrap() = Some(context.clone());
        self.decision.lock().unwrap().clone()
    }
}

#[test]
fn runtime_options_merge_rules_are_base_then_overlay() {
    let base = ConversationRuntimeOptions::default()
        .with_extension("base-a.js")
        .with_extension("base-b.js")
        .with_env("SHARED", "base")
        .with_env("BASE_ONLY", "1")
        .with_extra_args(["--base-1", "--base-2"]);
    let overlay = ConversationRuntimeOptions::default()
        .with_extension("base-b.js")
        .with_extension("overlay-c.js")
        .with_env("SHARED", "overlay")
        .with_env("OVERLAY_ONLY", "2")
        .with_extra_args(["--overlay-1"]);
    let merged = ConversationRuntimeOptions::merge(&base, &overlay);
    assert_eq!(
        merged.extensions,
        vec![PathBuf::from("base-a.js"), PathBuf::from("base-b.js"), PathBuf::from("overlay-c.js")]
    );
    assert_eq!(
        merged.env,
        vec![
            ("SHARED".to_owned(), "overlay".to_owned()),
            ("BASE_ONLY".to_owned(), "1".to_owned()),
            ("OVERLAY_ONLY".to_owned(), "2".to_owned()),
        ]
    );
    assert_eq!(merged.extra_args, vec!["--base-1", "--base-2", "--overlay-1"]);
    // Merge is non-mutating and overlay can be empty.
    assert_eq!(base.env[0], ("SHARED".to_owned(), "base".to_owned()));
    assert_eq!(ConversationRuntimeOptions::merge(&base, &ConversationRuntimeOptions::default()), base);
}

#[test]
fn layered_provider_flow_overlay_clear_invalidate_and_preflight() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace_root = temp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
    let settings = SettingsService::new(store.clone());
    let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_root.to_string_lossy().as_ref(), "分层选项", true)
        .unwrap();
    let conversation = orchestrator.create_conversation(Some(&workspace.id), "主对话").unwrap().id;
    let second = orchestrator.create_conversation(Some(&workspace.id), "第二对话").unwrap().id;

    let base_ext = temp.path().join("base.js");
    let flow_ext = temp.path().join("flow.js");
    fs::write(&base_ext, "export default function () {}\n").unwrap();
    fs::write(&flow_ext, "export default function () {}\n").unwrap();
    let provider = Arc::new(FakeProvider::new(base_ext.clone()));
    orchestrator.set_runtime_provider(provider.clone());

    // Base is computed lazily, cached, and visible through conversation_runtime_options.
    let base_only = orchestrator.conversation_runtime_options(&conversation).unwrap();
    assert_eq!(base_only.extensions, vec![base_ext.clone()]);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    let _ = orchestrator.conversation_runtime_options(&conversation).unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1, "base should be cached");

    // Overlay merges without changing base; flow clear only clears overlay.
    let overlay = ConversationRuntimeOptions::default()
        .with_extension(flow_ext.clone())
        .with_env("JUST_SESSION_TEST_ENV", "overlay")
        .with_env("SHARED", "overlay")
        .with_env("FLOW_ONLY", "yes")
        .with_extra_args(["--flow-arg"]);
    orchestrator.set_conversation_overlay_options(&conversation, overlay.clone()).unwrap();
    let merged = orchestrator.conversation_runtime_options(&conversation).unwrap();
    assert_eq!(merged.extensions, vec![base_ext.clone(), flow_ext.clone()]);
    assert!(merged.env.iter().any(|(key, value)| key == "SHARED" && value == "overlay"));
    assert!(merged.env.iter().any(|(key, value)| key == "BASE_VERSION" && value == "1"));
    assert!(merged.extra_args.contains(&"--flow-arg".to_owned()));
    assert_eq!(
        orchestrator.conversation_base_runtime_options(&conversation).unwrap().extensions,
        vec![base_ext.clone()]
    );
    assert_eq!(orchestrator.conversation_overlay_runtime_options(&conversation).unwrap(), overlay);

    let sidecar = sidecar_for(&orchestrator, &conversation);
    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let first = read_sidecar(&sidecar);
    let argv = strings(&first["argv"]);
    let gate_pos = argv
        .windows(2)
        .position(|pair| pair[0] == "-e" && pair[1].ends_with("just-permission-gate.js"))
        .unwrap();
    assert_eq!(argv[gate_pos + 2], "-e");
    assert_eq!(PathBuf::from(&argv[gate_pos + 3]), base_ext);
    assert_eq!(argv[gate_pos + 4], "-e");
    assert_eq!(PathBuf::from(&argv[gate_pos + 5]), flow_ext);
    assert!(argv.contains(&"--no-extensions".to_owned()));
    assert!(argv.contains(&"--no-skills".to_owned()));
    assert!(argv.contains(&"--no-mcp".to_owned()));
    assert!(argv.contains(&"--flow-arg".to_owned()));
    assert_eq!(first["env"]["JUST_SESSION_TEST_ENV"], Value::String("overlay".to_owned()));
    assert_eq!(merged.env.iter().find(|(k, _)| k == "BASE_VERSION").unwrap().1, "1");
    let pid_one = first["pid"].as_u64().unwrap();

    // Clearing overlay keeps base options and restarts the idle process.
    orchestrator.clear_conversation_overlay_options(&conversation).unwrap();
    assert_eq!(
        orchestrator.conversation_overlay_runtime_options(&conversation).unwrap(),
        ConversationRuntimeOptions::default()
    );
    let after_clear = orchestrator.conversation_runtime_options(&conversation).unwrap();
    assert_eq!(after_clear.extensions, vec![base_ext.clone()]);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1, "overlay clear must not drop base cache");
    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let second_sidecar = read_sidecar(&sidecar);
    let second_argv = strings(&second_sidecar["argv"]);
    assert!(!second_argv.iter().any(|arg| arg.ends_with("flow.js")));
    assert!(!second_argv.contains(&"--flow-arg".to_owned()));
    assert!(second_argv.contains(&"--no-extensions".to_owned()));
    assert_eq!(second_sidecar["env"]["JUST_SESSION_TEST_ENV"], Value::String("base".to_owned()));
    assert_ne!(second_sidecar["pid"].as_u64().unwrap(), pid_one);

    // Preflight failure blocks send before starting a new turn/process.
    *provider.preflight_error.lock().unwrap() = Some("未找到 PowerShell 7。请打开 设置→环境".to_owned());
    let message_count = orchestrator.messages(&conversation).unwrap().len();
    let blocked = orchestrator.send(&conversation, "stream").unwrap_err();
    assert_eq!(blocked.code(), "unavailable");
    assert!(blocked.message().contains("PowerShell 7"));
    assert_eq!(orchestrator.messages(&conversation).unwrap().len(), message_count);
    *provider.preflight_error.lock().unwrap() = None;

    // invalidate_runtime clears cache and closes idle process; next send recomputes base and restarts.
    provider.base_version.store(2, Ordering::SeqCst);
    let pid_before_invalidate = read_sidecar(&sidecar)["pid"].as_u64().unwrap();
    let calls_before = provider.calls.load(Ordering::SeqCst);
    orchestrator.invalidate_runtime(&conversation).unwrap();
    assert_eq!(
        orchestrator
            .conversation_runtime_options(&conversation)
            .unwrap()
            .env
            .iter()
            .find(|(k, _)| k == "BASE_VERSION")
            .unwrap()
            .1,
        "2"
    );
    assert!(provider.calls.load(Ordering::SeqCst) > calls_before);
    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let third = read_sidecar(&sidecar);
    assert_eq!(
        orchestrator
            .conversation_runtime_options(&conversation)
            .unwrap()
            .env
            .iter()
            .find(|(k, _)| k == "BASE_VERSION")
            .unwrap()
            .1,
        "2"
    );
    assert_ne!(third["pid"].as_u64().unwrap(), pid_before_invalidate);

    // invalidate_workspace clears every conversation in the workspace.
    provider.base_version.store(3, Ordering::SeqCst);
    let count = orchestrator.invalidate_workspace(&workspace.id).unwrap();
    assert_eq!(count, 2);
    assert_eq!(
        orchestrator
            .conversation_base_runtime_options(&conversation)
            .unwrap()
            .env
            .iter()
            .find(|(k, _)| k == "BASE_VERSION")
            .unwrap()
            .1,
        "3"
    );
    assert_eq!(
        orchestrator
            .conversation_base_runtime_options(&second)
            .unwrap()
            .env
            .iter()
            .find(|(k, _)| k == "BASE_VERSION")
            .unwrap()
            .1,
        "3"
    );

    // close_conversation notifies provider cleanup.
    orchestrator.close_conversation(&conversation).unwrap();
    assert!(provider.closed.lock().unwrap().contains(&conversation));
    orchestrator.close_all().unwrap();
}

#[test]
fn permission_request_hooks_allow_deny_undecided_and_only_on_ask() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let workspace_root = temp.path().join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace_root).unwrap();
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
    let settings = SettingsService::new(store.clone());
    let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_root.to_string_lossy().as_ref(), "审批钩子", true)
        .unwrap();
    let conversation = orchestrator.create_conversation(Some(&workspace.id), "审批").unwrap().id;
    orchestrator.set_permission(&conversation, PermissionPreset::WorkspaceWrite).unwrap();

    // Allow: auto-approved before Pending UI.
    let hooks = Arc::new(FakePermissionHooks::new(PermissionHookDecision::Allow));
    orchestrator.set_permission_request_hooks(hooks.clone());
    let report = orchestrator.send_and_wait(&conversation, "approval-write-inside", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.pending_interactions.is_empty());
    assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    let last = hooks.last.lock().unwrap().clone().expect("context");
    assert_eq!(last.tool_name, "write");
    assert_eq!(last.permission, PermissionPreset::WorkspaceWrite);
    assert!(last.tool_input.get("path").is_some());

    // Deny: auto-rejected with a Notice, no Pending UI.
    *hooks.decision.lock().unwrap() = PermissionHookDecision::Deny { message: Some("hook deny".to_owned()) };
    let report = orchestrator.send_and_wait(&conversation, "approval-write-inside", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert!(report.pending_interactions.is_empty());
    assert_eq!(hooks.calls.load(Ordering::SeqCst), 2);
    let snapshot = orchestrator.snapshot(&conversation).unwrap();
    assert!(snapshot.entries.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice { text, .. } if text.contains("hook deny")
    )));

    // Undecided: falls through to the normal Pending UI.
    *hooks.decision.lock().unwrap() = PermissionHookDecision::Undecided;
    let turn_id = orchestrator.send(&conversation, "approval-write-inside").unwrap();
    let waiting = orchestrator.wait_turn(&conversation, turn_id, WAIT).unwrap();
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    assert_eq!(hooks.calls.load(Ordering::SeqCst), 3);
    let interaction_id = waiting.pending_interactions[0].interaction_id.clone();
    orchestrator
        .respond_approval(&conversation, &interaction_id, just_settings::ApprovalAnswer::Deny)
        .unwrap();
    let report = orchestrator.wait_turn(&conversation, turn_id, WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);

    // FullAccess auto-allows in ApprovalBroker; PermissionRequest hooks must not run.
    orchestrator.set_permission(&conversation, PermissionPreset::FullAccess).unwrap();
    hooks.calls.store(0, Ordering::SeqCst);
    *hooks.decision.lock().unwrap() =
        PermissionHookDecision::Deny { message: Some("must not run".to_owned()) };
    let report = orchestrator.send_and_wait(&conversation, "approval-write-inside", WAIT).unwrap();
    assert_eq!(report.outcome, TurnOutcome::Completed);
    assert_eq!(hooks.calls.load(Ordering::SeqCst), 0, "PermissionRequest must not run for auto-allow");
    orchestrator.close_all().unwrap();
}
