//! End-to-end proof that --self-check works in CI without any UI environment.

use std::process::Command;

#[test]
fn self_check_process_exits_zero_without_a_window() {
    let output = Command::new(env!("CARGO_BIN_EXE_just-app"))
        .arg("--self-check")
        .output()
        .expect("spawn just-app --self-check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "self-check failed: status={:?} stderr={stderr}", output.status);
    assert!(stdout.contains("just-app self-check: OK"), "unexpected stdout: {stdout}");
}

#[test]
fn help_process_exits_zero() {
    let output =
        Command::new(env!("CARGO_BIN_EXE_just-app")).arg("--help").output().expect("spawn just-app --help");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("--theme light|dark|smoke"));
}
