use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

struct Fixture {
    directory: tempfile::TempDir,
    workspace: PathBuf,
    script: PathBuf,
}

impl Fixture {
    fn new(initial: &str) -> Self {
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
        fs::write(workspace.join("app.py"), initial).unwrap();
        let script = directory.path().join("fake.json");
        Self {
            directory,
            workspace,
            script,
        }
    }

    fn acceptance(&self, filename: &str, expected: &str) -> String {
        let target = self.directory.path().join(filename);
        fs::write(&target, expected).unwrap();
        json!({"id":"behavior", "requirement":"The fixture has the requested behavior",
            "argv":["cmp", "app.py", target]})
        .to_string()
    }

    fn cli(&self) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        cli.arg("--workspace")
            .arg(&self.workspace)
            .arg("--data-dir")
            .arg(self.directory.path().join("state"));
        cli
    }

    fn run(&self, arguments: &[&str], actions: &[Value], code: i32) -> Value {
        let mut turns = actions.to_vec();
        turns.extend((0..3).map(|_| json!({"action":"finish","message":"The task is done."})));
        fs::write(&self.script, serde_json::to_vec(&turns).unwrap()).unwrap();
        let p = self
            .cli()
            .args(arguments)
            .arg("--fake-script")
            .arg(&self.script)
            .output()
            .unwrap();
        assert_eq!(
            p.status.code(),
            Some(code),
            "{}\n{}",
            String::from_utf8_lossy(&p.stdout),
            String::from_utf8_lossy(&p.stderr)
        );
        self.status()
    }

    fn status(&self) -> Value {
        let p = self.cli().args(["status", "--json"]).output().unwrap();
        assert!(p.status.success(), "{}", String::from_utf8_lossy(&p.stderr));
        serde_json::from_slice(&p.stdout).unwrap()
    }
}

fn verify(id: &str) -> Value {
    json!({"action":"tool","call":{"tool":"verify","criterion_id":id}})
}

fn rejection_contains(event: &serde_json::Value, expected: &str) -> bool {
    event["tool_rejection"]["batch"]["calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|call| call["diagnostics"].as_array())
        .flatten()
        .any(|diagnostic| {
            diagnostic["message"]
                .as_str()
                .is_some_and(|message| message.contains(expected))
        })
}

#[test]
fn baseline_v2_rechecks_a_real_behavior_failure_after_the_repair() {
    use jiguang_platform::storage::artifacts::sha256;

    let fixture = Fixture::new("unused\n");
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"behavior-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    let template = |value: &str| {
        format!(
            "pub fn value() -> u32 {{ {value} }}\n#[test]\nfn expected_value() {{ assert_eq!(value(), 3); }}\n"
        )
    };
    fs::write(fixture.workspace.join("src/lib.rs"), template("1")).unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&fixture.workspace)
            .status()
            .unwrap()
            .success()
    );
    let command = json!([
        "cargo",
        "test",
        "--locked",
        "--offline",
        "--target-dir",
        fixture.directory.path().join("rust-target"),
        "expected_value"
    ]);
    let check =
        json!({"id":"value", "kind":"behavior", "requirement":"value() returns 3", "argv":command})
            .to_string();
    let patch = |old: &str, new: &str| {
        json!({"action":"tool","call":{"tool":"apply_patch","edits":[{
            "path":"src/lib.rs", "expected_sha256":sha256(template(old).as_bytes()),
            "old":format!("{{ {old} }}"), "new":format!("{{ {new} }}"),
        }]}})
    };
    let actions = [patch("1", "2"), patch("2", "3")];
    let report = fixture.run(
        &[
            "run",
            "Use `src/lib.rs` to return 3",
            "--profile",
            "baseline-v2",
            "--accept",
            &check,
        ],
        &actions,
        0,
    );
    assert_eq!(report["outcome"], "completed");
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let rows = String::from_utf8(events.stdout).unwrap();
    let checks: Vec<_> = rows
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|row| {
            let evidence = row["result"].get("verification_evidence")?;
            assert_eq!(evidence["criterion_id"], "value");
            Some((
                evidence["exit_code"].as_i64().unwrap(),
                evidence["before"]["fingerprint"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ))
        })
        .collect();
    assert_eq!(
        checks.iter().map(|(exit, _)| *exit).collect::<Vec<_>>(),
        [101, 0]
    );
    assert_ne!(checks[0].1, checks[1].1);
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("src/lib.rs")).unwrap(),
        template("3")
    );
}

fn plan_call(initial: &str, gap: Value) -> Value {
    json!({"tool":"plan_change","plan":{
        "behavior":"The public value matches the registered expectation.",
        "entrypoint":"app.py",
        "paths":["app.py", "helper.py"],
        "criterion_id":"behavior",
        "evidence":[{"path":"app.py","sha256":jiguang_platform::storage::artifacts::sha256(initial.as_bytes()),
            "symbol":"entrypoint"}],
        "gap":gap
    }})
}

fn tool_action(call: Value) -> Value {
    json!({"action":"tool","call":call})
}

fn tool_actions(calls: &[Value]) -> Value {
    json!({"action":"tool_batch","calls":calls.iter().map(|call| json!({"call":call})).collect::<Vec<_>>()})
}

fn patch_call(base: &str, old: &str, new: &str) -> Value {
    json!({"tool":"apply_patch","edits":[{"path":"app.py",
        "expected_sha256":jiguang_platform::storage::artifacts::sha256(base.as_bytes()),"old":old,"new":new}]})
}

