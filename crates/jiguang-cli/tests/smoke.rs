//! Exercise commands against the built CLI and temporary Git workspaces.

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
fn settles_registered_path_checks_after_the_last_model_step() {
    use serde_json::{Value, json};
    use std::fs;

    let write = |contents: &str, expected: Option<String>| {
        json!({"action":"tool","call":{
            "tool":"write_file", "path":"result.txt", "contents":contents, "expected_sha256":expected
        }})
    };
    let rest = json!({"action":"tool","call":{"tool":"read_file","path":"result.txt"}});
    let repair = write(
        "ready\n",
        Some(jiguang_platform::storage::artifacts::sha256(b"wrong\n")),
    );
    for (state, tool_limit, trigger, turns, contents, check_statuses) in [
        (
            "passing",
            "2",
            "result.txt",
            vec![write("ready\n", None)],
            "ready\n",
            ["ok"].as_slice(),
        ),
        (
            "failing",
            "2",
            "result.txt",
            vec![write("wrong\n", None)],
            "wrong\n",
            ["error"].as_slice(),
        ),
        (
            "tool-limit",
            "1",
            "result.txt",
            vec![write("ready\n", None)],
            "ready\n",
            [].as_slice(),
        ),
        (
            "unrelated",
            "2",
            "other.txt",
            vec![write("ready\n", None)],
            "ready\n",
            [].as_slice(),
        ),
        (
            "stale",
            "4",
            "result.txt",
            vec![write("wrong\n", None), repair],
            "ready\n",
            ["error", "ok"].as_slice(),
        ),
        (
            "current-failure",
            "4",
            "result.txt",
            vec![write("wrong\n", None), rest],
            "wrong\n",
            ["error"].as_slice(),
        ),
    ] {
        let fixture = WorkspaceFixture::new();
        let script = fixture.dir.path().join("write.json");
        let steps = turns.len();
        fs::write(&script, json!(turns).to_string()).unwrap();
        let criterion = json!({
            "id":"behavior", "requirement":"The result contains ready",
            "argv":["grep","-Fx","ready","result.txt"], "after_write":trigger
        });
        let run = fixture
            .command(state)
            .args([
                "run",
                "--profile",
                "baseline",
                "Create the result and check it.",
                "--accept",
                &criterion.to_string(),
                "--max-steps",
                &steps.to_string(),
                "--max-tools",
                tool_limit,
                "--fake-script",
            ])
            .arg(&script)
            .output()
            .unwrap();
        let trace = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(1), "{state}: {trace}\n{stderr}");
        assert!(
            trace.contains("Run outcome: BudgetExhausted"),
            "{state}: {trace}\n{stderr}"
        );
        assert_eq!(
            fs::read_to_string(fixture.dir.path().join("repo/result.txt")).unwrap(),
            contents
        );
        let events = fixture
            .command(state)
            .args(["status", "--events"])
            .output()
            .unwrap();
        assert!(events.status.success());
        let rows: Vec<Value> = String::from_utf8(events.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows.iter()
                .filter(|row| row["kind"] == "model_started")
                .count(),
            steps
        );
        let checks: Vec<_> = rows
            .iter()
            .filter_map(|row| {
                let result = &row["result"];
                (row["kind"] == "tool_finished"
                    && result["verification_evidence"]["criterion_id"] == "behavior")
                    .then(|| result["status"].as_str().unwrap())
            })
            .collect();
        assert_eq!(checks, check_statuses, "{state}: {trace}");
        assert_eq!(
            !trace.contains("Missing acceptance criteria: behavior"),
            check_statuses.last() == Some(&"ok")
        );
    }
}

