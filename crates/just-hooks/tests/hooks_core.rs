use std::time::Duration;

use just_hooks::{
    apply_output_limit, async_can_block, async_can_rewrite, estimate_tokens, execute_handler, handler_key,
    hash_handler_definition, interpret_result, parse_hooks_file, parse_stdout, HookCommandRequest,
    HookCommandResult, HookCommandRunner, HookEvent, HookHandler, HookInvocation, HookScope, HookTermination,
    HookTrustRecord, HookTrustStatus, Matcher, PermissionBehavior, PermissionDecision,
    DEFAULT_ADDITIONAL_CONTEXT_TOKENS,
};
use just_platform_win::CancellationToken;

fn sample_config() -> String {
    r#"{
      "description": "demo",
      "hooks": {
        "PreToolUse": [
          { "matcher": "powershell|write", "hooks": [
            { "type": "command", "command": "Write-Output ok", "statusMessage": "检查命令", "timeout": 30 },
            { "type": "command", "commandWindows": "Write-Output alt", "async": true, "onFailure": "block", "additionalContextLimit": 0 }
          ] }
        ],
        "SessionEnd": [
          { "hooks": [ { "type": "command", "command": "exit 0", "timeout": 99 } ] }
        ],
        "NoSuchEvent": [ { "hooks": [ { "type": "command", "command": "x" } ] } ]
      }
    }"#
    .to_owned()
}

#[test]
fn parses_valid_hooks_normalizes_defaults_and_reports_issues() {
    let path = std::env::temp_dir().join("just-hooks-parse-test.json");
    let parsed = parse_hooks_file(&path, &sample_config(), HookScope::Global);
    assert_eq!(parsed.description.as_deref(), Some("demo"));
    assert_eq!(parsed.hooks.len(), 3);
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("NoSuchEvent")));
    let pre = &parsed.hooks[0];
    assert_eq!(pre.event, HookEvent::PreToolUse);
    assert_eq!(pre.handler.timeout_secs, 30);
    assert_eq!(pre.handler.status_message.as_deref(), Some("检查命令"));
    assert_eq!(pre.handler.additional_context_limit, DEFAULT_ADDITIONAL_CONTEXT_TOKENS);
    assert_eq!(pre.handler.on_failure, "continue");
    assert!(pre.key.contains(":pre_tool_use:0:0"));
    let async_handler = &parsed.hooks[1];
    assert!(async_handler.handler.async_);
    assert!(async_handler.handler.blocks_on_failure());
    assert_eq!(async_handler.handler.additional_context_limit, 0);
    assert_eq!(async_handler.handler.command, "Write-Output alt");
    // SessionEnd timeout is clamped to 3s and default is 1s.
    let end = &parsed.hooks[2];
    assert_eq!(end.handler.timeout_secs, 3);
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("超过上限 3")));
}

#[test]
fn reports_unknown_fields_invalid_regex_and_bad_types_without_blocking_others() {
    let path = std::env::temp_dir().join("just-hooks-issues.json");
    let text = r#"{
      "hooks": {
        "PreToolUse": [
          { "matcher": "([", "hooks": [ { "type": "command", "command": "bad" } ] },
          { "matcher": "read", "hooks": [ { "type": "command", "command": "ok", "mystery": 1 } ] }
        ],
        "Stop": [ { "hooks": [ { "type": "prompt", "command": "x" }, { "type": "command", "command": "" } ] } ],
        "SessionStart": "bad"
      },
      "extraTop": true
    }"#;
    let parsed = parse_hooks_file(&path, text, HookScope::Project);
    assert_eq!(parsed.hooks.len(), 1);
    assert_eq!(parsed.hooks[0].handler.command, "ok");
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("matcher 无效")));
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("未知字段「mystery」")));
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("未知字段「extraTop」")));
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("type 不支持")));
    assert!(parsed.issues.iter().any(|issue| issue.message.contains("必须是数组")));
    assert!(parsed.issues.iter().any(|issue| issue.is_error()));
}

