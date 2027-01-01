//! JA-18: per-conversation runtime options inject extra extension/env/CLI args and
//! restart only the idle pi process while preserving the session file.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use just_contracts::PermissionPreset;
use just_pi::PiConfig;
use just_session::{ConversationRuntimeOptions, PiSupervisor, SessionOrchestrator, StopStatus, TurnOutcome};
use just_settings::{ApprovalAnswer, SettingsService};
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

#[test]
fn runtime_options_extend_pi_and_restart_idle_process_only() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace_root = temp.path().join("workspace");
    fs::create_dir_all(&data_dir).expect("data dir");
    fs::create_dir_all(&workspace_root).expect("workspace");
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
    let settings = SettingsService::new(store.clone());
    let supervisor = PiSupervisor::new(PiConfig::new("node", fake_pi_path()), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    let workspace = orchestrator
        .store()
        .create_workspace(workspace_root.to_string_lossy().as_ref(), "选项测试", true)
        .expect("workspace");
    let conversation =
        orchestrator.create_conversation(Some(&workspace.id), "选项测试对话").expect("conversation").id;

    let extra_one = temp.path().join("extra-flow-one.js");
    let extra_two = temp.path().join("extra-flow-two.js");
    fs::write(&extra_one, "export default function () {}\n").expect("write extra one");
    fs::write(&extra_two, "export default function () {}\n").expect("write extra two");
    let options_one = ConversationRuntimeOptions::default()
        .with_extension(&extra_one)
        .with_env("JUST_SESSION_TEST_ENV", "value-one")
        .with_extra_args(vec![
            "--no-skills".to_owned(),
            "--skill".to_owned(),
            temp.path().join("demo-skill.md").to_string_lossy().into_owned(),
        ]);
    assert_eq!(
        orchestrator.conversation_runtime_options(&conversation).expect("default options"),
        ConversationRuntimeOptions::default()
    );
    orchestrator
        .set_conversation_runtime_options(&conversation, options_one.clone())
        .expect("set options one");
    assert_eq!(orchestrator.conversation_runtime_options(&conversation).expect("options one"), options_one);
    let options_missing = orchestrator
        .conversation_runtime_options("missing-conversation")
        .expect_err("unknown conversation getter");
    assert_eq!(options_missing.code(), "not_found");
    let missing = orchestrator
        .set_conversation_runtime_options("missing-conversation", options_one.clone())
        .expect_err("unknown conversation");
    assert_eq!(missing.code(), "not_found");

    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).expect("first turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let meta = orchestrator.get_conversation(&conversation).expect("meta");
    let session_path = PathBuf::from(meta.session_path.expect("session path"));
    let sidecar_path = PathBuf::from(format!("{}.argv.json", session_path.display()));
    let first: Value =
        serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("argv json")).expect("json");
    let argparse = strings(&first["argv"]);
    let permission_gate_pos = argparse
        .windows(2)
        .position(|pair| pair[0] == "-e" && pair[1].ends_with("just-permission-gate.js"))
        .expect("permission gate");
    assert_eq!(argparse[permission_gate_pos + 2], "-e");
    assert_eq!(argparse[permission_gate_pos + 3], extra_one.to_string_lossy());
    assert!(argparse.contains(&"--no-skills".to_owned()));
    let skill_pos = argparse.iter().position(|item| item == "--skill").expect("--skill");
    assert!(argparse[skill_pos + 1].ends_with("demo-skill.md"));
    assert_eq!(first["env"]["JUST_SESSION_TEST_ENV"], Value::String("value-one".to_owned()));
    let pid_one = first["pid"].as_u64().expect("pid one");

    // While a turn is running, changing options is rejected and leaves the old config intact.
    let turn_id = orchestrator.send(&conversation, "delay:450:工作中").expect("send delayed");
    let options_two = ConversationRuntimeOptions::default()
        .with_extension(&extra_two)
        .with_env("JUST_SESSION_TEST_ENV", "value-two")
        .with_extra_args(vec!["--no-skills".to_owned()]);
    let conflict = orchestrator
        .set_conversation_runtime_options(&conversation, options_two.clone())
        .expect_err("active turn conflict");
    assert_eq!(conflict.code(), "conflict");
    let report = orchestrator.wait_turn(&conversation, turn_id, WAIT).expect("delayed turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);

    // Idle option change stops the old process; next send restarts with the same session file.
    orchestrator
        .set_conversation_runtime_options(&conversation, options_two.clone())
        .expect("set options two");
    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).expect("second turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let second: Value =
        serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("argv json")).expect("json");
    let second_args = strings(&second["argv"]);
    let pid_two = second["pid"].as_u64().expect("pid two");
    assert_ne!(pid_two, pid_one, "idle process should restart with new options");
    assert_eq!(second["env"]["JUST_SESSION_TEST_ENV"], Value::String("value-two".to_owned()));
    assert!(second_args.contains(&extra_two.to_string_lossy().into_owned()));
    assert!(!second_args.contains(&extra_one.to_string_lossy().into_owned()));
    assert!(!second_args.contains(&"--skill".to_owned()));
    assert_eq!(orchestrator.messages(&conversation).expect("messages").len(), 6);

    // Re-setting identical options is idempotent: same process is reused.
    orchestrator
        .set_conversation_runtime_options(&conversation, options_two.clone())
        .expect("idempotent options");
    let report = orchestrator.send_and_wait(&conversation, "stream", WAIT).expect("third turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);
    let third: Value =
        serde_json::from_str(&fs::read_to_string(&sidecar_path).expect("argv json")).expect("json");
    assert_eq!(third["pid"].as_u64(), Some(pid_two));

    // Pending interactions also block option changes (and are not auto-approved).
    orchestrator
        .set_permission(&conversation, PermissionPreset::WorkspaceWrite)
        .expect("workspace write permission");
    let turn_id = orchestrator.send(&conversation, "approval-write-inside").expect("send approval");
    let waiting = orchestrator.wait_turn(&conversation, turn_id, WAIT).expect("waiting report");
    assert_eq!(waiting.outcome, TurnOutcome::WaitingForInteraction);
    let interaction_id =
        waiting.pending_interactions.first().expect("pending approval").interaction_id.clone();
    // Changing permission is not needed; options conflict because pending is non-empty.
    let pending_conflict = orchestrator
        .set_conversation_runtime_options(&conversation, options_one.clone())
        .expect_err("pending interaction conflict");
    assert_eq!(pending_conflict.code(), "conflict");
    let _ = orchestrator
        .respond_approval(&conversation, &interaction_id, ApprovalAnswer::Deny)
        .expect("deny pending");
    let report = orchestrator.wait_turn(&conversation, turn_id, WAIT).expect("denied turn");
    assert_eq!(report.outcome, TurnOutcome::Completed);

    // After completion there is no active turn to cancel via the bridge-free session API.
    assert_eq!(orchestrator.stop(&conversation).expect("stop idle"), StopStatus::NoActiveTurn);
    orchestrator.close_all().expect("close all");
}