fn plan_events(fixture: &Fixture) -> Vec<Value> {
    let output = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn a_registered_pass_does_not_erase_a_refused_edit() {
    let f = Fixture::new("valid old\n");
    let spec = f.directory.path().join("project.json");
    fs::write(&spec, json!({"version":1,"objective":"Replace value","behaviors":[
        {"id":"entry","paths":["app.py"],"requirement":"valid prefix","decision":"compatibility","argv":["/usr/bin/grep","^valid","app.py"]}
    ]}).to_string()).unwrap();
    assert!(
        f.cli()
            .args(["project", "register"])
            .arg(&spec)
            .status()
            .unwrap()
            .success()
    );
    let read = tool_action(json!({"tool":"read_file","path":"app.py"}));
    let failed = f.run(
        &["run", "Replace old with new", "--project", "entry"],
        &[
            read.clone(),
            tool_action(
                json!({"tool":"write_file","path":"app.py","contents":"valid new\n",
        "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"valid old\n")}),
            ),
            verify("entry"),
        ],
        1,
    );
    assert_eq!(failed["outcome"], "blocked");
    assert_eq!(
        fs::read_to_string(f.workspace.join("app.py")).unwrap(),
        "valid old\n"
    );
    assert_eq!(
        f.cli().args(["project", "gate"]).status().unwrap().code(),
        Some(1)
    );
    assert!(
        f.cli()
            .args(["project", "verify"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        f.cli().args(["project", "gate"]).status().unwrap().code(),
        Some(1)
    );
    let repaired = f.run(
        &["resume"],
        &[
            read,
            tool_action(patch_call("valid old\n", "old", "new")),
            verify("entry"),
        ],
        0,
    );
    assert_eq!(repaired["outcome"], "completed");
    assert!(
        f.cli()
            .args(["project", "gate"])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn rejected_write_cannot_pass_on_a_generic_check_and_can_be_repaired() {
    let fixture = Fixture::new("");
    let rejected = tool_action(
        json!({"tool":"write_file","path":"app.py","contents":"answer = 42",
        "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"")}),
    );
    let read = tool_action(json!({"tool":"read_file","path":"app.py"}));
    let weak_check = r#"["test","-f","app.py"]"#;
    let failed = fixture.run(
        &["run", "Initialize the module", "--verify", weak_check],
        &[read.clone(), rejected, verify("check-1")],
        1,
    );
    assert_eq!(failed["outcome"], "blocked");
    assert!(
        failed["report"]["message"]
            .as_str()
            .unwrap()
            .contains("confirmed repair")
    );
    assert_eq!(fs::read(fixture.workspace.join("app.py")).unwrap(), b"");
    let repaired = fixture.run(
        &["resume"],
        &[
            read,
            tool_action(patch_call("", "", "answer = 42")),
            verify("check-1"),
        ],
        0,
    );
    assert_eq!(repaired["outcome"], "completed");
    assert_eq!(
        fs::read(fixture.workspace.join("app.py")).unwrap(),
        b"answer = 42"
    );
}

#[test]
fn changing_the_caller_does_not_resolve_a_rejected_edit_to_an_observed_module() {
    let fixture = Fixture::new("value = 1");
    fs::write(fixture.workspace.join("units.py"), "").unwrap();
    let failure = fixture.run(
        &[
            "run",
            "Move the value into units",
            "--verify",
            r#"["test","-f","app.py"]"#,
        ],
        &[
            tool_action(json!({"tool":"read_file","path":"units.py"})),
            tool_action(
                json!({"tool":"write_file","path":"units.py","contents":"value = 1",
                "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"")}),
            ),
            tool_action(json!({"tool":"read_file","path":"app.py"})),
            tool_action(patch_call(
                "value = 1",
                "value = 1",
                "from units import value",
            )),
            verify("check-1"),
        ],
        1,
    );
    assert_eq!(failure["outcome"], "blocked");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "from units import value"
    );
}

#[test]
fn adaptive_default_validates_the_first_slice_with_multiple_registered_checks() {
    let original = "value = 1\n";
    let fixture = Fixture::new(original);
    let behavior = fixture.acceptance("expected", "value = 3\n");
    let audit = behavior.replace("\"behavior\"", "\"audit\"");
    fixture.run(
        &[
            "run",
            "Change the value to three",
            "--accept",
            &behavior,
            "--accept",
            &audit,
        ],
        &[
            tool_action(json!({"tool":"read_file","path":"app.py"})),
            tool_action(patch_call(original, "value = 1", "value = 3")),
            verify("audit"),
        ],
        0,
    );
    let events = plan_events(&fixture);
    let calls: Vec<_> = events
        .iter()
        .filter_map(|event| event.get("intent"))
        .map(|intent| &intent["call"])
        .collect();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["tool"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["read_file", "apply_patch", "verify", "verify"]
    );
    assert_eq!(calls[2]["criterion_id"], "behavior");
    assert_eq!(calls[3]["criterion_id"], "audit");
    let verification = events
        .iter()
        .filter_map(|event| event["result"].get("verification_evidence"));
    assert!(
        verification
            .into_iter()
            .all(|proof| proof["exit_code"] == 0)
    );
    assert!(
        events
            .iter()
            .any(|event| event["kind"] == "completion_evaluated" && event["missing"] == json!([]))
    );
}

#[test]
fn adaptive_rejects_unbound_and_stale_source_then_uses_actual_check_feedback() {
    let original = "value = 1\n";
    let intermediate = "value = 2\n";
    let fixture = Fixture::new(original);
    let behavior = fixture.acceptance("expected", "value = 3\n");
    fixture.run(
        &["run", "Change the value to three", "--accept", &behavior],
        &[
            tool_action(patch_call(original, "value = 1", "value = 3")),
            tool_action(json!({"tool":"read_file","path":"app.py"})),
            tool_action(patch_call(original, "value = 1", "value = 2")),
            tool_action(patch_call(original, "value = 2", "value = 3")),
            tool_action(patch_call(intermediate, "value = 2", "value = 3")),
            tool_action(json!({"tool":"read_file","path":"app.py"})),
            tool_action(patch_call(intermediate, "value = 2", "value = 3")),
        ],
        0,
    );
    let events = plan_events(&fixture);
    assert_eq!(
        events
            .iter()
            .filter(|event| rejection_contains(event, "use that read's SHA-256"))
            .count(),
        3
    );
    let results: Vec<_> = events
        .iter()
        .filter_map(|event| event["result"].get("verification_evidence"))
        .map(|proof| proof["exit_code"].as_i64().unwrap())
        .collect();
    assert_eq!(results, [1, 0]);
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "value = 3\n"
    );
}

#[test]
fn adaptive_verified_resume_keeps_the_snapshot_and_denies_further_writes() {
    let original = "value = 1\n";
    let changed = "value = 3\n";
    let fixture = Fixture::new(original);
    let behavior = fixture.acceptance("expected", changed);
    let stopped = fixture.run(
        &[
            "run",
            "Change the value to three",
            "--accept",
            &behavior,
            "--max-steps",
            "2",
        ],
        &[
            tool_action(json!({"tool":"read_file","path":"app.py"})),
            tool_action(patch_call(original, "value = 1", "value = 3")),
        ],
        1,
    );
    assert_eq!(stopped["outcome"], "budget_exhausted");
    assert_eq!(
        stopped["report"]["verified_checks"][0]["criterion_id"],
        "behavior"
    );
    let completed = fixture.run(
        &["resume", "--max-steps", "3"],
        &[
            tool_action(patch_call(changed, "value = 3", "value = 4")),
            json!({"action":"finish","message":r#"{"outcome":"finish","message":"Verified result."}"#}),
        ],
        0,
    );
    assert_eq!(completed["report"]["tools"], 0);
    assert_eq!(
        completed["report"]["workspace_snapshot"],
        stopped["report"]["workspace_snapshot"]
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        changed
    );
}

#[test]
fn adaptive_preserves_exact_command_authority() {
    let authorized = r#"["touch","approved-marker"]"#;
    let fixture = Fixture::new("value = 1\n");
    let denied = fixture.run(
        &[
            "run",
            "Exercise the scoped grant",
            "--verify",
            r#"["true"]"#,
            "--allow-command",
            authorized,
        ],
        &[tool_action(
            json!({"tool":"run_command","argv":["touch","other-marker"]}),
        )],
        1,
    );
    assert_eq!(denied["outcome"], "needs_input");
    assert_eq!(denied["pending_approval"], json!(["touch", "other-marker"]));
    assert!(!fixture.workspace.join("other-marker").exists());
    assert!(!fixture.workspace.join("approved-marker").exists());
}

#[test]
fn baseline_v3_scopes_exploration_and_rechecks_the_selected_failure() {
    let initial = "# entrypoint\nvalue = 1\n";
    let fixture = Fixture::new(initial);
    let gap = json!({"path":"app.py","start_line":2,"end_line":2,"symbol":"value","question":"Find the current value"});
    let check = fixture.acceptance("wanted", "# entrypoint\nvalue = 3\n");
    let actions = [
        tool_action(json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":1})),
        tool_action(plan_call(initial, gap)),
        tool_action(json!({"tool":"search","query":"value","path":null})),
        tool_action(json!({"tool":"read_file","path":"app.py","start_line":2,"end_line":2})),
        tool_action(patch_call(initial, "value = 1", "value = 2")),
        verify("behavior"),
        tool_action(patch_call(
            "# entrypoint\nvalue = 2\n",
            "value = 2",
            "value = 3",
        )),
    ];
    let status = fixture.run(
        &[
            "run",
            "Set the public value",
            "--profile",
            "baseline-v3",
            "--accept",
            &check,
        ],
        &actions,
        0,
    );
    assert_eq!(status["outcome"], "completed");
    let events = plan_events(&fixture);
    assert!(
        events
            .iter()
            .any(|row| { rejection_contains(row, "declared missing source") })
    );
    assert!(
        events
            .iter()
            .any(|row| { rejection_contains(row, "already failed on this snapshot") })
    );
    let checks: Vec<_> = events
        .iter()
        .filter_map(|row| row["result"].get("verification_evidence"))
        .collect();
    assert_eq!(
        checks
            .iter()
            .map(|proof| proof["exit_code"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 0]
    );
    assert!(
        checks
            .iter()
            .all(|proof| proof["criterion_id"] == "behavior")
    );
    assert_ne!(checks[0]["before"], checks[1]["before"]);
    assert_eq!(checks[1]["after"], status["report"]["workspace_snapshot"]);
}

#[test]
fn baseline_v3_requires_a_connected_creation_and_checks_the_last_model_turn() {
    let initial = "# entrypoint\nvalue = 1\n";
    let fixture = Fixture::new(initial);
    let check = fixture.acceptance("wanted", "# entrypoint\nfrom helper import value\n");
    let helper = json!({"tool":"write_file","path":"helper.py","contents":"value = 3\n","expected_sha256":null});
    let actions = [
        tool_action(json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":2})),
        tool_actions(&[plan_call(initial, Value::Null), helper.clone()]),
        tool_actions(&[
            plan_call(initial, Value::Null),
            patch_call(initial, "value = 1", "from helper import value"),
            helper,
        ]),
    ];
    let status = fixture.run(
        &[
            "run",
            "Connect the new helper",
            "--profile",
            "baseline-v3",
            "--accept",
            &check,
            "--max-steps",
            "3",
        ],
        &actions,
        1,
    );
    assert_eq!(status["outcome"], "budget_exhausted");
    assert_eq!(
        status["report"]["verified_checks"][0]["criterion_id"],
        "behavior"
    );
    let events = plan_events(&fixture);
    assert!(
        events
            .iter()
            .any(|row| { rejection_contains(row, "Connect new files") })
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row["intent"]["call"]["tool"] == "plan_change")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("helper.py")).unwrap(),
        "value = 3\n"
    );
}

#[test]
fn baseline_v3_preserves_a_slot_for_local_verification_before_writing() {
    let initial = "# entrypoint\nvalue = 1\n";
    let fixture = Fixture::new(initial);
    let check = fixture.acceptance("wanted", "# entrypoint\nvalue = 3\n");
    let patch = tool_action(patch_call(initial, "value = 1", "value = 3"));
    let status = fixture.run(
        &[
            "run",
            "Set the public value",
            "--profile",
            "baseline-v3",
            "--accept",
            &check,
            "--max-tools",
            "1",
            "--max-steps",
            "1",
        ],
        &[patch],
        1,
    );
    assert_ne!(status["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        initial
    );
    assert!(
        plan_events(&fixture)
            .iter()
            .any(|row| { rejection_contains(row, "leave one local tool slot") })
    );
}

#[test]
fn baseline_v3_restores_a_settled_plan_without_new_discovery() {
    let initial = "# entrypoint\nvalue = 1\n";
    let fixture = Fixture::new(initial);
    let check = fixture.acceptance("wanted", "# entrypoint\nvalue = 3\n");
    let initial_status = fixture.run(
        &[
            "run",
            "Set the public value",
            "--profile",
            "baseline-v3",
            "--accept",
            &check,
        ],
        &[
            tool_action(json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":2})),
            tool_action(plan_call(initial, Value::Null)),
            json!({"action":"needs_input","message":"Pause after saving the plan."}),
        ],
        1,
    );
    assert_eq!(initial_status["outcome"], "needs_input");
    let after = fixture.run(
        &["resume", "--profile", "baseline-v3"],
        &[tool_action(patch_call(initial, "value = 1", "value = 3"))],
        0,
    );
    assert_eq!(after["outcome"], "completed");
    let events = plan_events(&fixture);
    assert_eq!(
        events
            .iter()
            .filter(|row| row["intent"]["call"]["tool"] == "plan_change")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row["intent"]["call"]["tool"] == "read_file")
            .count(),
        1
    );
    let plan = events
        .iter()
        .find(|row| row["intent"]["call"]["tool"] == "plan_change")
        .unwrap();
    assert_eq!(plan["intent"]["call"]["plan"]["criterion_id"], "behavior");
}

#[test]
fn baseline_v3_rejects_a_forged_anchor_before_an_edit() {
    let initial = "# entrypoint\nvalue = 1\n";
    let fixture = Fixture::new(initial);
    let check = fixture.acceptance("wanted", initial);
    let mut plan = plan_call(initial, Value::Null);
    plan["plan"]["evidence"][0]["symbol"] = json!("unobserved text");
    let outcome = fixture.run(
        &[
            "run",
            "Set the public value",
            "--profile",
            "baseline-v3",
            "--accept",
            &check,
            "--max-steps",
            "2",
        ],
        &[
            tool_action(json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":2})),
            tool_actions(&[plan, patch_call(initial, "value = 1", "value = 3")]),
        ],
        1,
    );
    assert_ne!(outcome["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        initial
    );
    assert!(
        plan_events(&fixture)
            .iter()
            .any(|row| { rejection_contains(row, "Cite current read_file evidence") })
    );
}

#[test]
fn resumed_formatter_requires_every_diagnosed_file_to_be_granted() {
    let fixture = Fixture::new("unchanged\n");
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"format-closeout\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    let library = "mod helper;\npub fn value( )->i32{helper::value()}\n";
    let helper = "pub fn value( )->i32{42}\n";
    let create = |path: &str, contents: &str| {
        json!({"action":"tool","call":{"tool":"write_file","path":path,
            "contents":contents,"expected_sha256":null}})
    };
    fixture.run(
        &[
            "run",
            "Create src/lib.rs and src/helper.rs",
            "--accept",
            r#"{"id":"format","requirement":"Rust source is formatted","argv":["cargo","fmt","--all","--","--check"]}"#,
        ],
        &[
            create("src/lib.rs", library),
            create("src/helper.rs", helper),
            verify("format"),
        ],
        1,
    );

    let lib_grant =
        r#"["rustfmt","--edition","2024","--config","skip_children=true","src/lib.rs"]"#;
    let helper_grant =
        r#"["rustfmt","--edition","2024","--config","skip_children=true","src/helper.rs"]"#;
    fixture.run(
        &[
            "resume",
            "--format-on-closeout",
            "format",
            "--allow-command",
            lib_grant,
            "--max-steps",
            "1",
        ],
        &[],
        1,
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("src/lib.rs")).unwrap(),
        library
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("src/helper.rs")).unwrap(),
        helper
    );

    fixture.run(
        &[
            "resume",
            "--format-on-closeout",
            "format",
            "--allow-command",
            lib_grant,
            "--allow-command",
            helper_grant,
            "--max-steps",
            "1",
        ],
        &[],
        0,
    );
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let rows: Vec<Value> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let start = rows
        .iter()
        .rposition(|row| row["kind"] == "run_started")
        .unwrap();
    let current = &rows[start..];
    assert!(current.iter().all(|row| row["kind"] != "model_started"));
    let formatters: Vec<_> = current
        .iter()
        .filter_map(|row| row["intent"]["call"]["argv"].as_array())
        .filter_map(|argv| argv.last()?.as_str())
        .collect();
    assert_eq!(formatters, ["src/helper.rs", "src/lib.rs"]);
}

#[test]
fn baseline_review_repair_binds_current_test_version_and_rejects_other_paths() {
    let fixture = Fixture::new("implementation\n");
    let path = fixture.workspace.join("regression.txt");
    let leading_lines = "fixture setup\n".repeat(204);
    fs::write(&path, format!("{leading_lines}weak test\nold fixture\n")).unwrap();
    let check = json!({
        "id": "regression", "requirement": "Regression fixture remains readable",
        "after_write": "regression.txt", "argv": ["test", "-s", "regression.txt"],
    })
    .to_string();
    fixture.run(
        &[
            "run",
            "Maintain the regression in `regression.txt`.",
            "--accept",
            &check,
        ],
        &[json!({"action":"needs_input","message":"Waiting for the fixture."})],
        1,
    );
    fixture.run(
        &[
            "resume",
            "--input",
            "Temporary input for the original check.",
        ],
        &[verify("regression")],
        0,
    );

    let edit = |path: &str, version_id, old: &str, new: &str| {
        json!({"action":"tool","call":{
            "tool":"edit_file","path":path,"version_id":version_id,
            "edits":[{"old":old,"new":new}]
        }})
    };
    let status = fixture.run(
        &[
            "resume", "--clear-input", "--repair-regression", "regression", "--input",
            "Exercise the original failure in the regression fixture.",
        ],
        &[
            edit("app.py", 2, "weak test", "strong test"),
            edit("regression.txt", 1, "weak test", "strong test"),
            json!({"action":"tool_batch","calls":[
                {"call":edit("regression.txt", 2, "weak test", "strong test")["call"]},
                {"call":edit("regression.txt", 2, "old fixture", "new fixture")["call"]}
            ]}),
            json!({"action":"finish","message":r#"{"outcome":"finish","message":"Verified the corrected regression."}"#}),
        ],
        0,
    );
    assert_eq!(status["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        format!("{leading_lines}strong test\nnew fixture\n")
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "implementation\n"
    );
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    let events: Vec<Value> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let patches: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let call = &event["intent"]["call"];
            (event["kind"] == "tool_started" && call["tool"] == "apply_patch")
                .then(|| &call["edits"])
        })
        .collect();
    assert!(
        matches!(patches.as_slice(), [edits] if edits.as_array().is_some_and(|items| items.len() == 2))
    );
    let inputs: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "run_started")
        .map(|event| event["run"]["user_input"].as_str().unwrap())
        .collect();
    assert_eq!(inputs, ["", "Temporary input for the original check.", ""]);
    for message in [
        "Edit only a file with source shown",
        "Use the file version in this request",
    ] {
        assert!(events.iter().any(|event| {
            event["kind"] == "model_finished" && rejection_contains(event, message)
        }));
    }
}

#[test]
fn a_cargo_behavior_check_requires_an_executed_test() {
    let fixture = Fixture::new("");
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"behavior-proof\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        fixture.workspace.join("src/lib.rs"),
        "fn value() -> u32 { 3 }\n#[test]\n#[ignore]\nfn expected_value() { assert_eq!(value(), 3); }\n",
    )
    .unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&fixture.workspace)
            .status()
            .unwrap()
            .success()
    );
    let target = fixture.directory.path().join("target");
    let acceptance = |options: &[&str]| {
        let mut args = json!([
            "cargo",
            "test",
            "--lib",
            "--quiet",
            "--locked",
            "--offline",
            "--target-dir",
            target
        ]);
        args.as_array_mut()
            .unwrap()
            .extend(options.iter().map(|arg| json!(arg)));
        json!({"id":"behavior", "kind":"behavior", "requirement":"Execute the behavior test", "argv":args})
            .to_string()
    };

    for (options, message) in [
        (&[][..], "executed zero tests"),
        (&["--no-run"][..], "only compiles tests"),
        (&["--", "--list"][..], "only lists tests"),
    ] {
        let rejected = fixture.run(
            &[
                "run",
                "Verify real behavior",
                "--profile",
                "baseline-v4",
                "--accept",
                &acceptance(options),
            ],
            &[verify("behavior")],
            1,
        );
        assert_eq!(rejected["outcome"], "blocked", "options: {options:?}");
        let events = fixture.cli().args(["status", "--events"]).output().unwrap();
        assert!(events.status.success());
        let failed_check = events
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find(|event| {
                event["result"]["output"]
                    .as_str()
                    .is_some_and(|output| output.contains(message))
            })
            .expect("expected a precise diagnostic for the failed check");
        let evidence = &failed_check["result"]["verification_evidence"];
        if options.is_empty() {
            assert_eq!(evidence["no_tests_executed"], true);
            assert_eq!(evidence["exit_code"], 0);
        } else {
            assert!(evidence.is_null(), "a non-executing command was dispatched");
        }
    }

    let compile_only = acceptance(&["--no-run"]);
    let mut compile_only: Value = serde_json::from_str(&compile_only).unwrap();
    compile_only.as_object_mut().unwrap().remove("kind");
    let compiled = fixture.run(
        &[
            "run",
            "Compile the tests",
            "--accept",
            &compile_only.to_string(),
        ],
        &[verify("behavior")],
        0,
    );
    assert_eq!(compiled["outcome"], "completed");

    let passed = fixture.run(
        &[
            "run",
            "Verify real behavior",
            "--profile",
            "baseline-v4",
            "--accept",
            &acceptance(&["--", "--ignored"]),
        ],
        &[verify("behavior")],
        0,
    );
    assert_eq!(passed["outcome"], "completed");
}

#[test]
fn a_named_cargo_check_requires_the_target_test_to_pass() {
    let fixture = Fixture::new("");
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"named-behavior-proof\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    let lib = fixture.workspace.join("src/lib.rs");
    let source = "#[test]\n#[ignore]\nfn expected_value() { assert_eq!(3u32 + 1, 4); }\n#[test]\nfn unrelated() { assert_eq!(1u32 + 1, 2); }\n";
    fs::write(&lib, source).unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&fixture.workspace)
            .status()
            .unwrap()
            .success()
    );

    let run = |kind: Value, quiet: bool, expected_code| {
        let mut argv = json!([
            "cargo",
            "test",
            "--lib",
            "--locked",
            "--offline",
            "--target-dir",
            fixture.directory.path().join("target")
        ]);
        if quiet {
            argv.as_array_mut().unwrap().push(json!("--quiet"));
        }
        let acceptance = json!({
            "id": "behavior", "kind": kind, "requirement": "Prove expected_value",
            "argv": argv
        });
        fixture.run(
            &[
                "run",
                "Verify the required test",
                "--profile",
                "baseline-v4",
                "--accept",
                &acceptance.to_string(),
            ],
            &[verify("behavior")],
            expected_code,
        )
    };
    let named = json!({"cargo_test":{"name":"expected_value"}});
    assert_eq!(run(json!("behavior"), false, 0)["outcome"], "completed");
    assert_eq!(run(named.clone(), false, 1)["outcome"], "blocked");
    assert_eq!(recorded_cargo_test(&fixture)["status"], "not_passed");

    fs::write(&lib, source.replace("#[ignore]\n", "")).unwrap();
    assert_eq!(run(named.clone(), true, 1)["outcome"], "blocked");
    assert_eq!(recorded_cargo_test(&fixture)["status"], "unknown");

    assert_eq!(run(named, false, 0)["outcome"], "completed");
    assert_eq!(
        recorded_cargo_test(&fixture),
        json!({"name":"expected_value","status":"passed"})
    );
}

fn recorded_cargo_test(fixture: &Fixture) -> Value {
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    events
        .stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find_map(|event| {
            let proof = &event["result"]["verification_evidence"];
            assert!(proof.is_null() || !proof["no_tests_executed"].as_bool().unwrap_or(false));
            proof["cargo_test"]
                .is_object()
                .then(|| proof["cargo_test"].clone())
        })
        .expect("expected named Cargo test evidence")
}

#[test]
fn an_empty_registered_cargo_regression_cannot_complete_the_task() {
    let fixture = Fixture::new("");
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"regression-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    for directory in ["src", "tests"] {
        fs::create_dir(fixture.workspace.join(directory)).unwrap();
    }
    fs::write(fixture.workspace.join("src/lib.rs"), "").unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&fixture.workspace)
            .status()
            .unwrap()
            .success()
    );
    let target_dir = fixture.directory.path().join("cargo-target");
    let check = json!({
        "id": "regression", "requirement": "Run the new regression",
        "after_write": "tests/regression.rs",
        "argv": ["cargo", "test", "--test", "regression", "--offline", "--locked",
            "--target-dir", target_dir],
    })
    .to_string();
    let placeholder = "// placeholder\n";
    let write = |contents: &str, expected_sha256: Value| {
        json!({"action":"tool","call":{
            "tool":"write_file", "path":"tests/regression.rs", "contents":contents,
            "expected_sha256":expected_sha256
        }})
    };
    let failed = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Add `tests/regression.rs`",
            "--accept",
            &check,
        ],
        &[write(placeholder, Value::Null), verify("regression")],
        1,
    );
    assert_ne!(failed["outcome"], "completed");
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let empty_test = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["result"]["verification_evidence"]["no_tests_executed"] == true)
        .unwrap();
    assert_eq!(empty_test["result"]["status"], "error");
    assert_eq!(
        empty_test["result"]["verification_evidence"]["exit_code"],
        0
    );

    let good = fixture.run(
        &["resume"],
        &[
            write(
                "#[test]\nfn exercise() {}\n",
                json!(jiguang_platform::storage::artifacts::sha256(
                    placeholder.as_bytes()
                )),
            ),
            verify("regression"),
        ],
        0,
    );
    assert_eq!(good["outcome"], "completed");
}

#[test]
fn a_wrong_creation_digest_reports_the_null_value_needed_to_recover() {
    let fixture = Fixture::new("original\n");
    let check = fixture.acceptance("expected", "original\n");
    let write = |expected_sha256: Value| {
        json!({"action":"tool","call":{
            "tool":"write_file", "path":"regression.txt", "contents":"test\n",
            "expected_sha256":expected_sha256
        }})
    };
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Create the regression fixture",
            "--accept",
            &check,
        ],
        &[write(json!("null")), write(Value::Null), verify("behavior")],
        0,
    );
    assert_eq!(status["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("regression.txt")).unwrap(),
        "test\n"
    );
    let output = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(output.status.success());
    let records: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let writes: Vec<_> = records
        .iter()
        .filter(|event| {
            event["kind"] == "tool_started" && event["intent"]["call"]["tool"] == "write_file"
        })
        .collect();
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0]["intent"]["effect"], "read_only");
    let invalid_id = &writes[0]["intent"]["execution_id"];
    let rejected = records
        .iter()
        .find(|event| event["kind"] == "tool_finished" && &event["execution_id"] == invalid_id)
        .unwrap();
    assert_eq!(rejected["result"]["status"], "error");
    assert!(
        rejected["result"]["output"]
            .as_str()
            .unwrap()
            .contains("use the JSON value null for expected_sha256")
    );
}