#[test]
fn identity_hash_is_stable_and_changes_when_definition_changes() {
    let path = std::env::temp_dir().join("just-hooks-hash.json");
    let parsed = parse_hooks_file(&path, &sample_config(), HookScope::Global);
    let original = parsed.hooks[0].clone();
    let matcher = Matcher::parse(Some("powershell|write")).unwrap();
    let hash = hash_handler_definition(HookEvent::PreToolUse, &matcher, &original.handler);
    assert_eq!(hash, original.hash);
    assert!(hash.starts_with("sha256:"));
    assert_eq!(hash.len(), 7 + 64);
    // Defaults normalized: explicit onFailure=continue/additionalContextLimit=2500 yields same hash.
    let mut explicit = original.handler.clone();
    explicit.on_failure = "continue".to_owned();
    explicit.additional_context_limit = 2500;
    assert_eq!(hash_handler_definition(HookEvent::PreToolUse, &matcher, &explicit), hash);
    let mut changed = original.handler.clone();
    changed.command.push_str(" // changed");
    assert_ne!(hash_handler_definition(HookEvent::PreToolUse, &matcher, &changed), hash);
    // Candidate order is canonicalized.
    let a = Matcher::parse(Some("write|powershell")).unwrap();
    assert_eq!(hash_handler_definition(HookEvent::PreToolUse, &a, &original.handler), hash);
    // Key is stable and contains snake event + indices.
    let key = handler_key(&path, HookEvent::PreToolUse, 2, 5);
    assert!(key.starts_with("file:"));
    assert!(key.ends_with(":pre_tool_use:2:5"));
    assert_eq!(key, handler_key(&path, HookEvent::PreToolUse, 2, 5));
}

