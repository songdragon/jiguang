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
fn signal_and_deadline_stop_the_initial_workspace_scan() {
    use std::{
        fs,
        io::{BufRead, BufReader, Read},
        process::Stdio,
        time::{Duration, Instant},
    };

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir(&root).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let slow_input = root.join("slow-input.bin");
    fs::File::create(&slow_input)
        .unwrap()
        .set_len(16 * 1024 * 1024 * 1024)
        .unwrap();
    let script = directory.path().join("script.json");
    fs::write(
        &script,
        r#"[{"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}},{"action":"finish","message":"finished"}]"#,
    )
    .unwrap();

    for signal in [true, false] {
        let state = directory
            .path()
            .join(if signal { "signal" } else { "deadline" });
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .args(["--workspace"])
                .arg(&root)
                .arg("--data-dir")
                .arg(&state);
            command
        };
        let mut child = cli()
            .args([
                "run",
                "Check the scan",
                "--verify",
                r#"["true"]"#,
                "--fake-script",
            ])
            .arg(&script)
            .args(["--timeout", if signal { "8" } else { "1" }])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut trace = String::new();
        stderr.read_line(&mut trace).unwrap();
        assert!(trace.contains("Task:"), "{trace}");
        if signal {
            std::thread::sleep(Duration::from_millis(150));
        }
        let started = Instant::now();
        if signal {
            assert!(
                Command::new("kill")
                    .args(["-INT", &child.id().to_string()])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        stderr.read_to_string(&mut trace).unwrap();
        let exit = child.wait().unwrap();
        assert_eq!(exit.code(), Some(if signal { 130 } else { 1 }), "{trace}");
        assert!(started.elapsed() < Duration::from_secs(3), "{trace}");
        let expected = if signal {
            "Run cancelled."
        } else {
            "Run time budget exhausted."
        };
        assert!(trace.contains(expected), "{trace}");
        let events = cli().args(["status", "--events"]).output().unwrap();
        assert!(events.status.success());
        let kinds: Vec<_> = String::from_utf8(events.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["kind"].clone())
            .collect();
        assert_eq!(kinds, ["task_created"]);
        eprintln!("{expected} CLI exited in {:?}.", started.elapsed());
    }
    fs::remove_file(slow_input).unwrap();
    for state in ["signal", "deadline"] {
        let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(directory.path().join(state))
            .args(["resume", "--timeout", "5"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{state}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Run outcome: Completed"));
    }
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
    let literal = "ran;literal";
    let marker = workspace.join(literal);
    let outside_marker = directory.path().join("approved-outside-marker");
    let script = directory.path().join("script.json");
    let argv = json!(["touch", literal, outside_marker]);
    let verify = json!(["test", "-f", literal]).to_string();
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
            &verify,
            "--fake-script",
        ])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    assert!(!marker.exists());
    assert!(!outside_marker.exists());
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
    assert!(!outside_marker.exists());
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
    assert!(outside_marker.exists());
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("Verified check-1"));
}
