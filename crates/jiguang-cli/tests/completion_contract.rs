use std::{fs, path::PathBuf, process::Command};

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
    assert!(events.iter().any(|row| {
        row["error"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("declared missing source"))
    }));
    assert!(events.iter().any(|row| {
        row["error"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("already failed on this snapshot"))
    }));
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
    assert!(events.iter().any(|row| {
        row["error"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("Connect new files"))
    }));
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
    assert!(plan_events(&fixture).iter().any(|row| {
        row["error"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("leave one local tool slot"))
    }));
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
    assert!(plan_events(&fixture).iter().any(|row| {
        row["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Cite current read_file evidence"))
    }));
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
            event["kind"] == "model_finished"
                && event["error"]["message"]
                    .as_str()
                    .is_some_and(|error| error.contains(message))
        }));
    }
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
        &["run", "Add `tests/regression.rs`", "--accept", &check],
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
        &["run", "Create the regression fixture", "--accept", &check],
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
        &["run", "Accept age 18", "--accept", &accept],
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
fn a_well_formed_stale_edit_digest_still_blocks_the_run() {
    let fixture = Fixture::new("boundary = 20\n");
    let accept = fixture.acceptance("expected", "boundary = 18\n");
    let status = fixture.run(
        &["run", "Accept age 18", "--accept", &accept],
        &[json!({"action":"tool", "call":{
            "tool":"write_file", "path":"app.py", "contents":"boundary = 18\n",
            "expected_sha256":jiguang_platform::storage::artifacts::sha256(b"boundary = 19\n")
        }})],
        1,
    );
    assert_eq!(status["outcome"], "blocked");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("app.py")).unwrap(),
        "boundary = 20\n"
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