#[test]
fn registered_acceptance_command_can_be_corrected_to_verify_in_the_same_run() {
    let initial = "boundary = 19\n";
    let expected = "boundary = 18\n";
    let fixture = Fixture::new(initial);
    let accept = fixture.acceptance("expected", expected);
    let criterion: Value = serde_json::from_str(&accept).unwrap();
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Accept age 18",
            "--accept",
            &accept,
        ],
        &[
            json!({"action":"tool","call":{"tool":"run_command","argv":criterion["argv"]}}),
            verify("behavior"),
            json!({"action":"tool","call":{
                "tool":"write_file","path":"app.py","contents":expected,
                "expected_sha256":jiguang_platform::storage::artifacts::sha256(initial.as_bytes())
            }}),
            verify("behavior"),
        ],
        0,
    );
    assert_eq!(status["outcome"], "completed");
    let proof = &status["report"]["verified_checks"][0]["evidence"];
    assert_eq!(proof["criterion_id"], "behavior");
    assert_eq!(proof["after"], status["report"]["workspace_snapshot"]);
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        expected
    );

    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events: Vec<Value> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| event["kind"] == "tool_finished")
        .map(|event| &event["result"])
        .collect();
    assert_eq!(results.len(), 4);
    assert_eq!(results[0]["status"], "error");
    let hint = results[0]["output"].as_str().unwrap();
    assert!(hint.contains("verify") && hint.contains("behavior"));
    assert!(hint.contains("before execution") && hint.contains("before editing"));
    assert_eq!(results[0]["artifacts"], json!([]));
    assert!(results[0]["verification_evidence"].is_null());
    assert_eq!(results[1]["status"], "error");
    assert_eq!(results[1]["verification_evidence"]["exit_code"], 1);
    assert_eq!(results[2]["status"], "ok");
    assert_eq!(results[3]["verification_evidence"]["exit_code"], 0);
}

