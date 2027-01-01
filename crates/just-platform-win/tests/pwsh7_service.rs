mod common;

use common::{is_process_alive, ps_string_literal, read_pids_until, wait_until_gone, TempDir};
use just_platform_win::{
    discover_pwsh7, CancellationToken, DiscoveryOutcome, DiscoverySource, ExecuteRequest, PwshService,
    Termination,
};
use std::time::{Duration, Instant};

#[test]
fn discovers_installed_pwsh_7_6_7() {
    let outcome = discover_pwsh7(None);
    let install = outcome.install().unwrap_or_else(|| panic!("no pwsh7 found: {outcome:?}"));
    println!("JA-04-EVIDENCE discover: {install}");
    assert_eq!(install.version().to_string(), "7.6.7");
    assert_eq!(install.version().major, 7);
    assert!(install.path().is_file());
    assert!(install.path().to_string_lossy().to_lowercase().ends_with("pwsh.exe"));
    assert!(matches!(install.source(), DiscoverySource::Path | DiscoverySource::ProgramFiles));
}

#[test]
fn override_missing_returns_missing_without_falling_back_to_path() {
    let dir = TempDir::new("missing-override");
    let missing = dir.path().join("no-such").join("pwsh.exe");
    let outcome = discover_pwsh7(Some(&missing));
    match &outcome {
        DiscoveryOutcome::Missing(report) => {
            assert_eq!(report.attempts.len(), 1);
            assert_eq!(report.attempts[0].source, DiscoverySource::ExplicitOverride);
            assert_eq!(report.attempts[0].path, missing);
        }
        other => panic!("expected Missing, got {other:?}"),
    }
    assert!(outcome.install().is_none());
    assert!(PwshService::discover(Some(&missing)).is_err());
}

#[test]
fn windows_powershell_5_1_path_is_not_accepted() {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let powershell_51 = std::path::Path::new(&system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if powershell_51.exists() {
        let outcome = discover_pwsh7(Some(&powershell_51));
        assert!(matches!(outcome, DiscoveryOutcome::Invalid(_)));
        println!("JA-04-EVIDENCE powershell.exe rejected: {outcome:?}");
    }
}

#[test]
fn executes_script_with_utf8_output_exit_code_and_duration() {
    let service = PwshService::discover(None).expect("discover pwsh7");
    let script = concat!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n",
        "$OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n",
        "Write-Output \"你好，世界\"\n",
        "[Console]::Error.WriteLine(\"警告：中文错误\")\n",
        "exit 7"
    );
    let result = service.execute(&ExecuteRequest::new(script)).expect("execute");
    println!(
        "JA-04-EVIDENCE execute: exit={:?} duration={:?} stdout={:?} stderr={:?}",
        result.exit_code, result.duration, result.stdout.text, result.stderr.text
    );
    assert_eq!(result.termination, Termination::Exited);
    assert_eq!(result.exit_code, Some(7));
    assert!(result.stdout.text.contains("你好，世界"));
    assert!(result.stderr.text.contains("警告：中文错误"));
    assert!(result.duration > Duration::ZERO);
    assert!(result.process_id.is_some());
    assert!(!result.success());
}

#[test]
fn param_block_script_semantics_are_preserved() {
    let service = PwshService::discover(None).expect("discover pwsh7");
    let script = r#"param([string]$Name)
Write-Output "NAME=[$Name]""#;
    let result = service.execute(&ExecuteRequest::new(script)).expect("execute");
    assert_eq!(result.termination, Termination::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout.text.trim(), "NAME=[]");
    assert!(result.stderr.text.trim().is_empty(), "stderr={:?}", result.stderr.text);
    println!("JA-04-EVIDENCE param block: {:?}", result.stdout.text);
}

#[test]
fn using_namespace_script_semantics_are_preserved() {
    let service = PwshService::discover(None).expect("discover pwsh7");
    let script = r#"using namespace System.IO
[Console]::Out.WriteLine([Path]::Combine('a','b'))"#;
    let result = service.execute(&ExecuteRequest::new(script)).expect("execute");
    assert_eq!(result.termination, Termination::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout.text.trim(), r"a\b");
    assert!(!result.stderr.text.contains("ParserError"));
    println!("JA-04-EVIDENCE using namespace: {:?}", result.stdout.text);
}

#[test]
fn working_directory_supports_chinese_path() {
    let dir = TempDir::new("working-dir");
    let chinese_dir = dir.path().join("中文 目录");
    std::fs::create_dir_all(&chinese_dir).unwrap();
    let service = PwshService::discover(None).expect("discover pwsh7");
    let result = service
        .execute(&ExecuteRequest::new("(Get-Location).Path").with_working_directory(&chinese_dir))
        .expect("execute");
    assert_eq!(result.exit_code, Some(0));
    let got = result.stdout.text.trim().replace('/', "\\");
    let expected = chinese_dir.to_string_lossy().replace('/', "\\");
    assert!(got.eq_ignore_ascii_case(&expected), "got={got} expected={expected}");
    println!("JA-04-EVIDENCE working-directory: {got}");
}