#[test]
fn automatic_continuation_honors_progress_and_run_limit() {
    let fixture = WorkspaceFixture::new();
    std::fs::write(fixture.dir.path().join("repo/file.txt"), "content\n").unwrap();
    let script = fixture.dir.path().join("read.json");
    let read = |path| serde_json::json!({"tool":"read_file", "path":path});
    let verify = || serde_json::json!({"tool":"verify", "criterion_id":"check-1"});
    let no_change = serde_json::json!({"tool":"apply_patch", "edits":[{
        "path":"file.txt",
        "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"content\n"),
        "old":"content\n",
        "new":"content\n"
    }]});
    for (case, call, check, max_runs, report_count) in [
        ("missing", read("missing.txt"), r#"["true"]"#, "3", 1),
        ("limit", read("file.txt"), r#"["true"]"#, "1", 1),
        ("repeat-read", read("file.txt"), r#"["true"]"#, "3", 2),
        ("repeat-pass", verify(), r#"["true"]"#, "3", 2),
        ("repeat-fail", verify(), r#"["false"]"#, "3", 2),
        ("no-op-write", no_change, r#"["true"]"#, "3", 1),
    ] {
        std::fs::write(
            &script,
            serde_json::json!([{"action":"tool", "call":call}]).to_string(),
        )
        .unwrap();
        let output = fixture
            .command(case)
            .args([
                "run",
                "Inspect the workspace",
                "--verify",
                check,
                "--max-steps",
                "1",
                "--max-runs",
                max_runs,
                "--fake-script",
            ])
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let trace = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            trace.matches("Run outcome: BudgetExhausted").count(),
            report_count,
            "{case}: {trace}"
        );
        if max_runs != "1" {
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains("no new progress"), "{case}: {stderr}");
        }
    }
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
            .args([
                "--timeout",
                if signal { "8" } else { "1" },
                "--max-runs",
                "2",
            ])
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
            "--profile",
            "baseline",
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

#[test]
fn automatic_continuation_keeps_resume_grants_in_the_first_run() {
    let fixture = WorkspaceFixture::new();
    let marker = fixture.dir.path().join("repo/marker");
    let script = fixture.dir.path().join("command.json");
    let argv = serde_json::json!(["touch", "marker"]);
    std::fs::write(
        &script,
        serde_json::json!([{"action":"tool", "call":{"tool":"run_command", "argv":argv}}])
            .to_string(),
    )
    .unwrap();
    let cli = || fixture.command("data");
    let start = cli()
        .args([
            "run",
            "--profile",
            "baseline",
            "Request a command",
            "--verify",
            r#"["true"]"#,
            "--fake-script",
        ])
        .arg(script)
        .output()
        .unwrap();
    assert_eq!(start.status.code(), Some(1));
    assert!(!marker.exists());

    let resumed = cli()
        .args([
            "resume",
            "--allow-command",
            &argv.to_string(),
            "--acknowledge-uncertain",
            "--max-steps",
            "1",
            "--max-runs",
            "2",
        ])
        .output()
        .unwrap();
    assert_eq!(resumed.status.code(), Some(1));
    assert!(marker.exists());
    let trace = String::from_utf8(resumed.stdout).unwrap();
    assert!(trace.contains("Run outcome: BudgetExhausted"), "{trace}");
    assert!(trace.contains("Run outcome: NeedsInput"), "{trace}");
    let status = fixture.status();
    assert_eq!(status["run"]["granted_commands"], serde_json::json!([]));
    assert_eq!(status["run"]["acknowledge_uncertain"], false);
    assert_eq!(status["pending_approval"], argv);
}

#[test]
fn registered_verify_mistaken_for_a_command_recovers_in_the_same_run() {
    let fixture = WorkspaceFixture::new();
    let script = fixture.dir.path().join("verify-via-command.json");
    std::fs::write(
        &script,
        r#"[
            {"action":"tool","call":{"tool":"run_command","argv":["verify","check-1"]}},
            {"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}},
            {"action":"finish","message":"Checked."}
        ]"#,
    )
    .unwrap();

    let output = fixture
        .command("data")
        .args([
            "run",
            "--profile",
            "baseline",
            "Verify once",
            "--verify",
            r#"["true"]"#,
            "--fake-script",
        ])
        .arg(&script)
        .output()
        .unwrap();
    let trace = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{trace}");
    let events = String::from_utf8(output.stderr).unwrap();
    assert!(
        events
            .contains(r#"Call the built-in verify tool directly with {"criterion_id":"check-1"}"#),
        "{events}"
    );
    assert!(trace.contains("Verified check-1"));
    let status = fixture.status();
    assert_eq!(status["outcome"], "completed");
    assert!(status["pending_approval"].is_null());
}

#[test]
fn automatic_continuation_stops_at_an_uncertain_command() {
    let fixture = WorkspaceFixture::new();
    std::fs::write(fixture.dir.path().join("repo/file.txt"), "content\n").unwrap();
    let script = fixture.dir.path().join("sleep.json");
    std::fs::write(
        &script,
        r#"[{"action":"tool","call":{"tool":"read_file","path":"file.txt"}},
            {"action":"tool","call":{"tool":"run_command","argv":["sleep","30"]}}]"#,
    )
    .unwrap();
    let output = fixture
        .command("data")
        .args([
            "run",
            "Read then run an approved command",
            "--verify",
            r#"["true"]"#,
            "--allow-command",
            r#"["sleep","30"]"#,
            "--timeout",
            "3",
            "--max-runs",
            "2",
            "--fake-script",
        ])
        .arg(script)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let trace = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        trace.matches("Run outcome: BudgetExhausted").count(),
        1,
        "{trace}"
    );
    let status = fixture.status();
    assert_eq!(status["pending_operation"]["call"]["tool"], "run_command");
    assert_eq!(status["pending_observation"]["status"], "uncertain");
    assert!(status["run"]["resumed_from"].is_null());
}

#[test]
fn tasks_query_filters_current_goals_before_limiting() {
    let fixture = WorkspaceFixture::new();
    let cli = || fixture.command("data");
    let script = fixture.dir.path().join("verify.json");
    std::fs::write(
        &script,
        r#"[
            {"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}},
            {"action":"finish","message":"Fixture finished."}
        ]"#,
    )
    .unwrap();
    let run = |goal| {
        let output = cli()
            .args(["run", goal, "--verify", r#"["true"]"#, "--fake-script"])
            .arg(&script)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
    };
    let goal = "Update 进度%_ report";
    run("Original goal");
    let revised = cli().args(["revise", "--goal", goal]).output().unwrap();
    assert!(revised.status.success(), "{:?}", revised);
    run("Newer 进度AB report");

    let search = |query| {
        let output = cli()
            .args(["tasks", "--json", "--limit", "1", "--query", query])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout).unwrap()
    };
    let matches = search("进度%_");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["goal"], goal);
    assert_eq!(matches[0]["revision"], 2);
    assert!(search("Original goal").is_empty());
    assert!(search("update").is_empty());
    let blank = cli()
        .args(["tasks", "--query", " \t\u{3000}"])
        .output()
        .unwrap();
    assert_eq!(blank.status.code(), Some(2));
}

struct WorkspaceFixture {
    dir: tempfile::TempDir,
}

impl WorkspaceFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q", "repo"])
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success()
        );
        Self { dir }
    }

    fn command(&self, state: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(self.dir.path().join("repo"))
            .arg("--data-dir")
            .arg(self.dir.path().join(state));
        command
    }

    fn status(&self) -> serde_json::Value {
        let output = self
            .command("data")
            .args(["status", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        serde_json::from_slice(&output.stdout).unwrap()
    }
}