#[test]
fn a_command_with_different_arguments_still_requires_approval() {
    let fixture = Fixture::new("boundary = 19\n");
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Accept age 18",
            "--verify",
            r#"["touch","registered-marker"]"#,
        ],
        &[json!({"action":"tool","call":{"tool":"run_command","argv":["touch","other-marker"]}})],
        1,
    );
    assert_eq!(status["outcome"], "needs_input");
    assert_eq!(status["pending_approval"], json!(["touch", "other-marker"]));
    assert!(!fixture.workspace.join("other-marker").exists());
    assert!(!fixture.workspace.join("registered-marker").exists());
}

#[test]
fn green_existing_check_cannot_replace_required_behavior_check() {
    let fixture = Fixture::new("boundary = 19\n");
    let accept = fixture.acceptance("expected", "boundary = 18\n");
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Accept age 18",
            "--verify",
            r#"["test","-f","app.py"]"#,
            "--accept",
            &accept,
        ],
        &[verify("check-1")],
        1,
    );
    assert_eq!(status["outcome"], "blocked");
    assert_eq!(
        status["report"]["verified_checks"][0]["criterion_id"],
        "check-1"
    );
    assert_eq!(
        status["report"]["missing_checks"],
        json!([{"criterion_id":"behavior","reason":"not_run"}])
    );
    assert_ne!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 18\n"
    );

    let failed = fixture.run(&["resume"], &[verify("behavior")], 1);
    assert_eq!(failed["outcome"], "blocked");
    assert_eq!(failed["report"]["missing_checks"][0]["reason"], "failed");

    let change = json!({"action":"tool", "call":{
        "tool":"write_file","path":"app.py","contents":"boundary = 18\n",
        "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"boundary = 19\n")
    }});
    let done = fixture.run(
        &["resume"],
        &[change, verify("check-1"), verify("behavior")],
        0,
    );
    assert_eq!(done["outcome"], "completed");
    assert_eq!(
        done["report"]["verified_checks"][1]["evidence"]["exit_code"],
        0
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 18\n"
    );
}

#[test]
fn revising_an_acceptance_command_invalidates_the_same_id_on_the_same_snapshot() {
    let fixture = Fixture::new("boundary = 18\n");
    let first = fixture.acceptance("expected-v1", "boundary = 18\n");
    let status = fixture.run(
        &["run", "Keep age 18", "--accept", &first],
        &[verify("behavior")],
        0,
    );
    let task_id = status["task"]["id"].as_str().unwrap();
    let snapshot = status["report"]["workspace_snapshot"].clone();
    let second = fixture.acceptance("expected-v2", "boundary = 18\n");
    let revised = fixture
        .cli()
        .args(["revise", task_id, "--accept", &second])
        .output()
        .unwrap();
    assert!(
        revised.status.success(),
        "{}",
        String::from_utf8_lossy(&revised.stderr)
    );
    let ready = fixture.status();
    assert_eq!(ready["task"]["id"], task_id);
    assert_eq!(ready["task"]["revision"], 2);
    assert_eq!(ready["run"]["task_revision"], 1);
    assert!(ready["outcome"].is_null() && ready["report"].is_null());
    assert_eq!(ready["current_missing_criteria"], json!(["behavior"]));
    assert_eq!(ready["current_missing_checks"][0]["reason"], "task_revised");

    let blocked = fixture.run(&["resume"], &[], 1);
    assert_eq!(blocked["run"]["task_revision"], 2);
    assert_eq!(blocked["report"]["workspace_snapshot"], snapshot);
    assert_eq!(
        blocked["report"]["missing_checks"],
        json!([{"criterion_id":"behavior","reason":"task_revised"}])
    );

    let done = fixture.run(&["resume"], &[verify("behavior")], 0);
    let proof = &done["report"]["verified_checks"][0]["evidence"];
    assert_eq!(proof["task_revision"], 2);
    assert_eq!(
        proof["argv"][2],
        fixture
            .directory
            .path()
            .join("expected-v2")
            .to_str()
            .unwrap()
    );
    assert_eq!(proof["before"], snapshot);
    assert_eq!(proof["after"], snapshot);
}