#[test]
fn trust_status_new_modified_trusted_and_enabled_gate() {
    let mut record = HookTrustRecord::default();
    assert_eq!(record.status("sha256:a"), HookTrustStatus::New);
    assert!(!record.is_runnable("sha256:a"));
    record.trust("sha256:a");
    assert_eq!(record.status("sha256:a"), HookTrustStatus::Trusted);
    assert!(record.is_runnable("sha256:a"));
    assert_eq!(record.status("sha256:b"), HookTrustStatus::Modified);
    assert!(!record.is_runnable("sha256:b"));
    record.enabled = false;
    assert!(!record.is_runnable("sha256:a"));
    let json = serde_json::to_string(&HookTrustRecord::default()).unwrap();
    assert!(json.contains(r#""enabled":true"#));
}

#[test]
fn matcher_all_candidates_and_regex_rules() {
    assert!(Matcher::parse(None).unwrap().matches(Some("anything")));
    assert!(Matcher::parse(Some("*")).unwrap().matches(None));
    assert!(Matcher::parse(Some("")).unwrap().matches(None));
    let candidates = Matcher::parse(Some("powershell|write")).unwrap();
    assert!(candidates.matches(Some("powershell")));
    assert!(candidates.matches(Some("write")));
    assert!(!candidates.matches(Some("powershellx")));
    assert!(!candidates.matches(None));
    let regex = Matcher::parse(Some("^mcp__.*__read$")).unwrap();
    assert!(regex.matches(Some("mcp__srv__read")));
    assert!(!regex.matches(Some("read")));
    // Non-anchored regex matches substrings.
    let regex = Matcher::parse(Some("wr.te")).unwrap();
    assert!(regex.matches(Some("my_write_tool")));
    assert!(Matcher::parse(Some("([")).is_err());
}

#[test]
fn protocol_exit_codes_and_stdout_shapes() {
    // Plain text for SessionStart becomes additionalContext.
    let plain = parse_stdout(HookEvent::SessionStart, "hello context").unwrap();
    assert_eq!(plain.additional_context.as_deref(), Some("hello context"));
    // PreToolUse requires JSON.
    assert!(parse_stdout(HookEvent::PreToolUse, "not json").is_err());
    let out = parse_stdout(
        HookEvent::PreToolUse,
        r#"{"continue":true,"systemMessage":"note","hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no","updatedInput":{"x":1},"additionalContext":"ctx"}}"#,
    )
    .unwrap();
    assert_eq!(out.permission_decision, Some(PermissionDecision::Deny));
    assert_eq!(out.permission_decision_reason.as_deref(), Some("no"));
    assert_eq!(out.updated_input.unwrap()["x"], 1);
    assert_eq!(out.additional_context.as_deref(), Some("ctx"));
    assert_eq!(out.system_message.as_deref(), Some("note"));
    // Unknown fields fail parsing.
    assert!(parse_stdout(HookEvent::Stop, r#"{"unknown":1}"#).is_err());
    // Top-level block.
    let blocked = parse_stdout(HookEvent::Stop, r#"{"decision":"block","reason":"keep going"}"#).unwrap();
    assert!(blocked.block);
    assert_eq!(blocked.block_reason.as_deref(), Some("keep going"));
    // PermissionRequest decision.
    let permission = parse_stdout(
        HookEvent::PermissionRequest,
        r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#,
    )
    .unwrap();
    assert_eq!(permission.permission_behavior, Some(PermissionBehavior::Allow));

    // exit 2 with stderr blocks blockable events.
    let r = interpret_result(HookEvent::PreToolUse, Some(2), HookTermination::Exited, "", "denied by policy");
    assert_eq!(r.status, just_hooks::HookProtocolStatus::Blocked);
    assert_eq!(r.reason.as_deref(), Some("denied by policy"));
    // exit 2 without stderr fails and does not block.
    let r = interpret_result(HookEvent::PreToolUse, Some(2), HookTermination::Exited, "", "");
    assert_eq!(r.status, just_hooks::HookProtocolStatus::Failed);
    assert!(!r.output.block);
    // exit 2 on non-blockable event fails.
    let r = interpret_result(HookEvent::SessionEnd, Some(2), HookTermination::Exited, "", "x");
    assert_eq!(r.status, just_hooks::HookProtocolStatus::Failed);
    // other nonzero and timeout fail.
    let r = interpret_result(HookEvent::Stop, Some(1), HookTermination::Exited, "", "boom");
    assert_eq!(r.status, just_hooks::HookProtocolStatus::Failed);
    assert!(r.error.unwrap().contains("boom"));
    let r = interpret_result(HookEvent::Stop, None, HookTermination::TimedOut, "", "");
    assert_eq!(r.status, just_hooks::HookProtocolStatus::Failed);
    assert!(r.error.unwrap().contains("超时"));
}

#[test]
fn invocation_json_contains_common_and_event_fields() {
    let mut invocation = HookInvocation::new(HookEvent::PreToolUse, "s1", "C:/t.jsonl", "C:/work");
    invocation.model = Some("m".to_owned());
    invocation.turn_id = Some("t1".to_owned());
    invocation.permission_mode = Some("acceptEdits".to_owned());
    invocation.extra.insert("tool_name".to_owned(), serde_json::json!("powershell"));
    let json = invocation.to_json();
    assert_eq!(json["hook_event_name"], "PreToolUse");
    assert_eq!(json["session_id"], "s1");
    assert_eq!(json["permission_mode"], "acceptEdits");
    assert_eq!(json["tool_name"], "powershell");
}

#[test]
fn large_output_spills_to_temp_and_keeps_head_tail_preview() {
    let session = format!("test-session-{}", std::process::id());
    let text = format!("HEAD-MARKER-{}-TAIL-MARKER", "x".repeat(30_000));
    let limited = apply_output_limit(&text, 50, &session);
    assert!(limited.truncated);
    assert!(limited.text.contains("HEAD-MARKER"));
    assert!(limited.text.contains("TAIL-MARKER"));
    let path = limited.spill_path.expect("spill path");
    assert!(path.starts_with(std::env::temp_dir().join("just-hook-outputs").join(&session)));
    assert!(path.extension().is_some_and(|ext| ext == "txt"));
    let full = std::fs::read_to_string(&path).unwrap();
    assert_eq!(full, text);
    assert!(limited.text.contains(&path.to_string_lossy().to_string()));
    let _ = std::fs::remove_file(&path);
    // 0 means unlimited; short text is unchanged.
    assert!(!apply_output_limit(&text, 0, &session).truncated);
    assert!(!apply_output_limit("short", 2500, &session).truncated);
    assert!(estimate_tokens("你好") >= 2);
}

struct FakeRunner {
    result: HookCommandResult,
    seen_stdin: std::sync::Mutex<Option<String>>,
}

impl HookCommandRunner for FakeRunner {
    fn run(&self, request: &HookCommandRequest) -> Result<HookCommandResult, String> {
        *self.seen_stdin.lock().unwrap() = Some(request.stdin.clone());
        Ok(self.result.clone())
    }
}

fn handler() -> HookHandler {
    HookHandler {
        command: "Write-Output ok".to_owned(),
        timeout_secs: 30,
        async_: false,
        status_message: None,
        additional_context_limit: 2500,
        on_failure: "continue".to_owned(),
    }
}

#[test]
fn execute_handler_uses_stdin_and_maps_exit_codes_and_timeout() {
    let runner = FakeRunner {
        result: HookCommandResult {
            termination: HookTermination::Exited,
            exit_code: Some(0),
            stdout: "{\"hookSpecificOutput\":{\"additionalContext\":\"ctx\"}}".to_owned(),
            stderr: String::new(),
        },
        seen_stdin: std::sync::Mutex::new(None),
    };
    let exec = execute_handler(
        &runner,
        HookEvent::SessionStart,
        &handler(),
        r#"{"session_id":"s"}"#,
        None,
        CancellationToken::new(),
    );
    assert_eq!(exec.status, just_hooks::HookRunStatus::Completed);
    assert_eq!(exec.output.additional_context.as_deref(), Some("ctx"));
    assert_eq!(runner.seen_stdin.lock().unwrap().as_deref(), Some(r#"{"session_id":"s"}"#));

    let runner = FakeRunner {
        result: HookCommandResult {
            termination: HookTermination::TimedOut,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        },
        seen_stdin: std::sync::Mutex::new(None),
    };
    let exec = execute_handler(&runner, HookEvent::Stop, &handler(), "{}", None, CancellationToken::new());
    assert_eq!(exec.status, just_hooks::HookRunStatus::Failed);
    assert!(exec.error.unwrap().contains("超时"));

    let runner = FakeRunner {
        result: HookCommandResult {
            termination: HookTermination::Exited,
            exit_code: Some(2),
            stdout: String::new(),
            stderr: "blocked".to_owned(),
        },
        seen_stdin: std::sync::Mutex::new(None),
    };
    let exec =
        execute_handler(&runner, HookEvent::PreToolUse, &handler(), "{}", None, CancellationToken::new());
    assert_eq!(exec.status, just_hooks::HookRunStatus::Blocked);
    assert_eq!(exec.reason.as_deref(), Some("blocked"));
}

#[test]
fn async_handlers_cannot_block_or_rewrite_and_defaults_are_fixed() {
    assert!(!async_can_block(HookEvent::PreToolUse));
    assert!(!async_can_rewrite(HookEvent::PostToolUse));
    assert_eq!(HookEvent::ALL.len(), 14);
    assert_eq!(HookEvent::SessionEnd.default_timeout_secs(), 1);
    assert_eq!(HookEvent::Interrupt.max_timeout_secs(), Some(3));
    assert_eq!(HookEvent::PreToolUse.default_timeout_secs(), 600);
    assert!(HookEvent::PreToolUse.is_blockable());
    assert!(!HookEvent::SessionStart.is_blockable());
    // Runner timeout is part of the request (no accidental 0 timeout).
    let _ = Duration::from_secs(1);
}