#[test]
fn large_output_is_bounded_and_has_a_complete_truncation_notice() {
    let service = PwshService::discover(None).expect("discover pwsh7");
    let script = concat!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n",
        "[Console]::Out.Write('甲' * 20000)\n",
        "[Console]::Error.Write('乙' * 20000)\n",
        "exit 0"
    );
    let result = service.execute(&ExecuteRequest::new(script).with_max_output_bytes(1024)).expect("execute");
    println!(
        "JA-04-EVIDENCE truncated: total={} captured={} truncated={}",
        result.stdout.total_bytes, result.stdout.captured_bytes, result.stdout.truncated
    );
    assert!(result.stdout.truncated);
    assert!(result.stderr.truncated);
    assert!(result.stdout.captured_bytes <= 1024);
    assert!(result.stdout.total_bytes >= 20_000);
    assert!(result.stdout.text.contains("输出已截断"));
    assert!(result.stdout.text.contains(&format!("共 {} 字节", result.stdout.total_bytes)));
    assert!(!result.stdout.text.contains('\u{FFFD}'));
    assert!(result.stderr.text.contains("输出已截断"));
}

#[test]
fn stdin_is_written_and_closed_for_hook_json_input() {
    let service = PwshService::discover(None).expect("discover pwsh7");
    let input = r#"{"session_id":"s1","tool_input":{"command":"ls"}}"#;
    let result = service
        .execute(&ExecuteRequest::new("[Console]::In.ReadToEnd()").with_stdin(input))
        .expect("execute with stdin");
    assert_eq!(result.termination, Termination::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout.text.trim(), input);
    assert!(result.stderr.text.trim().is_empty(), "stderr={:?}", result.stderr.text);
}

fn process_tree_script(pid_file: &std::path::Path) -> String {
    let literal = ps_string_literal(&pid_file.to_string_lossy());
    format!(
        concat!(
            "$psi = [System.Diagnostics.ProcessStartInfo]::new()\n",
            "$psi.FileName = (Join-Path $PSHOME 'pwsh.exe')\n",
            "$psi.Arguments = '-NoLogo -NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 30\"'\n",
            "$psi.UseShellExecute = $false\n",
            "$psi.CreateNoWindow = $true\n",
            "$child = [System.Diagnostics.Process]::Start($psi)\n",
            "[System.IO.File]::WriteAllText({0}, $PID.ToString() + [Environment]::NewLine + $child.Id.ToString())\n",
            "Start-Sleep -Seconds 30\n"
        ),
        literal
    )
}

#[test]
fn timeout_kills_the_whole_process_tree() {
    let dir = TempDir::new("timeout-tree");
    let pid_file = dir.path().join("pids.txt");
    let service = PwshService::discover(None).expect("discover pwsh7");
    let request = ExecuteRequest::new(process_tree_script(&pid_file)).with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let result = service.execute(&request).expect("execute");
    let elapsed = started.elapsed();
    let pids = read_pids_until(&pid_file, Duration::from_secs(1));
    println!(
        "JA-04-EVIDENCE timeout: latency={:?} pids={:?} termination={:?}",
        elapsed, pids, result.termination
    );
    assert_eq!(result.termination, Termination::TimedOut);
    assert!(result.exit_code.is_none());
    assert_eq!(Some(pids[0]), result.process_id);
    let gone = wait_until_gone(&pids, Duration::from_secs(3));
    println!("JA-04-EVIDENCE timeout: pids gone in {gone:?} after execute returned");
    assert!(elapsed < Duration::from_secs(15));
    assert!(!is_process_alive(pids[0]));
    assert!(!is_process_alive(pids[1]));
}

#[test]
fn cancellation_kills_the_whole_process_tree_within_three_seconds() {
    let dir = TempDir::new("cancel-tree");
    let pid_file = dir.path().join("pids.txt");
    let service = PwshService::discover(None).expect("discover pwsh7");
    let token = CancellationToken::new();
    let request = ExecuteRequest::new(process_tree_script(&pid_file)).with_cancellation(token.clone());
    let worker = std::thread::spawn(move || service.execute(&request));
    let pids = read_pids_until(&pid_file, Duration::from_secs(20));
    let cancel_started = Instant::now();
    token.cancel();
    let result = worker.join().expect("worker panicked").expect("execute");
    let after_cancel = cancel_started.elapsed();
    let gone = wait_until_gone(&pids, Duration::from_secs(3));
    let total = cancel_started.elapsed();
    println!(
        "JA-04-EVIDENCE cancel: pids={:?} after_cancel={:?} gone={:?} total={:?} termination={:?}",
        pids, after_cancel, gone, total, result.termination
    );
    assert_eq!(result.termination, Termination::Cancelled);
    assert!(result.exit_code.is_none());
    assert!(total < Duration::from_secs(3), "cancel took {total:?}");
    assert!(!is_process_alive(pids[0]));
    assert!(!is_process_alive(pids[1]));
}

#[test]
fn already_cancelled_request_does_not_start_a_process() {
    let token = CancellationToken::new();
    token.cancel();
    let service = PwshService::discover(None).expect("discover pwsh7");
    let result = service
        .execute(&ExecuteRequest::new("Start-Sleep -Seconds 30").with_cancellation(token))
        .expect("execute");
    assert_eq!(result.termination, Termination::Cancelled);
    assert!(result.process_id.is_none());
}