#[test]
fn task_file_runs_and_revises_a_durable_acceptance_contract() {
    let fixture = Fixture::new("boundary = 18\n");
    let file = fixture.directory.path().join("task.json");
    let path = file.to_str().unwrap();
    let behavior: Value =
        serde_json::from_str(&fixture.acceptance("expected", "boundary = 18\n")).unwrap();
    let structure = |mode| {
        json!({
            "id": "structure", "requirement": "The repository module exists.",
            "argv": ["test", mode, "repository.rs"],
        })
    };
    fs::write(
        &file,
        json!({
            "goal": "Extract the repository module.",
            "constraints": ["Preserve the application behavior."],
            "acceptance_criteria": [behavior, structure("-f")],
        })
        .to_string(),
    )
    .unwrap();

    let first = fixture.run(
        &["run", "--task-file", path, "--allow-command", r#"["true"]"#],
        &[verify("behavior")],
        1,
    );
    let task_id = first["task"]["id"].as_str().unwrap();
    assert_eq!(first["task"]["goal"], "Extract the repository module.");
    assert_eq!(
        first["task"]["constraints"],
        json!(["Preserve the application behavior."])
    );
    assert_eq!(first["report"]["missing_criteria"], json!(["structure"]));

    fs::write(&file, "{").unwrap();
    let invalid_revision = fixture
        .cli()
        .args(["revise", task_id, "--task-file", path])
        .output()
        .unwrap();
    assert_eq!(invalid_revision.status.code(), Some(2));
    assert_eq!(fixture.status()["task"], first["task"]);
    let done = fixture.run(
        &["resume", task_id],
        &[
            json!({"action":"tool","call":{"tool":"write_file","path":"repository.rs",
                "contents":"fn repository() {}\n","expected_sha256":null}}),
            verify("behavior"),
            verify("structure"),
        ],
        0,
    );
    assert_eq!(done["outcome"], "completed");
    assert_eq!(done["task"], first["task"]);

    fs::write(
        &file,
        json!({
            "goal": "Keep the repository module nonempty.",
            "acceptance_criteria": [behavior, structure("-s")],
        })
        .to_string(),
    )
    .unwrap();
    let revised = fixture
        .cli()
        .args(["revise", task_id, "--task-file", path])
        .output()
        .unwrap();
    assert!(
        revised.status.success(),
        "{}",
        String::from_utf8_lossy(&revised.stderr)
    );
    let ready = fixture.status();
    assert_eq!(ready["task"]["revision"], 2);
    assert_eq!(ready["task"]["constraints"], json!([]));
    assert_eq!(ready["task"]["allowed_commands"], json!([["true"]]));
    assert_eq!(
        ready["current_missing_criteria"],
        json!(["behavior", "structure"])
    );
    let done = fixture.run(
        &["resume", task_id],
        &[verify("behavior"), verify("structure")],
        0,
    );
    let structure = &done["report"]["verified_checks"][1];
    assert_eq!(structure["criterion_id"], "structure");
    assert_eq!(structure["evidence"]["task_revision"], 2);
    assert_eq!(
        structure["evidence"]["argv"],
        json!(["test", "-s", "repository.rs"])
    );
}

#[test]
fn invalid_task_files_do_not_create_tasks_or_extend_command_authority() {
    let fixture = Fixture::new("boundary = 18\n");
    let file = fixture.directory.path().join("task.json");
    let path = file.to_str().unwrap();
    let check = json!({"id":"behavior","requirement":"Keep the output.","argv":["true"]});
    let mut typo = check.clone();
    typo["after-write"] = json!("app.py");
    fs::write(&fixture.script, "[]").unwrap();
    for (value, message) in [
        (
            json!({"goal":"Keep output.", "acceptance_criteria": [check],
                "allowed_commands":[["touch", "unauthorized"]]}),
            "allowed_commands",
        ),
        (
            json!({"goal":"Keep output.", "acceptance_criteria":[typo]}),
            "after-write",
        ),
        (
            json!({"goal":"Keep output.", "acceptance_criteria":[]}),
            "at least one acceptance check",
        ),
        (
            json!({"goal":"Keep output.", "acceptance_criteria":[check, check]}),
            "Duplicate acceptance check ID",
        ),
        (
            json!({"goal":"Keep output.", "acceptance_criteria":[{"id":"behavior","requirement":"Keep output.","argv":[]}]}),
            "behavior",
        ),
    ] {
        fs::write(&file, value.to_string()).unwrap();
        let output = fixture
            .cli()
            .args(["run", "--task-file", path, "--fake-script"])
            .arg(&fixture.script)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{error}");
        assert!(error.contains(message), "{error}");
    }
    let output = fixture
        .cli()
        .args(["run", "--task-file", path, "--verify", r#"["true"]"#])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
    let tasks = fixture.cli().args(["tasks", "--json"]).output().unwrap();
    assert!(tasks.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&tasks.stdout).unwrap(),
        json!([])
    );
    assert!(!fixture.workspace.join("unauthorized").exists());
}

#[test]
fn successful_command_result_does_not_verify_a_workspace_it_changes() {
    let fixture = Fixture::new("boundary = 18\n");
    let status = fixture.run(
        &[
            "run",
            "Check the unchanged fixture",
            "--verify",
            r#"["touch","new-file"]"#,
        ],
        &[verify("check-1")],
        1,
    );
    assert!(fixture.workspace.join("new-file").exists());
    assert_eq!(status["outcome"], "blocked");
    assert_eq!(
        status["report"]["missing_checks"][0]["reason"],
        "workspace_changed"
    );
    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    let receipt = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["kind"] == "tool_finished")
        .unwrap();
    let proof = &receipt["result"]["verification_evidence"];
    assert_eq!(proof["exit_code"], 0);
    assert_ne!(proof["before"], proof["after"]);
}

#[test]
fn successful_verification_with_a_live_writer_is_unconfirmed() {
    let fixture = Fixture::new("boundary = 18\n");
    let release = fixture.directory.path().join("release");
    let command = json!([
        "/bin/sh",
        "-c",
        r#"(
            for attempt in $(seq 1 200); do
                if [ -f "$1" ]; then printf 'late change\n' > app.py; exit; fi
                sleep 0.05
            done
        ) </dev/null >/dev/null 2>&1 &
        printf 'direct verification succeeded\n'"#,
        "verification",
        release
    ])
    .to_string();
    let status = fixture.run(
        &["run", "Check the unchanged fixture", "--verify", &command],
        &[verify("check-1")],
        1,
    );
    let diagnostic = &status["pending_observation"];
    assert_eq!(status["outcome"], "blocked");
    assert_eq!(diagnostic["status"], "uncertain");
    let output = diagnostic["output"].as_str().unwrap();
    assert!(output.contains("verification process group"), "{output}");
    assert!(output.contains("direct verification succeeded"), "{output}");
    assert!(diagnostic["verification_evidence"].is_null());
    assert_eq!(status["current_missing_criteria"], json!(["check-1"]));
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 18\n"
    );
    fs::write(&release, "").unwrap();
    wait_for_fixture(|| {
        fs::read(fixture.workspace.join("app.py"))
            .is_ok_and(|contents| contents == b"late change\n")
    });
}

#[test]
fn killed_verification_runner_keeps_the_same_intent_pending_on_resume() {
    let fixture = Fixture::new("boundary = 18\n");
    let started = fixture.directory.path().join("check-started");
    let release = fixture.directory.path().join("release");
    let stopped = fixture.directory.path().join("check-stopped");
    let command = json!([
        "/bin/sh",
        "-c",
        r#"touch "$1"
        for attempt in $(seq 1 200); do
            if [ -f "$2" ]; then touch "$3"; exit; fi
            sleep 0.05
        done"#,
        "verification",
        started,
        release,
        stopped
    ])
    .to_string();
    fs::write(
        &fixture.script,
        serde_json::to_vec(&[verify("check-1")]).unwrap(),
    )
    .unwrap();
    let mut runner = fixture
        .cli()
        .args([
            "run",
            "Check the unchanged fixture",
            "--verify",
            &command,
            "--fake-script",
        ])
        .arg(&fixture.script)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for_fixture(|| Path::exists(&started));
    runner.kill().unwrap();
    assert!(!runner.wait().unwrap().success());
    let interrupted = fixture.status();
    let intent = &interrupted["pending_operation"];
    assert_eq!(intent["call"]["criterion_id"], "check-1");
    assert!(interrupted["pending_observation"].is_null());

    let resumed = fixture.run(&["resume"], &[], 1);
    assert_eq!(resumed["outcome"], "blocked");
    assert_eq!(resumed["pending_operation"], *intent);
    assert_eq!(resumed["recovery_observation"]["status"], "uncertain");

    let events = fixture.cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events: Vec<Value> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "model_started")
            .count(),
        1
    );
    assert!(!events.iter().any(|event| event["kind"] == "tool_finished"));
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 18\n"
    );
    fs::write(release, "").unwrap();
    wait_for_fixture(|| Path::exists(&stopped));
}

fn wait_for_fixture(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "fixture did not reach its next state"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn isolated_verification_binds_the_candidate_while_the_original_changes() {
    let original = "boundary = 18\n";
    for restore in [true, false] {
        let fixture = Fixture::new(original);
        let state = fixture.directory.path().join("state");
        let sample = fixture.workspace.join("app.py");
        let release = fixture.directory.path().join("observe");
        let finish = fixture.directory.path().join("finish");
        let accept = json!({
            "id":"behavior", "requirement":"Check the fixed source input",
            "kind":"isolated_behavior", "argv":["/bin/sh", "-c", r#"
                set -e
                wait_for() {
                    for attempt in $(seq 1 200); do
                        if [ -f "$1" ]; then return 0; fi
                        sleep 0.05
                    done
                    return 1
                }
                test "$(cat app.py)" = 'boundary = 18'
                touch "$TMPDIR/ready"
                wait_for "$1"
                test "$(cat app.py)" = 'boundary = 18'
                if (printf 'rejected' > app.py) 2>/dev/null; then exit 31; fi
                if (cat "$3") >/dev/null 2>&1; then exit 32; fi
                if (printf 'rejected' > "$3") 2>/dev/null; then exit 33; fi
                printf 'fixed input observed\n' > "$TMPDIR/checked"
                wait_for "$2"
                cat "$TMPDIR/checked"
            "#, "verification", release, finish, sample]
        })
        .to_string();
        let status = thread::scope(|scope| {
            let running = scope.spawn(|| {
                fixture.run(
                    &["run", "Check candidate behavior", "--accept", &accept],
                    &[verify("behavior")],
                    i32::from(!restore),
                )
            });
            wait_for_fixture(|| isolated_output_exists(&state, "ready"));
            fs::write(&sample, "boundary = 19\n").unwrap();
            fs::write(&release, "").unwrap();
            wait_for_fixture(|| isolated_output_exists(&state, "checked"));
            assert_eq!(fs::read_to_string(&sample).unwrap(), "boundary = 19\n");
            if restore {
                fs::write(&sample, original).unwrap();
            }
            fs::write(&finish, "").unwrap();
            running.join().unwrap()
        });
        if restore {
            assert_eq!(status["outcome"], "completed");
            let proof = &status["report"]["verified_checks"][0]["evidence"];
            assert_eq!(proof["exit_code"], 0);
            assert_eq!(proof["isolated_input"], proof["before"]);
            assert_eq!(proof["isolated_input"], proof["after"]);
        } else {
            assert_eq!(status["outcome"], "blocked");
            assert_eq!(
                status["report"]["missing_checks"][0]["reason"],
                "workspace_changed"
            );
            let events = fixture.cli().args(["status", "--events"]).output().unwrap();
            assert!(events.status.success());
            let receipt = String::from_utf8(events.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .find(|event| event["kind"] == "tool_finished")
                .unwrap();
            let proof = &receipt["result"]["verification_evidence"];
            assert_eq!(proof["exit_code"], 0);
            assert_eq!(proof["isolated_input"], proof["before"]);
            assert_ne!(proof["isolated_input"], proof["after"]);
        }
    }
}

#[cfg(target_os = "macos")]
fn isolated_output_exists(state: &Path, name: &str) -> bool {
    fs::read_dir(state)
        .into_iter()
        .flatten()
        .flatten()
        .any(|workspace| {
            fs::read_dir(workspace.path())
                .into_iter()
                .flatten()
                .flatten()
                .any(|check| {
                    check.file_name().to_string_lossy().starts_with("verify-")
                        && check.path().join("output").join(name).is_file()
                })
        })
}

#[cfg(target_os = "macos")]
#[test]
fn isolated_named_cargo_check_executes_with_scratch_build_output() {
    let fixture = Fixture::new("unused\n");
    fs::create_dir(fixture.workspace.join("src")).unwrap();
    fs::write(
        fixture.workspace.join("Cargo.toml"),
        "[package]\nname = \"isolated-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        fixture.workspace.join("src/lib.rs"),
        "#[test]\nfn observed() { assert_eq!(2 + 2, 4); }\n",
    )
    .unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&fixture.workspace)
            .status()
            .unwrap()
            .success()
    );
    let accept = json!({
        "id":"behavior", "requirement":"The named candidate test passes",
        "kind":{"isolated_cargo_test":{"name":"observed"}},
        "argv":["cargo","test","--locked","--offline","--lib","observed","--","--exact"]
    })
    .to_string();
    let status = fixture.run(
        &["run", "Check the candidate crate", "--accept", &accept],
        &[verify("behavior")],
        0,
    );
    let proof = &status["report"]["verified_checks"][0]["evidence"];
    assert_eq!(
        proof["cargo_test"],
        json!({"name":"observed", "status":"passed"})
    );
    assert_eq!(proof["isolated_input"], proof["before"]);
    assert!(!fixture.workspace.join("target").exists());
}

#[test]
fn stale_edit_is_rejected_before_writing_and_retries_with_current_source() {
    let fixture = Fixture::new("boundary = 20\n");
    let accept = fixture.acceptance("expected", "boundary = 18\n");
    let edit = |source: &str| {
        json!({"action":"tool", "call":{
            "tool":"write_file", "path":"app.py", "contents":"boundary = 18\n",
            "expected_sha256":jiguang_platform::storage::artifacts::sha256(source.as_bytes())
        }})
    };
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Accept age 18",
            "--accept",
            &accept,
        ],
        &[
            edit("boundary = 19\n"),
            json!({"action":"tool","call":{"tool":"read_file","path":"app.py"}}),
            edit("boundary = 20\n"),
            verify("behavior"),
        ],
        0,
    );
    let events = plan_events(&fixture);
    assert!(events.iter().any(|event| {
        event["kind"] == "tool_finished"
            && event["result"]["status"] == "conflict"
            && event["result"]["diagnostics"][0]["code"] == "file_version_conflict"
    }));
    assert_eq!(status["outcome"], "completed");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 18\n"
    );
}

