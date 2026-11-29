//! Run both demo scripts through the installed command's entry point.

use std::process::Command;

#[test]
fn demo_completes_after_verification() {
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("demo")
        .output()
        .expect("start the demo");
    assert!(output.status.success());
    let trace = String::from_utf8(output.stdout).expect("UTF-8 trace");
    assert!(trace.contains("Fixture contents match the expected change."));
    assert!(trace.contains("Run outcome: Completed"));
}

#[test]
fn demo_early_stop_reports_the_missing_check() {
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .args(["demo", "--early-stop"])
        .output()
        .expect("start the early-stop demo");
    assert_eq!(output.status.code(), Some(1));
    let trace = String::from_utf8(output.stdout).expect("UTF-8 trace");
    assert!(trace.contains("Run outcome: Blocked"));
    assert!(trace.contains("Missing acceptance criteria: verify-boundary"));
}

#[test]
fn exact_command_approval_is_required_before_the_process_starts() {
    use serde_json::json;
    use std::fs;

    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("repo");
    fs::create_dir(&workspace).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&workspace)
            .status()
            .unwrap()
            .success()
    );
    let marker = workspace.join("ran");
    let script = directory.path().join("script.json");
    let argv = json!(["touch", "ran"]);
    fs::write(
        &script,
        json!([
            {"action": "tool", "call": {"tool": "run_command", "argv": argv}},
            {"action": "tool", "call": {"tool": "verify", "criterion_id": "check-1"}},
            {"action": "finish", "message": "Checked the approved command."}
        ])
        .to_string(),
    )
    .unwrap();
    let data = directory.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&workspace)
            .arg("--data-dir")
            .arg(&data);
        command
    };

    let run = cli()
        .args([
            "run",
            "Create the marker",
            "--verify",
            r#"["test","-f","ran"]"#,
            "--fake-script",
        ])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    assert!(!marker.exists());
    let status = cli().args(["status", "--json"]).output().unwrap();
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["outcome"], "needs_input");
    assert_eq!(status["pending_approval"], argv);

    let different = cli()
        .args(["resume", "--allow-command", r#"["touch","other"]"#])
        .output()
        .unwrap();
    assert_eq!(different.status.code(), Some(1));
    assert!(!marker.exists());
    assert!(!workspace.join("other").exists());

    let resumed = cli()
        .args(["resume", "--allow-command", &argv.to_string()])
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(marker.exists());
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("Verified check-1"));
}