#[test]
fn disjoint_fragments_share_one_file_effect_and_final_fingerprint() {
    let original = "first = 1\nmiddle = 2\nlast = 3\n";
    let fixture = Fixture::new(original);
    let accept = fixture.acceptance("expected", "first = 10\nmiddle = 2\nlast = 30\n");
    let hash = jiguang_platform::storage::artifacts::sha256(original.as_bytes());
    let status = fixture.run(
        &[
            "run",
            "--profile",
            "baseline",
            "Change the first and last values",
            "--accept",
            &accept,
        ],
        &[
            json!({"action":"tool","call":{"tool":"apply_patch","edits":[
                {"path":"app.py","expected_sha256":hash,"old":"last = 3","new":"last = 30"},
                {"path":"app.py","expected_sha256":hash,"old":"first = 1","new":"first = 10"},
            ]}}),
            verify("behavior"),
        ],
        0,
    );
    assert_eq!(status["outcome"], "completed");
    let result = fixture.cli().args(["status", "--events"]).output().unwrap();
    let events: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let edit = events
        .iter()
        .find(|event| event["intent"]["call"]["tool"] == "apply_patch")
        .unwrap();
    let files = edit["intent"]["effect"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    let hash = files[0]["after"].as_str().unwrap();
    let result = events
        .iter()
        .find(|event| event["kind"] == "tool_finished")
        .unwrap();
    assert!(result["result"]["output"].as_str().unwrap().contains(hash));
}

#[test]
fn overlapping_fragments_leave_the_original_file_intact() {
    let original = "first = 1\nmiddle = 2\nlast = 3\n";
    let fixture = Fixture::new(original);
    let accept = fixture.acceptance("expected", original);
    let hash = jiguang_platform::storage::artifacts::sha256(original.as_bytes());
    let status = fixture.run(
        &["run", "Keep the fixture valid", "--accept", &accept],
        &[json!({"action":"tool","call":{"tool":"apply_patch","edits":[
            {"path":"app.py","expected_sha256":hash,"old":"first = 1\nmiddle = 2","new":"first = 10"},
            {"path":"app.py","expected_sha256":hash,"old":"middle = 2\nlast = 3","new":"last = 30"},
        ]}})],
        1,
    );
    assert_eq!(status["outcome"], "blocked");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        original
    );
}

#[test]
fn baseline_v4_waits_for_the_declared_multi_file_step_before_checking() {
    let initial = "boundary = 19\n";
    let target = "boundary = 18\n";
    for (declare_required, expected_checks) in [(false, vec![1, 0]), (true, vec![0])] {
        let fixture = Fixture::new(initial);
        fs::write(fixture.workspace.join("helper.py"), initial).unwrap();
        let criterion = json!({
            "id": "behavior", "kind": "behavior", "requirement":"Both files use boundary 18",
            "after_write":"app.py", "argv":["/bin/sh","-c", "test \"$(cat app.py)\" = 'boundary = 18' && cmp app.py helper.py"]
        }).to_string();
        let read = |path| json!({"tool":"read_file","path":path,"start_line":1,"end_line":1});
        let opening = fixture.run(
            &[
                "run",
                "Use boundary 18 in both source files",
                "--profile",
                "baseline-v4",
                "--accept",
                &criterion,
            ],
            &[
                tool_actions(&[read("app.py"), read("helper.py")]),
                json!({"action":"needs_input","message":"Pause after reading the two files."}),
            ],
            1,
        );
        assert_eq!(opening["outcome"], "needs_input");
        let opening_events = plan_events(&fixture);
        let receipts: Vec<_> = ["app.py", "helper.py"].iter().enumerate().map(|(index,path)| {
            let read = opening_events.iter().find(|event| event["intent"]["call"]["tool"] == "read_file" && event["intent"]["call"]["path"] == *path).unwrap();
            json!({"id":format!("source-{index}"),"read_execution_id":read["intent"]["execution_id"], "symbol":"boundary = 19","finding":"The existing file defines the boundary."})
        }).collect();
        let mut solution = json!({
            "problem":{"current":"Two boundaries are 19.", "expected":[{"id":"boundary","observation":"Both boundaries become 18."}], "constraints":[]},
            "evidence":receipts,
            "approach":{"flow":"Update the shared behavior in both files.","invariants":["Both boundaries agree."],"failure_handling":"The behavior check reports a mismatch."},
            "steps":[{"id":"boundary","covers":["boundary"],"behavior":"Use 18 in both declarations.","entrypoint":"app.py","paths":["app.py","helper.py","optional.py"],"evidence_ids":["source-0","source-1"],"criterion_id":"behavior"}]
        });
        if declare_required {
            solution["steps"][0]["required_edits"] = json!(["app.py", "helper.py"]);
        }
        let helper_edit = json!({"tool":"apply_patch","edits":[{"path":"helper.py","old":initial,"new":target,"expected_sha256":jiguang_platform::storage::artifacts::sha256(initial.as_bytes())}]});
        let status = fixture.run(
            &["resume", "--profile", "baseline-v4"],
            &[
                tool_action(json!({"tool":"submit_solution","solution":solution})),
                tool_action(patch_call(initial, initial, target)),
                tool_action(helper_edit),
            ],
            0,
        );
        let checks: Vec<_> = plan_events(&fixture)
            .into_iter()
            .filter_map(|event| event["result"]["verification_evidence"]["exit_code"].as_i64())
            .collect();
        assert_eq!(checks, expected_checks);
        assert_eq!(status["outcome"], "completed");
        assert_eq!(
            status["report"]["verified_checks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(!fixture.workspace.join("optional.py").exists());
    }
}

#[test]
fn automatic_resume_keeps_the_accepted_rust_refactoring_contract() {
    let fixture = Fixture::new("");
    let repo = &fixture.workspace;
    let src = repo.join("src");
    fs::create_dir(&src).unwrap();
    let original =
        "mod policy;\n\npub fn score(value: u32) -> u32 {\n    value + policy::OFFSET\n}\n";
    let partial = original.replace("value + policy::OFFSET", "value + policy::OFFSET + 1");
    let final_library = original.replace("value + policy::OFFSET", "policy::adjusted_score(value)");
    let original_policy = "pub(super) const OFFSET: u32 = 1;\n";
    let final_policy = "pub(super) fn adjusted_score(value: u32) -> u32 {\n    value + 2\n}\n";
    fs::write(src.join("lib.rs"), original).unwrap();
    fs::write(src.join("policy.rs"), original_policy).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"score-contract\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::create_dir(repo.join("tests")).unwrap();
    fs::write(
        repo.join("tests/contract.rs"),
        "#[test]\nfn visible_behavior() {\n    assert_eq!(score_contract::score(6), 8);\n    assert_eq!(score_contract::score(0), 2);\n}\n",
    )
    .unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(repo)
            .status()
            .unwrap()
            .success()
    );
    let contract_path = fixture.directory.path().join("task.json");
    let target = fixture.directory.path().join("cargo-target");
    let contract = json!({
        "goal": "Increase score by one and move the calculation into the existing private policy module.",
        "constraints":["Keep the public score signature and behavior apart from the one-unit increase."],
        "acceptance_criteria":[{
            "id":"behavior", "requirement":"The public function returns the new score.",
            "kind":{"cargo_test":{"name":"visible_behavior"}}, "after_write":"src/lib.rs",
            "argv":["cargo","test","--locked","--offline","--target-dir",target,
                    "--test","contract","--","visible_behavior","--exact"]
        }]
    });
    fs::write(&contract_path, serde_json::to_vec(&contract).unwrap()).unwrap();
    let opening = fixture.run(
        &[
            "run",
            "--task-file",
            contract_path.to_str().unwrap(),
            "--profile",
            "baseline-v4",
        ],
        &[
            tool_actions(&[
                json!({"tool":"read_file","path":"src/lib.rs"}),
                json!({"tool":"read_file","path":"src/policy.rs"}),
            ]),
            json!({"action":"needs_input","message":"Fixture stops after reading."}),
        ],
        1,
    );
    assert_eq!(opening["outcome"], "needs_input");
    let history = plan_events(&fixture);
    let source = |path: &str, id: &str, symbol: &str| {
        let read = history
            .iter()
            .find(|event| {
                event["intent"]["call"]["tool"] == "read_file"
                    && event["intent"]["call"]["path"] == path
            })
            .unwrap();
        json!({"id":id,"read_execution_id":read["intent"]["execution_id"],"symbol":symbol,
               "finding":"The read contains the current calculation."})
    };
    let solution = json!({
        "problem":{"current":"The public score adds one unit and owns the calculation.",
                   "expected":[{"id":"score","observation":"The score adds two units and delegates to policy."}],
                   "constraints":[]},
        "evidence":[source("src/lib.rs","public","pub fn score"),
                    source("src/policy.rs","policy","OFFSET")],
        "approach":{"flow":"Keep the public entrypoint and move scoring into its private policy.",
                    "invariants":["The public signature remains stable."],
                    "failure_handling":"Run the named behavior test after the two required edits."},
        "steps":[{"id":"score","covers":["score"],"behavior":"Implement and delegate the two-unit policy.",
                  "entrypoint":"src/lib.rs","paths":["src/lib.rs","src/policy.rs"],
                  "required_edits":["src/lib.rs","src/policy.rs"],
                  "evidence_ids":["public","policy"],"criterion_id":"behavior"}]
    });
    let edit = |path: &str, before: &str, after: &str| {
        json!({"path":path,"old":before,"new":after,
               "expected_sha256":jiguang_platform::storage::artifacts::sha256(before.as_bytes())})
    };
    let paused = fixture.run(
        &["resume"],
        &[
            tool_action(json!({"tool":"submit_solution","solution":solution})),
            tool_action(
                json!({"tool":"apply_patch","edits":[edit("src/lib.rs",original,&partial)]}),
            ),
            json!({"action":"needs_input","message":"Fixture stops after the first write."}),
        ],
        1,
    );
    assert_eq!(paused["outcome"], "needs_input");
    assert_eq!(fs::read_to_string(src.join("lib.rs")).unwrap(), partial);
    assert_eq!(
        fs::read_to_string(src.join("policy.rs")).unwrap(),
        original_policy
    );
    let green = Command::new("cargo")
        .args(["test", "--offline", "--locked", "--target-dir"])
        .arg(&target)
        .args(["--test", "contract", "--", "visible_behavior", "--exact"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        green.status.success(),
        "{}",
        String::from_utf8_lossy(&green.stderr)
    );

    let denied = fixture
        .cli()
        .args(["resume", "--profile", "baseline", "--fake-script"])
        .arg(&fixture.script)
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("has an accepted solution"));
    assert_eq!(fixture.status()["run"]["id"], paused["run"]["id"]);

    let refused_finish = fixture.run(
        &["resume","--profile","auto"],
        &[
            json!({"action":"finish","message":"The public behavior passes."}),
            json!({"action":"needs_input","message":"Fixture pauses for the remaining structural change."}),
        ],
        1,
    );
    assert_eq!(refused_finish["outcome"], "needs_input");
    assert_eq!(refused_finish["run"]["profile"], "baseline-v4");

    let completed = fixture.run(
        &["resume", "--profile", "auto"],
        &[tool_action(json!({"tool":"apply_patch","edits":[
            edit("src/lib.rs",&partial,&final_library),
            edit("src/policy.rs",original_policy,final_policy)
        ]}))],
        0,
    );
    assert_eq!(completed["outcome"], "completed");
    let check = &completed["report"]["verified_checks"][0];
    assert_eq!(check["criterion_id"], "behavior");
    let evidence = &check["evidence"];
    assert_eq!(
        evidence["before"],
        completed["report"]["workspace_snapshot"]
    );
    assert_eq!(evidence["before"], evidence["after"]);
    assert_eq!(
        fs::read_to_string(src.join("lib.rs")).unwrap(),
        final_library
    );
    assert_eq!(
        fs::read_to_string(src.join("policy.rs")).unwrap(),
        final_policy
    );

    let revision = fixture
        .cli()
        .args([
            "revise",
            "--goal",
            "Verify the new score in a new task revision",
        ])
        .output()
        .unwrap();
    assert!(
        revision.status.success(),
        "{}",
        String::from_utf8_lossy(&revision.stderr)
    );
    let revised = fixture.run(
        &["resume", "--profile", "baseline"],
        &[verify("behavior")],
        0,
    );
    assert_eq!(revised["run"]["profile"], "baseline-v1");
    assert_eq!(revised["task"]["revision"], 2);
}

#[test]
fn a_located_verification_failure_keeps_solution_revision_available() {
    const INITIAL: &str = "value = 1\n";
    const FIRST_EDIT: &str = "value = 2\n";
    const FIXED: &str = "value = 3\n";
    let fixture = Fixture::new(INITIAL);
    let check = json!({
        "id": "behavior", "requirement": "Observe the target value in app.py",
        "argv": ["/bin/sh", "-c", r#"if ! grep -Fxq 'value = 3' app.py; then
            printf 'AssertionError: expected value 3\n' >&2; exit 1; fi"#],
    })
    .to_string();
    let read =
        || tool_action(json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":100}));
    let pause = || json!({"action":"needs_input","message":"Capture the real receipts for the next fixture turn."});
    fixture.run(
        &[
            "run",
            "Fix `app.py` so the configured value is 3",
            "--profile",
            "baseline-v4",
            "--accept",
            &check,
        ],
        &[read(), verify("behavior"), pause()],
        1,
    );
    let source_id = |events: &[Value]| {
        events
            .iter()
            .rfind(|event| event["intent"]["call"]["tool"] == "read_file")
            .unwrap()["intent"]["execution_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let original_read = source_id(&plan_events(&fixture));
    let mut solution = json!({
        "problem":{"current":"The configured value is wrong.","expected":[{"id":"value","observation":"The configured value is 3."}],"constraints":[]},
        "evidence":[{"id":"source","read_execution_id":original_read,"symbol":"value = 1","finding":"The file owns configuration."}],
        "approach":{"flow":"Update the configured value.","invariants":["Preserve the file interface."],"failure_handling":"Propagate the behavior check."},
        "steps":[{"id":"configuration","covers":["value"],"behavior":"Set the target value.","entrypoint":"app.py","paths":["app.py"],"required_edits":["app.py"],"criterion_id":"behavior","evidence_ids":["source"]}]
    });
    fixture.run(
        &["resume", "--profile", "baseline-v4"],
        &[
            tool_action(json!({"tool":"submit_solution","solution":solution})),
            tool_action(patch_call(INITIAL, INITIAL, FIRST_EDIT)),
            read(),
            pause(),
        ],
        1,
    );
    let failed = plan_events(&fixture);
    let binding = failed
        .iter()
        .find_map(|event| event["intent"]["call"].get("solution_step"))
        .unwrap();
    let new_read = source_id(&failed);
    assert_ne!(original_read, new_read);
    let failure_id = failed
        .iter()
        .rev()
        .find(|event| event["intent"]["call"]["criterion_id"] == "behavior")
        .unwrap()["intent"]["execution_id"]
        .as_str()
        .unwrap();
    solution["evidence"][0]["read_execution_id"] = json!(new_read);
    solution["evidence"][0]["symbol"] = json!("value = 2");
    solution["approach"]["flow"] = json!("Use the exact value proved by the failed assertion.");
    solution["revision_of"] = json!({"solution_id":binding["solution_id"],"version":binding["version"],
        "reason":"The check proves the first configured value remains incorrect.","receipt_ids":[failure_id]});
    let mut changed_contract = solution.clone();
    changed_contract["problem"]["expected"][0]["observation"] = json!("Leave the value at 2.");
    let actions = [
        tool_action(json!({"tool":"submit_solution","solution":changed_contract})),
        tool_action(json!({"tool":"submit_solution","solution":solution})),
        tool_action(patch_call(FIRST_EDIT, FIRST_EDIT, FIXED)),
        json!({"action":"finish","message":"The revised solution has current passing behavior evidence."}),
    ];
    fs::write(&fixture.script, serde_json::to_vec(&actions).unwrap()).unwrap();
    let candidate = fixture
        .cli()
        .args(["resume", "--profile", "auto", "--fake-script"])
        .arg(&fixture.script)
        .output()
        .unwrap();
    let all = plan_events(&fixture);
    let rejected_tools: Vec<_> = all
        .iter()
        .filter_map(|event| event["tool_rejection"]["batch"]["calls"].as_array())
        .flatten()
        .collect();
    assert!(
        !rejected_tools
            .iter()
            .any(|call| call["name"] == "submit_solution"
                && call["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|issue| issue["code"] == "unavailable_tool")),
        "the focused request hid the solution revision tool: {rejected_tools:?}"
    );
    assert!(
        candidate.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&candidate.stdout),
        String::from_utf8_lossy(&candidate.stderr)
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        FIXED
    );
    assert!(
        all.iter()
            .any(|event| event["intent"]["call"]["solution_step"]["version"] == 2)
    );
    assert!(
        all.iter()
            .any(|event| rejection_contains(event, "Copy the expected outcomes"))
    );
    let status = fixture.status();
    assert_eq!(status["outcome"], "completed");
    assert_eq!(
        status["report"]["verified_checks"][0]["evidence"]["after"],
        status["report"]["workspace_snapshot"]
    );
}

#[tokio::test]
async fn solution_closeout_rechecks_behavior_on_a_concurrently_changed_snapshot() {
    use jiguang_core::{
        event::{Envelope, Event, EventStore, Ledger},
        model::ModelTurn,
        ports::{ToolCall, ToolExecutor, WorkControl},
        run::{RunControl, RunOutcome, run_task},
    };
    use jiguang_platform::{
        providers::fake::ScriptedModel,
        storage::{artifacts::ArtifactStore, sqlite::SqliteStore},
        tools::WorkspaceTools,
        workspace::Workspace,
    };

    const INITIAL: &str = "boundary = 19\n";
    const TARGET: &str = "boundary = 18\n";
    for (external_change, expected) in [
        (None, RunOutcome::Completed),
        (Some("guard=off\n"), RunOutcome::NeedsInput),
        (Some("guard=on\n# new comment\n"), RunOutcome::Completed),
    ] {
        let fixture = Fixture::new(INITIAL);
        let guard = fixture.workspace.join("guard.txt");
        fs::write(&guard, "guard=on\n").unwrap();
        let criterion = json!({
            "id": "build", "requirement": "The source has the configured boundary",
            "after_write": "app.py", "argv": ["grep", "-Fx", "boundary = 18", "app.py"]
        })
        .to_string();
        let opening = fixture.run(
            &[
                "run",
                "Set boundary 18 while keeping the independent guard enabled",
                "--profile",
                "baseline-v4",
                "--accept",
                &criterion,
            ],
            &[
                tool_action(
                    json!({"tool":"read_file","path":"app.py","start_line":1,"end_line":1}),
                ),
                json!({"action":"needs_input","message":"Read receipt available."}),
            ],
            1,
        );
        assert_eq!(opening["outcome"], "needs_input");
        let work = WorkControl::default();
        let state_dir = fixture.directory.path().join("state");
        let workspace = Workspace::discover(&fixture.workspace, Some(&state_dir), &work).unwrap();
        let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap();
        let id = opening["task"]["id"].as_str().unwrap();
        let mut ledger = Ledger::replay(store.read(id, 0).unwrap()).unwrap();
        let evidence = &ledger.history[0].intent.execution_id;
        let behavior = vec![
            "grep".into(),
            "-Fx".into(),
            "guard=on".into(),
            "guard.txt".into(),
        ];
        let grants = [behavior.clone()];
        let proposal = json!({
            "problem":{"current":"Boundary is 19.","expected":[{"id":"boundary","observation":"Boundary is 18 and guard stays enabled."}],"constraints":[]},
            "evidence":[{"id":"source","read_execution_id":evidence,"symbol":"boundary = 19","finding":"The existing source defines the boundary."}],
            "approach":{"flow":"Change the boundary value.","invariants":["The independent guard stays enabled."],"failure_handling":"Report a failed check."},
            "steps":[{"id":"boundary","covers":["boundary"],"behavior":"Set boundary 18.","entrypoint":"app.py","paths":["app.py"],"required_edits":["app.py"],"criterion_id":"build","evidence_ids":["source"],"behavior_check":{"kind":"authorized_command","argv":behavior,"expected_signal":"The guard is on."}}]
        });
        let candidate = json!({"action":"finish","message":"The boundary and guard checks pass."});
        let after_recheck = if expected == RunOutcome::Completed {
            candidate.clone()
        } else {
            json!({"action":"needs_input","message":"The external change disabled the guard."})
        };
        let mut model = ScriptedModel::new(
            [
                tool_action(json!({"tool":"submit_solution","solution":proposal})),
                tool_action(patch_call(INITIAL, INITIAL, TARGET)),
                candidate,
                after_recheck,
            ]
            .into_iter()
            .map(|turn| serde_json::from_value::<ModelTurn>(turn).unwrap()),
        );
        let artifacts =
            ArtifactStore::open(workspace.state.join("closeout-test-artifacts")).unwrap();
        let task = ledger.task.clone();
        let mut tools = WorkspaceTools {
            workspace: &workspace,
            artifacts: &artifacts,
            task: &task,
            grants: &grants,
        };
        let mut run = ledger.run.clone().unwrap();
        run.resumed_from = Some(std::mem::replace(&mut run.id, "solution-closeout".into()));
        run.baseline = tools.snapshot(&work).await.unwrap();
        run.granted_commands = grants.to_vec();
        let report = run_task(
            &mut ledger,
            &mut store,
            run,
            &mut model,
            &mut tools,
            RunControl {
                work: &work,
                on_text: |_: &str| {},
                on_event: |event: &Envelope| {
                    if let (Event::ModelStarted { attempt: 3, .. }, Some(contents)) =
                        (&event.event, external_change)
                    {
                        fs::write(&guard, contents).unwrap();
                    }
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(
            report.outcome, expected,
            "{external_change:?}: {}",
            report.message
        );
        let checks: Vec<_> = ledger.history.iter().filter(|entry| {
            matches!(&entry.intent.call, ToolCall::VerifyCommand { argv } if argv == &behavior)
        }).collect();
        assert_eq!(checks.len(), if external_change.is_some() { 2 } else { 1 });
        let last = checks
            .last()
            .unwrap()
            .result
            .verification_evidence
            .as_ref()
            .unwrap();
        assert_eq!(last.before, *report.workspace_snapshot.as_ref().unwrap());
        let [registered] = report.verified_checks.as_slice() else {
            panic!("the registered check must still pass on the current snapshot");
        };
        assert_eq!(registered.criterion_id, "build");
        assert_eq!(registered.evidence.as_ref().unwrap().before, last.before);
        assert_eq!(
            last.exit_code,
            Some(i32::from(expected != RunOutcome::Completed))
        );
        assert_eq!(
            fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
            TARGET
        );
        assert_eq!(
            fs::read_to_string(&guard).unwrap(),
            external_change.unwrap_or("guard=on\n")
        );
        let completions: Vec<_> = store
            .read(id, 0)
            .unwrap()
            .into_iter()
            .filter_map(|entry| match entry.event {
                Event::CompletionEvaluated { snapshot, .. } => Some(snapshot),
                _ => None,
            })
            .collect();
        if expected == RunOutcome::Completed {
            assert_eq!(completions, std::slice::from_ref(&last.before));
        } else {
            assert!(completions.is_empty());
        }
    }
}

#[test]
fn closeout_rechecks_a_triggered_regression_after_the_implementation_changes() {
    let initial = "boundary = 19\n";
    for (implementation, expected_outcome, exit) in [
        ("boundary = 18\n", "completed", 0),
        ("boundary = 17\n", "blocked", 1),
    ] {
        let fixture = Fixture::new(initial);
        let criterion = json!({
            "id": "regression", "requirement": "The changed source satisfies the registered boundary",
            "kind": "behavior", "after_write":"regression.txt",
            "argv": ["/bin/sh", "-c", "test -s regression.txt && test \"$(cat app.py)\" = 'boundary = 18'"]
        })
        .to_string();
        let actions = [
            tool_action(
                json!({"tool":"write_file","path":"regression.txt","contents":"expect boundary 18\n","expected_sha256":null}),
            ),
            tool_action(patch_call(initial, initial, implementation)),
        ];
        let status = fixture.run(
            &[
                "run",
                "--profile",
                "baseline",
                "Add the boundary regression and correct the implementation",
                "--accept",
                &criterion,
                "--max-tools",
                "4",
            ],
            &actions,
            exit,
        );
        assert_eq!(status["outcome"], expected_outcome);
        let proof: Vec<_> = plan_events(&fixture)
            .into_iter()
            .filter_map(|event| event["result"].get("verification_evidence").cloned())
            .collect();
        assert_eq!(proof.len(), 2, "{proof:?}");
        assert_eq!(proof[0]["exit_code"], 1);
        assert_eq!(proof[1]["exit_code"], exit);
        assert_ne!(proof[0]["before"], proof[1]["before"]);
        assert_eq!(proof[1]["after"], status["report"]["workspace_snapshot"]);
        assert_eq!(status["report"]["tools"], 4);
        assert_eq!(status["report"]["steps"], if exit == 0 { 3 } else { 5 });
    }
}

#[test]
fn closeout_recheck_respects_the_trigger_path_and_tool_budget() {
    let initial = "boundary = 19\n";
    for (trigger, budget, expected_checks) in [("other.txt", "4", 0), ("regression.txt", "3", 1)] {
        let fixture = Fixture::new(initial);
        let check = json!({
            "id": "regression", "requirement":"The implementation agrees with the regression",
            "kind":"behavior", "after_write":trigger,
            "argv":["/bin/sh", "-c", "test -s regression.txt && test \"$(cat app.py)\" = 'boundary = 18'"]
        }).to_string();
        let report = fixture.run(
            &["run", "--profile", "baseline", "Implement the boundary with a regression", "--accept", &check, "--max-tools", budget],
            &[
                tool_action(json!({"tool":"write_file","path":"regression.txt","contents":"expect boundary 18\n","expected_sha256":null})),
                tool_action(patch_call(initial, initial, "boundary = 18\n")),
            ],
            1,
        );
        assert_eq!(report["outcome"], "blocked");
        let events = plan_events(&fixture);
        assert_eq!(
            events
                .iter()
                .filter(|event| event["intent"]["call"]["tool"] == "verify")
                .count(),
            expected_checks
        );
        assert_eq!(
            fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
            "boundary = 18\n"
        );
    }
}

#[test]
fn last_ordinary_write_runs_authorized_closeout_within_the_tool_budget() {
    for (flags, expected, expected_checks) in [
        (&[][..], "completed", 2),
        (&["--review-before-completion"], "budget_exhausted", 2),
        (&["--max-tools", "3"], "budget_exhausted", 1),
    ] {
        let fixture = Fixture::new("");
        let regression = json!({
            "id": "regression",
            "requirement": "The registered test file exists",
            "argv": ["test", "-f", "regression.rs"],
            "after_write": "regression.rs"
        })
        .to_string();
        let format = json!({
            "id": "format",
            "requirement": "The test file is formatted",
            "argv": ["rustfmt", "--check", "--edition", "2024", "--config", "skip_children=true", "regression.rs"]
        })
        .to_string();
        let mut arguments = vec![
            "run",
            "Create the registered test in `regression.rs`",
            "--accept",
            &regression,
            "--accept",
            &format,
            "--max-steps",
            "1",
            "--format-on-closeout",
            "format",
            "--allow-command",
            r#"["rustfmt","--edition","2024","--config","skip_children=true","regression.rs"]"#,
        ];
        arguments.extend_from_slice(flags);
        let status = fixture.run(
            &arguments,
            &[json!({"action": "tool", "call": {
                "tool": "write_file", "path": "regression.rs",
                "contents": "fn regression( ){}\n", "expected_sha256": null
            }})],
            i32::from(expected != "completed"),
        );
        let report = &status["report"];
        assert_eq!(report["outcome"], expected);
        assert_eq!(report["steps"], 1);
        let checks = report["verified_checks"].as_array().unwrap();
        assert_eq!(checks.len(), expected_checks);
        for check in checks {
            assert_eq!(check["evidence"]["after"], report["workspace_snapshot"]);
        }
        let source = fs::read_to_string(fixture.workspace.join("regression.rs")).unwrap();
        assert_eq!(
            source,
            if expected_checks == 2 {
                "fn regression() {}\n"
            } else {
                "fn regression( ){}\n"
            }
        );
    }
}

#[test]
fn minimal_loop_records_model_finish_without_turning_failed_checks_into_passes() {
    let fixture = Fixture::new("original\n");
    let check = fixture.acceptance("target", "different\n");
    let status = fixture.run(
        &[
            "run",
            "Comparison fixture",
            "--accept",
            &check,
            "--minimal-loop",
        ],
        &[verify("behavior")],
        0,
    );
    assert_eq!(status["outcome"], "completed");
    assert_eq!(
        status["report"]["missing_checks"],
        json!([
            {"criterion_id": "behavior", "reason": "failed"}
        ])
    );
    assert_eq!(status["report"]["verified_checks"], json!([]));
}
