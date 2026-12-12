//! Exercise the real HTTP adapters and CLI with local stream fixtures.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use jiguang_platform::storage::artifacts::sha256;
use serde_json::{Value, json};

#[test]
fn loads_explicit_project_rules_on_run_and_refreshes_them_on_resume() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("docs")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("AGENTS.md"),
        concat!(
            "<!-- jiguang:include docs/engineering rules.md -->\n",
            "<!-- jiguang:include docs/engineering rules.md -->\n",
            "# Root engineering requirements\n",
            "[Additional examples](docs/examples.md)\n",
            "\n```md\n<!-- jiguang:include docs/example-only.md -->\n```\n"
        ),
    )
    .unwrap();
    let rules = root.join("docs/engineering rules.md");
    fs::write(
        &rules,
        "PROJECT_RULE_FIRST\n<!-- jiguang:include examples.md -->\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/examples.md"),
        "REFERENCE_BODY_NOT_IMPORTED\n",
    )
    .unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        [0, 1].map(|_| {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            let reply = json!({
                "type":"response.completed","response":{"status":"completed","output":[
                    function_call("request_input", json!({"message":"Fixture paused."}))
                ],"usage":{"input_tokens":500,"output_tokens":20}}
            });
            send_body(&mut stream, &format!("data: {reply}\n\n"));
            request
        })
    });
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(temp.path().join("state"))
            .env("NO_PROXY", "127.0.0.1")
            .env("JIGUANG_TEST_API_KEY", "test-only-token");
        command
    };
    let first = cli()
        .args([
            "run",
            "Verify the project.",
            "--verify",
            r#"["true"]"#,
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-steps",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("Run outcome: NeedsInput"),
        "{first:?}"
    );
    fs::write(&rules, "PROJECT_RULE_UPDATED\n").unwrap();
    let resumed = cli().arg("resume").output().unwrap();
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("Run outcome: NeedsInput"),
        "{resumed:?}"
    );
    let [first, resumed] = server.join().unwrap();
    for (request, active, previous) in [
        (first, "PROJECT_RULE_FIRST", "PROJECT_RULE_UPDATED"),
        (resumed, "PROJECT_RULE_UPDATED", "PROJECT_RULE_FIRST"),
    ] {
        let request = request.to_string();
        assert!(request.contains("Root engineering requirements"));
        assert_eq!(request.matches(active).count(), 1);
        assert!(!request.contains(previous));
        assert!(!request.contains("REFERENCE_BODY_NOT_IMPORTED"));
    }
}

#[test]
fn task_file_pins_a_section_across_resume_and_updates_it_on_revision() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let design = repo.join("design.md");
    let source =
        |version| format!("# Design\n## Required\n{version}\n## Background\nOPTIONAL_BODY\n");
    fs::write(&design, source("PINNED_FIRST_VERSION")).unwrap();
    let contract = temp.path().join("task.json");
    fs::write(&contract, serde_json::to_vec(&json!({
        "goal": "Read the selected design section.",
        "acceptance_criteria": [{"id":"compile","requirement":"Run the authorized check","argv":["true"]}],
        "documents": [{
            "id":"design","path":"design.md","title":"Design","summary":"Behavior contract",
            "heading":"Required","required":true
        }]
    })).unwrap()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        [0, 1, 2].map(|_| {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            let reply = json!({
                "type":"response.completed","response":{"status":"completed","output":[
                    function_call("request_input", json!({"message":"Fixture paused."}))
                ],"usage":{"input_tokens":500,"output_tokens":20}}
            });
            send_body(&mut stream, &format!("data: {reply}\n\n"));
            request
        })
    });
    let data = temp.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(&data)
            .env("NO_PROXY", "127.0.0.1")
            .env("JIGUANG_TEST_API_KEY", "test-only-token");
        command
    };
    let first = cli()
        .args(["run", "--task-file"])
        .arg(&contract)
        .args([
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-steps",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("Run outcome: NeedsInput"),
        "{first:?}"
    );
    let workspace = fs::read_dir(&data).unwrap().next().unwrap().unwrap().path();
    let memory = fs::read_dir(workspace)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("memory")))
        .find(|path| path.join("index.json").is_file())
        .unwrap();
    for name in ["checkpoint.md", "index.json"] {
        fs::remove_file(memory.join(name)).unwrap();
    }
    fs::write(&design, source("PINNED_REVISED_VERSION")).unwrap();
    let resumed = cli().arg("resume").output().unwrap();
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("Run outcome: NeedsInput"),
        "{resumed:?}"
    );
    assert!(memory.join("checkpoint.md").is_file());
    let revised = cli()
        .args(["revise", "--task-file"])
        .arg(&contract)
        .output()
        .unwrap();
    assert!(revised.status.success(), "{revised:?}");
    let resumed = cli().arg("resume").output().unwrap();
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("Run outcome: NeedsInput"),
        "{resumed:?}"
    );
    let requests = server.join().unwrap();
    for (request, expected) in requests.iter().zip([
        "PINNED_FIRST_VERSION",
        "PINNED_FIRST_VERSION",
        "PINNED_REVISED_VERSION",
    ]) {
        let prompt = request.to_string();
        assert_eq!(prompt.matches(expected).count(), 1);
        assert!(!prompt.contains("OPTIONAL_BODY"));
    }
    let view: Value =
        serde_json::from_slice(&fs::read(memory.join("index.json")).unwrap()).unwrap();
    assert_eq!(view["revision"], 2);
    assert_eq!(fs::read_dir(memory.join("documents")).unwrap().count(), 2);
}

#[test]
fn compact_delivery_verifies_missing_file_creation_after_the_last_model_token() {
    assert_compact_delivery(FormatCloseout::Unconfigured);
}

#[test]
fn late_budget_rechecks_baseline_failure_and_delivers_the_missing_regression() {
    assert_late_regression(false);
}

#[test]
fn compiler_diagnostic_is_repaired_and_rechecked_before_creating_the_regression() {
    assert_late_regression(true);
}

fn assert_late_regression(compiler: bool) {
    const BROKEN: &str = "pub fn production() -> u8 { helper() }";
    const REPAIRED: &str = "pub fn production() -> u8 { helper() }\nfn helper() -> u8 { 1 }";
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(root.join("tests")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let (profile, behavior, write) = if compiler {
        let initial = "compile_error!(\"Original behavior fails\");\n";
        fs::write(root.join("production.rs"), initial).unwrap();
        (
            "openai-responses-v4",
            json!({"id":"behavior","requirement":"Production compiles","argv":[
                "rustc", "--crate-type=lib", "--emit=metadata", "-o", directory.path().join("proof.rmeta"), "production.rs"
            ]}),
            json!({"path":"production.rs","contents":BROKEN,"expected_sha256":sha256(initial.as_bytes())}),
        )
    } else {
        (
            "openai-responses-v3",
            json!({"id":"behavior","requirement":"Production exists","argv":["test","-f","production.txt"]}),
            json!({"path":"production.txt","contents":"ready","expected_sha256":null}),
        )
    };
    let data = directory.path().join("state");
    let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
    command
        .arg("--workspace")
        .arg(&root)
        .arg("--data-dir")
        .arg(&data);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut turns = vec![
            function_call("verify", json!({"criterion_id":"behavior"})),
            function_call("write_file", write),
        ];
        if compiler {
            turns.push(function_call(
                "edit_file",
                json!({
                    "path":"production.rs", "version_id":4, "edits":[{"old":BROKEN,"new":REPAIRED}]
                }),
            ));
        }
        turns.push(function_call(
            "create_file",
            json!({
                "path":"tests/regression.rs", "contents":"fn regression() {}\n"
            }),
        ));
        let final_index = turns.len() - 1;
        for (index, output) in turns.into_iter().enumerate() {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            if compiler && index == 2 {
                assert_eq!(request["tools"].as_array().unwrap().len(), 1);
                assert_eq!(request["tools"][0]["name"], "edit_file");
                let prompt = request.to_string();
                assert!(prompt.contains("error[E0425]"));
                assert!(prompt.contains("helper()"));
            }
            if index == final_index {
                assert_eq!(request["tools"].as_array().unwrap().len(), 1);
                assert_eq!(request["tools"][0]["name"], "create_file");
                assert!(
                    request
                        .to_string()
                        .contains(r#"\"verified_checks\":[\"behavior\"]"#)
                );
            }
            let response = json!({"type": "response.completed", "response": {
                "status": "completed", "output": [output], "usage": {"input_tokens":1400, "output_tokens":100}
            }});
            send_body(&mut stream, &format!("data: {response}\n\n"));
        }
    });
    let result = command.args([
        "run", "Reproduce the missing production file, create it, then add the required regression.",
        "--accept", &behavior.to_string(),
        "--accept", r#"{"id":"regression","requirement":"Regression exists","argv":["test","-f","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
        "--accept", r#"{"id":"format","requirement":"Check format","argv":["rustfmt","--check","--edition","2024","--config","skip_children=true","tests/regression.rs"]}"#,
        "--format-on-closeout", "format", "--allow-command",
        r#"["rustfmt","--edition","2024","--config","skip_children=true","tests/regression.rs"]"#,
        "--model", "fixture", "--profile", profile,
        "--endpoint", &endpoint, "--api-key-env", "JIGUANG_TEST_LATE_RECHECK_KEY",
        "--max-tokens", if compiler { "9600" } else { "9000" },
        "--max-output-tokens", "3500", "--request-timeout", "3",
    ]).env("JIGUANG_TEST_LATE_RECHECK_KEY", "test-only-token").output().unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    server.join().unwrap();
    assert_eq!(
        fs::read_to_string(root.join("tests/regression.rs")).unwrap(),
        "fn regression() {}\n"
    );
    let events = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace")
        .arg(&root)
        .arg("--data-dir")
        .arg(&data)
        .args(["status", "--events"])
        .output()
        .unwrap();
    let evidence: Vec<_> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["result"]["verification_evidence"]["criterion_id"] == "behavior")
        .map(|event| {
            event["result"]["verification_evidence"]["exit_code"]
                .as_i64()
                .unwrap()
        })
        .collect();
    if compiler {
        assert_eq!(evidence, [1, 1, 0, 0]);
        assert_eq!(
            fs::read_to_string(root.join("production.rs")).unwrap(),
            REPAIRED
        );
    } else {
        assert_eq!(evidence, [1, 0, 0]);
    }
}

#[test]
fn resume_reuses_the_current_snapshot_compiler_diagnostic_and_read() {
    assert_resumed_compiler_closeout("30000", false);
}

#[test]
fn resume_preserves_current_compiler_evidence_in_compact_closeout() {
    assert_resumed_compiler_closeout("13500", true);
}

fn assert_resumed_compiler_closeout(max_tokens: &str, expects_compact: bool) {
    const BROKEN: &str = "pub fn production() -> u8 { helper() }";
    const FIXED: &str = "pub fn production() -> u8 { helper() }\nfn helper() -> u8 { 1 }";
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(directory.path().join("state"));
        command
    };
    let seed = directory.path().join("seed.json");
    fs::write(&seed, json!([
        {"action":"tool","call":{"tool":"write_file","path":"production.rs","contents":BROKEN,"expected_sha256":null}},
        {"action":"tool","call":{"tool":"verify","criterion_id":"compile"}},
        {"action":"tool","call":{"tool":"read_file","path":"production.rs","start_line":1,"end_line":20}},
        {"action":"needs_input","message":"Seed stopped after confirming the compiler failure."}
    ]).to_string()).unwrap();
    let behavior = json!({"id":"compile","requirement":"Production compiles","argv":[
        "rustc", "--crate-type=lib", "--emit=metadata", "-o", directory.path().join("proof.rmeta"), "production.rs"
    ]});
    let original = cli()
        .args([
            "run",
            "--profile",
            "baseline",
            "Implement the helper and verify.",
            "--accept",
            &behavior.to_string(),
            "--fake-script",
        ])
        .arg(&seed)
        .output()
        .unwrap();
    assert_eq!(original.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&original.stderr).contains("Tool: read_file"));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut edit = accept_until(&listener, deadline);
        let (request, _) = read_request(&edit);
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        assert_eq!(request["tools"][0]["name"], "edit_file");
        assert!(request.to_string().contains("error[E0425]"));
        let call = function_call(
            "edit_file",
            json!({
                "path":"production.rs","version_id":3,"edits":[{"old":BROKEN,"new":FIXED}]
            }),
        );
        let response = json!({"type":"response.completed","response":{
            "status":"completed","output":[call],"usage":{"input_tokens":600,"output_tokens":200}
        }});
        send_body(&mut edit, &format!("data: {response}\n\n"));
        let mut finish = accept_until(&listener, deadline);
        let (request, _) = read_request(&finish);
        assert_eq!(request.get("tools").is_none(), expects_compact, "{request}");
        let output_text = if expects_compact {
            let input = request["input"].as_array().unwrap();
            assert_eq!(input.len(), 1);
            let facts: Value = serde_json::from_str(input[0]["content"].as_str().unwrap()).unwrap();
            assert_eq!(facts["missing_criteria"], json!([]));
            let checks = facts["observed_checks"].as_array().unwrap();
            assert!(checks.iter().any(|check| {
                check["criterion_id"] == "compile"
                    && check["exit_code"] == 0
                    && check["matches_workspace"] == true
            }));
            json!({"outcome":"finish","message":"The helper compiles."}).to_string()
        } else {
            assert!(
                request
                    .to_string()
                    .contains("registered acceptance checks have passed")
            );
            "The helper compiles.".to_owned()
        };
        let response = json!({"type":"response.completed","response":{
            "status":"completed","output":[{"type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":output_text}]}],
            "usage":{"input_tokens":600,"output_tokens":50}
        }});
        send_body(&mut finish, &format!("data: {response}\n\n"));
    });
    let output = cli()
        .args([
            "resume",
            "--model",
            "fixture",
            "--profile",
            "openai-responses-v5",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_RESUMED_COMPILER_KEY",
            "--max-tokens",
            max_tokens,
            "--max-output-tokens",
            "3500",
            "--request-timeout",
            "5",
        ])
        .env("JIGUANG_TEST_RESUMED_COMPILER_KEY", "test-only-token")
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    assert!(!stderr.contains("Tool: read_file"));
    assert_eq!(stderr.matches("Tool: verify").count(), 1, "{stderr}");
    assert_eq!(
        fs::read_to_string(root.join("production.rs")).unwrap(),
        FIXED
    );
    let status = cli().args(["status", "--json"]).output().unwrap();
    assert!(status.status.success());
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let report = &status["report"];
    assert_eq!(report["outcome"], "completed");
    let checks = report["verified_checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1);
    let check = &checks[0];
    assert_eq!(check["criterion_id"], "compile");
    assert_eq!(check["evidence"]["exit_code"], 0);
    assert_eq!(check["evidence"]["before"], report["workspace_snapshot"]);
    assert_eq!(check["evidence"]["after"], report["workspace_snapshot"]);
}

#[test]
fn resumed_regression_reuses_a_sibling_example_and_rechecks_the_test() {
    let temp = seed_registered_regression(
        "fn fixture_uses_status_events() {}
",
    );
    let root = temp.path().join("repo");
    let cli = || regression_cli(temp.path());
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (request, _) = read_request(&connection);
        let prompt = request.to_string();
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        assert_eq!(request["tools"][0]["name"], "edit_file");
        assert!(prompt.contains("fixture_uses_status_events"));
        assert!(
            prompt.contains("assertion `left == right` failed"),
            "{prompt}"
        );
        let call = function_call(
            "edit_file",
            json!({
                "path":"tests/regression.rs","version_id":4,
                "edits":[{"old":"let actual = 4;","new":"let actual = 2;"}]
            }),
        );
        let response = json!({"type":"response.completed","response":{"status":"completed",
            "output":[call],"usage":{"input_tokens":900,"output_tokens":150}}});
        send_body(&mut connection, &format!("data: {response}\n\n"));
    });
    let output = cli().args([
        "resume","--model","fixture","--profile","openai-responses-v6","--endpoint",&endpoint,
        "--api-key-env","JIGUANG_TEST_REGRESSION_RESUME_KEY",
        "--max-tokens","10000","--request-timeout","5","--format-on-closeout","regression",
        "--allow-command",r#"["rustfmt","--edition","2024","--config","skip_children=true","tests/regression.rs"]"#,
    ]).env("JIGUANG_TEST_REGRESSION_RESUME_KEY","test-only-token").output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    let result = fs::read_to_string(root.join("tests/regression.rs")).unwrap();
    assert!(result.contains("assert_eq!(actual, 2);"));
    assert!(result.contains("let actual = 2;"));
}

#[test]
fn registered_repair_can_inspect_siblings_and_retest_before_other_checks() {
    assert_registered_repair("openai-responses-v7");
}

#[test]
fn focused_repair_keeps_both_halves_of_a_working_sibling_example() {
    assert_registered_repair("openai-responses-v8");
}

#[test]
fn focused_repair_uses_a_complete_observation_over_four_kibibytes() {
    assert_registered_repair("openai-responses-v9");
}

fn assert_registered_repair(profile: &'static str) {
    let keeps_output_example = !profile.ends_with("v7");
    let large_source = profile.ends_with("v9");
    let example = format!(
        "fn fixture_uses_status_events() {{}}
{}fn read_durable_output() {{}}
",
        "// Relevant setup recorded in the same working fixture.
"
        .repeat(40)
    );
    let temp = seed_registered_regression_sized(&example, large_source);
    let cli = || regression_cli(temp.path());
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let turns = ["search", "read_file", "edit_file", "edit_file"];
        for (index, tool) in turns.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_request(&connection);
            let prompt = request.to_string();
            let tools = request["tools"].as_array().unwrap();
            assert!(tools.iter().any(|spec| spec["name"] == tool), "{prompt}");
            let args = match index {
                0 => json!({"query":"fixture_uses_status_events","path":"tests"}),
                1 => {
                    assert!(prompt.contains("Sibling test search"), "{prompt}");
                    json!({"path":"tests/example.rs","start_line":1,"end_line":42})
                }
                2 | 3 => {
                    let (_, rest) = prompt.split_once("with version_id ").unwrap();
                    let version: usize = rest.split('.').next().unwrap().parse().unwrap();
                    if index == 2 {
                        assert!(prompt.contains("fixture_uses_status_events"), "{prompt}");
                        assert_eq!(prompt.contains("read_durable_output"), keeps_output_example);
                        assert!(!tools.iter().any(|spec| spec["name"] == "search"));
                        json!({"path":"tests/regression.rs","version_id":version,
                            "edits":[{"old":"let actual = 4;","new":"let actual = 3;
    let actual = actual + 0;"}]})
                    } else {
                        assert!(prompt.contains("left: 3"), "{prompt}");
                        json!({"path":"tests/regression.rs","version_id":version,
                            "edits":[{"old":"let actual = 3;","new":"let actual = 2;"}]})
                    }
                }
                _ => unreachable!(),
            };
            let response = json!({"type":"response.completed","response":{"status":"completed",
                "output":[function_call(tool, args)],"usage":{"input_tokens":900,"output_tokens":150}}});
            send_body(
                &mut connection,
                &format!(
                    "data: {response}

"
                ),
            );
        }
    });
    let output = cli().args([
        "resume","--model","fixture","--profile",profile,"--endpoint",&endpoint,
        "--api-key-env","JIGUANG_TEST_REGRESSION_RESUME_KEY",
        "--max-tokens","32000","--request-timeout","5","--format-on-closeout","regression",
        "--allow-command",r#"["rustfmt","--edition","2024","--config","skip_children=true","tests/regression.rs"]"#,
    ]).env("JIGUANG_TEST_REGRESSION_RESUME_KEY","test-only-token").output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let checks: Vec<_> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .filter_map(|event| {
            event["intent"]["call"]["criterion_id"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(
        checks,
        ["regression", "regression", "regression", "quality"]
    );
}

fn regression_cli(root: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_jiguang"));
    cmd.arg("--workspace")
        .arg(root.join("repo"))
        .arg("--data-dir")
        .arg(root.join("state"));
    cmd
}

fn seed_registered_regression(example: &str) -> tempfile::TempDir {
    seed_registered_regression_sized(example, false)
}

fn seed_registered_regression_sized(example: &str, large_source: bool) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"resumed-regression\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(root.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    fs::write(root.join("tests/example.rs"), example).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let cli = || regression_cli(temp.path());
    let script = temp.path().join("seed.json");
    let leading = if large_source {
        "// Setup lines retained in the exact current test file source and used for regression debugging.\n".repeat(52)
    } else {
        String::new()
    };
    let contents = format!(
        "{leading}#[test]\nfn checks_fixture() {{\n    let actual = 4;\n    assert_eq!(actual, 2);\n}}\n"
    );
    fs::write(
        &script,
        json!([
            {"action":"tool","call":{"tool":"read_file","path":"tests/example.rs"}},
            {"action":"tool","call":{"tool":"write_file","path":"tests/regression.rs",
                "contents":contents, "expected_sha256":null}},
            {"action":"needs_input","message":"Stop after the automatic regression check."}
        ])
        .to_string(),
    )
    .unwrap();
    let seed = cli().args([
        "run","Fix the fixture and keep the registered assertion.",
        "--accept",r#"{"id":"regression","requirement":"Keep the asserted expectation","argv":["cargo","test","--offline","--test","regression"],"after_write":"tests/regression.rs"}"#,
        "--accept",r#"{"id":"quality","requirement":"Check the final snapshot","argv":["true"]}"#,
        "--fake-script",
    ]).arg(&script).output().unwrap();
    assert_eq!(seed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&seed.stderr).contains("Tool: verify"),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    temp
}

#[test]
fn registered_format_closeout_rechecks_everything_without_another_model_turn() {
    assert_compact_delivery(FormatCloseout::Authorized);
    assert_compact_delivery(FormatCloseout::TightBudget);
}

#[test]
fn resumed_format_closeout_uses_the_granted_formatter_without_a_model_turn() {
    assert_compact_delivery(FormatCloseout::AuthorizedOnResume);
}

#[test]
fn resumed_format_closeout_can_finish_at_the_cumulative_task_token_limit() {
    assert_resumed_format_closeout_at_task_limit(false, true);
}

#[tokio::test]
async fn a_missing_model_credential_does_not_block_local_write_reconciliation() {
    const KEY: &str = "JIGUANG_TEST_RECOVERY_CREDENTIAL";
    for conflict in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q", "--template="])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let execution_id = seed_pending_write(
            directory.path(),
            jiguang_core::model::ModelBinding::Responses {
                model: "fixture".into(),
                endpoint,
                api_key_env: Some(KEY.into()),
            },
        )
        .await;
        let path = repo.join("answer.txt");
        if conflict {
            fs::write(&path, "independent edit\n").unwrap();
        }
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&repo)
                .arg("--data-dir")
                .arg(directory.path().join("state"))
                .env("NO_PROXY", "127.0.0.1")
                .env_remove(KEY);
            command
        };
        let output = cli().arg("resume").output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("Model requests: 0 | Tools: 0"), "{stdout}");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let events = || {
            let output = cli().args(["status", "--events"]).output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let ledger = events();
        if conflict {
            assert!(stdout.contains("Run outcome: Blocked"), "{stdout}");
            assert!(ledger.iter().any(|event| {
                event["kind"] == "recovery_blocked" && event["execution_id"] == execution_id
            }));
            assert!(!ledger.iter().any(|event| event["kind"] == "tool_finished"));
            let confirmed = cli()
                .args(["resume", "--acknowledge-uncertain"])
                .output()
                .unwrap();
            let trace = String::from_utf8(confirmed.stdout).unwrap();
            assert_eq!(confirmed.status.code(), Some(1), "{trace}");
            assert!(trace.contains("Run outcome: NeedsInput"), "{trace}");
            assert!(trace.contains("Model requests: 0 | Tools: 0"), "{trace}");
            assert!(events().iter().any(|event| {
                event["kind"] == "tool_finished"
                    && event["reconciled"] == true
                    && event["execution_id"] == execution_id
                    && event["result"]["status"] == "uncertain"
            }));
            assert_eq!(fs::read_to_string(path).unwrap(), "independent edit\n");
            assert!(!repo.join("unstarted.txt").exists());
            continue;
        }
        assert!(stdout.contains("Run outcome: NeedsInput"), "{stdout}");
        assert!(stdout.contains(KEY), "{stdout}");
        assert!(ledger.iter().any(|event| {
            event["kind"] == "tool_finished"
                && event["reconciled"] == true
                && event["execution_id"] == execution_id
                && event["result"]["status"] == "ok"
        }));
        assert!(
            ledger
                .iter()
                .any(|event| event["kind"] == "tool_batch_skipped")
        );
        assert!(!ledger.iter().any(|event| event["kind"] == "model_started"));
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let turns = [
                function_call("verify", json!({"criterion_id":"behavior"})),
                json!({"type":"message","content":[{"type":"output_text","text":"The check passed."}]}),
            ];
            for (index, turn) in turns.into_iter().enumerate() {
                let mut stream = accept_until(&listener, deadline);
                let (request, _) = read_request(&stream);
                if index == 0 {
                    let context = request.to_string();
                    assert!(
                        context.contains("Recovered recorded changes")
                            && context.contains("answer.txt")
                    );
                }
                let reply = json!({"type":"response.completed","response":{
                    "status":"completed","output":[turn],"usage":{"input_tokens":100,"output_tokens":2}
                }});
                send_body(&mut stream, &format!("data: {reply}\n\n"));
            }
        });
        let resumed = cli()
            .arg("resume")
            .env(KEY, "test-only-token")
            .output()
            .unwrap();
        server.join().unwrap();
        assert!(
            resumed.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&resumed.stdout),
            String::from_utf8_lossy(&resumed.stderr)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "ready\n");
        assert!(!repo.join("unstarted.txt").exists());
        assert_eq!(
            events()
                .iter()
                .filter(|event| {
                    event["kind"] == "tool_started"
                        && event["intent"]["call"]["tool"] == "write_file"
                })
                .count(),
            1
        );
    }
}

async fn seed_pending_write(
    root: &std::path::Path,
    binding: jiguang_core::model::ModelBinding,
) -> String {
    use jiguang_core::{
        event::{Event, Ledger},
        ports::{PlannedTool, ToolCall, ToolExecutor, ToolIntent, ToolStatus, WorkControl},
        run::{Budget, Run},
        task::{AcceptanceCriterion, Task},
    };
    use jiguang_platform::{
        storage::{artifacts::ArtifactStore, sqlite::SqliteStore},
        tools::WorkspaceTools,
        workspace::Workspace,
    };

    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work).unwrap();
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap();
    let task = Task {
        id: "interrupted-task".into(),
        revision: 1,
        goal: "Create answer.txt with the expected value.".into(),
        constraints: vec![],
        acceptance_criteria: vec![AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "The answer is ready.".into(),
            argv: ["grep", "-Fx", "ready", "answer.txt"]
                .map(str::to_owned)
                .to_vec(),
            kind: None,
            after_write: None,
        }],
        allowed_commands: vec![],
    };
    let artifacts = ArtifactStore::open(workspace.state.join(&task.id).join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    let mut ledger = Ledger::create(&mut store, task.clone(), None).unwrap();
    let run = Run {
        id: "interrupted-run".into(),
        resumed_from: None,
        task_revision: task.revision,
        baseline: tools.snapshot(&work).await.unwrap(),
        baseline_diff: None,
        budget: Budget::for_model(&binding),
        model: binding,
        profile: Default::default(),
        client: Some("jiguang-responses-v1".into()),
        user_input: String::new(),
        granted_commands: vec![],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    ledger
        .record(&mut store, Event::RunStarted { run }, &mut |_| {})
        .unwrap();
    let write = |path: &str| ToolCall::WriteFile {
        path: path.into(),
        expected_sha256: None,
        contents: "ready\n".into(),
    };
    let batch_id = "interrupted-batch".to_string();
    let execution_id = uuid::Uuid::new_v4().to_string();
    ledger
        .record(
            &mut store,
            Event::ToolBatchAccepted {
                batch_id: batch_id.clone(),
                calls: vec![
                    PlannedTool {
                        execution_id: execution_id.clone(),
                        call: write("answer.txt"),
                        replay: None,
                    },
                    PlannedTool {
                        execution_id: uuid::Uuid::new_v4().to_string(),
                        call: write("unstarted.txt"),
                        replay: None,
                    },
                ],
                assistant_replay: None,
                grounded_on: None,
            },
            &mut |_| {},
        )
        .unwrap();
    let call = write("answer.txt");
    let intent = ToolIntent {
        execution_id: execution_id.clone(),
        batch_id: Some(batch_id),
        effect: tools.prepare(&call, &work).unwrap(),
        call,
        replay: None,
    };
    ledger
        .record(
            &mut store,
            Event::ToolStarted {
                intent: intent.clone(),
            },
            &mut |_| {},
        )
        .unwrap();
    // Stop at the durable boundary after the write and before its receipt.
    let result = tools.execute(&intent, &work).await;
    assert_eq!(result.status, ToolStatus::Ok, "{}", result.output);
    execution_id
}

#[test]
fn resumed_format_closeout_at_the_token_limit_still_requires_requested_review() {
    assert_resumed_format_closeout_at_task_limit(true, true);
}

#[test]
fn resumed_format_closeout_works_without_a_model_credential() {
    assert_resumed_format_closeout_at_task_limit(false, false);
}

#[test]
fn local_format_closeout_without_credentials_keeps_requested_review_pending() {
    assert_resumed_format_closeout_at_task_limit(true, false);
}

fn assert_resumed_format_closeout_at_task_limit(require_review: bool, credential_available: bool) {
    const KEY: &str = "JIGUANG_TEST_CLOSEOUT_CREDENTIAL";
    const SOURCE: &str = "fn answer(){let n=42;}\n";
    const FORMATTED: &str = "fn answer() {\n    let n = 42;\n}\n";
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
    let formatter = [
        "rustfmt",
        "--edition",
        "2024",
        "--config",
        "skip_children=true",
        "answer.rs",
    ];
    let format_check = json!({
        "id":"format","requirement":"The resulting file is formatted.",
        "argv":["rustfmt","--check","--edition","2024","--config","skip_children=true","answer.rs"]
    });
    let behavior_check = json!({
        "id":"behavior","requirement":"The answer remains forty-two.",
        "argv":["grep","-E","let[ ]+n[ ]*=[ ]*42;","answer.rs"]
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let turns = [
            function_call(
                "write_file",
                json!({"path":"answer.rs","contents":SOURCE,"expected_sha256":null}),
            ),
            function_call("verify", json!({"criterion_id":"behavior"})),
            function_call("verify", json!({"criterion_id":"format"})),
        ];
        for (index, mut turn) in turns.into_iter().enumerate() {
            turn["call_id"] = json!(format!("closeout_{index}"));
            let mut stream = accept_until(&listener, deadline);
            read_request(&stream);
            let event = json!({"type":"response.completed","response":{
                "status":"completed","output":[turn],"usage":{"input_tokens":100,"output_tokens":2}
            }});
            send_body(&mut stream, &format!("data: {event}\n\n"));
        }
    });
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(directory.path().join("state"))
            .env("NO_PROXY", "127.0.0.1")
            .env(KEY, "test-only-token");
        command
    };
    let start = cli()
        .args([
            "run",
            "--profile",
            "baseline",
            "Create answer.rs and preserve the answer value.",
            "--accept",
            &behavior_check.to_string(),
            "--accept",
            &format_check.to_string(),
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            KEY,
            "--max-steps",
            "3",
            "--max-tokens",
            "60000",
            "--max-output-tokens",
            "128",
        ])
        .output()
        .unwrap();
    server.join().unwrap_or_else(|_| {
        panic!(
            "{}\n{}",
            String::from_utf8_lossy(&start.stdout),
            String::from_utf8_lossy(&start.stderr)
        )
    });
    assert_eq!(start.status.code(), Some(1));
    let trace = String::from_utf8(start.stdout).unwrap();
    assert!(trace.contains("Known tokens: 306"));
    assert!(
        trace.contains("Missing acceptance criteria: format"),
        "{trace}"
    );
    let resume = || {
        let mut command = cli();
        command.args(["resume", "--max-tokens", "306"]);
        if !credential_available {
            command.env_remove(KEY);
        }
        command
    };
    let grant = serde_json::to_string(&formatter).unwrap();
    if !require_review {
        for stopped in [
            resume().output().unwrap(),
            resume()
                .args([
                    "--max-tools",
                    "2",
                    "--format-on-closeout",
                    "format",
                    "--allow-command",
                    &grant,
                ])
                .output()
                .unwrap(),
        ] {
            if credential_available {
                assert_eq!(stopped.status.code(), Some(1));
                let trace = String::from_utf8(stopped.stdout).unwrap();
                assert!(
                    trace.contains("Task token budget exhausted. 0 tokens remain"),
                    "{trace}"
                );
                assert!(trace.contains("Model requests: 0 | Tools: 0"), "{trace}");
            } else {
                assert_eq!(stopped.status.code(), Some(2));
                assert!(String::from_utf8_lossy(&stopped.stderr).contains(&format!("Set {KEY}")));
            }
        }
    }
    assert_eq!(fs::read_to_string(root.join("answer.rs")).unwrap(), SOURCE);
    let mut closeout = resume();
    closeout.args([
        "--max-tools",
        "3",
        "--format-on-closeout",
        "format",
        "--allow-command",
        &grant,
    ]);
    if require_review {
        closeout.arg("--review-before-completion");
    }
    let output = closeout.output().unwrap();
    let trace = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        output.status.success(),
        !require_review,
        "{trace}\n{stderr}"
    );
    if require_review {
        if credential_available {
            assert!(trace.contains("Run outcome: BudgetExhausted"), "{trace}");
        } else {
            assert!(
                trace.contains("Run outcome: NeedsInput"),
                "{trace}\n{stderr}"
            );
            assert!(trace.contains(&format!("Set {KEY}")), "{trace}");
        }
    } else {
        assert!(trace.contains("Run outcome: Completed"), "{trace}");
    }
    assert!(
        trace.contains("Model requests: 0 | Tools: 3 | Known tokens: 0"),
        "{trace}"
    );
    assert_eq!(
        fs::read_to_string(root.join("answer.rs")).unwrap(),
        FORMATTED
    );
    let status = cli().args(["status", "--json"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let report = &status["report"];
    let checks = report["verified_checks"].as_array().unwrap();
    assert_eq!(checks.len(), 2);
    assert!(checks.iter().all(
        |check| check["evidence"]["after"] == report["workspace_snapshot"]
            && check["evidence"]["before"] == report["workspace_snapshot"]
    ));
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events: Vec<Value> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect();
    let verdicts = events
        .iter()
        .filter(|event| event["kind"] == "completion_evaluated")
        .count();
    assert_eq!(verdicts, usize::from(!require_review));
    if !credential_available {
        let runs: Vec<_> = events
            .iter()
            .filter(|event| event["kind"] == "run_started")
            .collect();
        assert_eq!(
            runs.len(),
            2,
            "ineligible attempts must leave the ledger untouched"
        );
        assert!(runs[1]["run"]["client"].is_null());
    }
}

#[test]
fn passing_focused_edit_needs_neither_formatting_nor_another_model_turn() {
    assert_compact_delivery(FormatCloseout::AlreadyFormatted);
}

#[test]
fn registered_format_check_precedes_the_regression_and_is_reused_if_it_passes() {
    assert_compact_delivery(FormatCloseout::ProbeNeedsFormatting);
    assert_compact_delivery(FormatCloseout::ProbeAlreadyFormatted);
}

#[test]
fn registered_format_closeout_requires_scope_passing_behavior_and_tool_slots() {
    for case in [
        FormatCloseout::WrongFile,
        FormatCloseout::OtherFailure,
        FormatCloseout::ToolLimit,
    ] {
        assert_compact_delivery(case);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormatCloseout {
    Unconfigured,
    Authorized,
    TightBudget,
    AuthorizedOnResume,
    AlreadyFormatted,
    ProbeNeedsFormatting,
    ProbeAlreadyFormatted,
    WrongFile,
    OtherFailure,
    ToolLimit,
}

fn assert_compact_delivery(format: FormatCloseout) {
    const SOURCE: &str = "fn regression(){let n=1;}\n";
    const FORMATTED: &str = "fn regression() {\n    let n = 1;\n}\n";
    let probes_format = matches!(
        format,
        FormatCloseout::ProbeNeedsFormatting | FormatCloseout::ProbeAlreadyFormatted
    );
    let already_formatted = matches!(
        format,
        FormatCloseout::AlreadyFormatted | FormatCloseout::ProbeAlreadyFormatted
    );
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(root.join("tests")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let data = directory.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(&data);
        command
    };
    let script = directory.path().join("seed.json");
    fs::write(&script, r#"[
        {"action":"tool","call":{"tool":"write_file","path":"production.txt","contents":"ready","expected_sha256":null}},
        {"action":"tool","call":{"tool":"verify","criterion_id":"behavior"}},
        {"action":"needs_input","message":"Production is ready."}
    ]"#).unwrap();
    let mut seed = cli();
    let regression_argv = if format == FormatCloseout::OtherFailure {
        json!(["false"])
    } else {
        json!(["test", "-f", "tests/regression.rs"])
    };
    let regression = json!({"id":"regression", "requirement":"Create the regression", "argv":regression_argv, "after_write":"tests/regression.rs"});
    seed.args([
        "run", "Add tests/regression.rs as the regression file.",
        "--accept", r#"{"id":"behavior","requirement":"Keep production","argv":["test","-f","production.txt"]}"#,
        "--accept", &regression.to_string(),
    ]);
    if format != FormatCloseout::Unconfigured {
        seed.args(["--accept", r#"{"id":"format","requirement":"Check Rustfmt","argv":["rustfmt","--check","--edition","2024","--config","skip_children=true","tests/regression.rs"]}"#]);
    }
    let seed = seed.arg("--fake-script").arg(&script).output().unwrap();
    assert_eq!(
        seed.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let contents = if already_formatted { FORMATTED } else { SOURCE };
        for target in ["other.txt", "tests/regression.rs"] {
            let mut stream = accept_until(&listener, deadline);
            let (request, request_bytes) = read_request(&stream);
            let tools = request["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1, "{request}");
            assert_eq!(tools[0]["name"], "create_file");
            let properties = &tools[0]["parameters"]["properties"];
            assert_eq!(properties["path"]["enum"], json!(["tests/regression.rs"]));
            assert!(properties.get("expected_sha256").is_none());
            assert!(request.to_string().contains("regression file is missing"));
            let output = function_call("create_file", json!({"path":target,"contents":contents}));
            let usage = if target == "other.txt" {
                json!({"input_tokens":100,"output_tokens":50})
            } else {
                let input = request_bytes as u64 + 128;
                let output = request["max_output_tokens"].as_u64().unwrap();
                assert_eq!(150 + input + output, 6000);
                json!({"input_tokens":input,"output_tokens":output})
            };
            let event = json!({"type":"response.completed","response":{"status":"completed",
                "output":[output],"usage":usage}});
            send_body(&mut stream, &format!("data: {event}\n\n"));
        }
    });
    let mut resume = cli();
    resume.args([
        "resume",
        "--model",
        "fixture",
        "--profile",
        if probes_format {
            "openai-responses-v7"
        } else {
            "openai-responses-v2"
        },
        "--endpoint",
        &endpoint,
        "--api-key-env",
        "JIGUANG_TEST_COMPACT_KEY",
        "--max-tokens",
        "6000",
        "--request-timeout",
        "3",
    ]);
    if !matches!(
        format,
        FormatCloseout::Unconfigured | FormatCloseout::AuthorizedOnResume
    ) {
        let target = if format == FormatCloseout::WrongFile {
            "tests/other.rs"
        } else {
            "tests/regression.rs"
        };
        let rustfmt = json!([
            "rustfmt",
            "--edition",
            "2024",
            "--config",
            "skip_children=true",
            target
        ]);
        resume.args([
            "--format-on-closeout",
            "format",
            "--allow-command",
            &rustfmt.to_string(),
        ]);
    }
    if format == FormatCloseout::ToolLimit {
        resume.args(["--max-tools", "4"]);
    }
    if format == FormatCloseout::TightBudget {
        resume.args(["--max-tools", "7"]);
    }
    let output = resume
        .env("JIGUANG_TEST_COMPACT_KEY", "test-only-token")
        .output()
        .unwrap();
    server.join().unwrap();
    let completed = matches!(
        format,
        FormatCloseout::Authorized
            | FormatCloseout::TightBudget
            | FormatCloseout::AlreadyFormatted
            | FormatCloseout::ProbeNeedsFormatting
            | FormatCloseout::ProbeAlreadyFormatted
    );
    assert_eq!(
        output.status.code(),
        Some(if completed { 0 } else { 1 }),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join("other.txt").exists());
    let status = cli().args(["status", "--json"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(
        status["report"]["outcome"],
        if completed {
            "completed"
        } else {
            "budget_exhausted"
        }
    );
    assert_eq!(status["report"]["known_tokens"], 6000);
    let checks = status["report"]["verified_checks"].as_array().unwrap();
    let expected_checks = match format {
        FormatCloseout::Authorized
        | FormatCloseout::TightBudget
        | FormatCloseout::AlreadyFormatted
        | FormatCloseout::ProbeNeedsFormatting
        | FormatCloseout::ProbeAlreadyFormatted => 3,
        FormatCloseout::OtherFailure => 1,
        _ => 2,
    };
    assert_eq!(checks.len(), expected_checks);
    let snapshot = &status["report"]["workspace_snapshot"];
    assert!(snapshot["fingerprint"].is_string());
    for check in checks {
        assert_eq!(check["evidence"]["exit_code"], 0);
        assert_eq!(&check["evidence"]["after"], snapshot);
    }
    if already_formatted {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Tool: run_command"), "{stderr}");
    }
    if format == FormatCloseout::TightBudget {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.find("Tool: run_command").unwrap() < stderr.find("Tool: verify").unwrap());
    }
    if probes_format {
        let output = cli().args(["status", "--events"]).output().unwrap();
        let events: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let actions: Vec<_> = events
            .iter()
            .rev()
            .take_while(|event| event["kind"] != "run_started")
            .filter(|event| event["kind"] == "tool_started")
            .map(|event| &event["intent"]["call"])
            .filter_map(|call| {
                call["criterion_id"]
                    .as_str()
                    .or_else(|| call["tool"].as_str())
            })
            .collect();
        let checks: Vec<_> = actions.into_iter().rev().collect();
        if already_formatted {
            assert_eq!(checks, ["write_file", "format", "regression", "behavior"]);
        } else {
            assert_eq!(
                checks,
                [
                    "write_file",
                    "format",
                    "run_command",
                    "regression",
                    "behavior",
                    "format"
                ]
            );
        }
    }
    assert_eq!(
        fs::read_to_string(root.join("tests/regression.rs")).unwrap(),
        if completed { FORMATTED } else { SOURCE }
    );
    if format == FormatCloseout::AuthorizedOnResume {
        let rustfmt = json!([
            "rustfmt",
            "--edition",
            "2024",
            "--config",
            "skip_children=true",
            "tests/regression.rs"
        ]);
        let output = cli()
            .args([
                "resume",
                "--max-tokens",
                "100",
                "--format-on-closeout",
                "format",
                "--allow-command",
                &rustfmt.to_string(),
            ])
            .env("JIGUANG_TEST_COMPACT_KEY", "test-only-token")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let status = cli().args(["status", "--json"]).output().unwrap();
        let status: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(status["report"]["known_tokens"], 0);
        assert_eq!(
            status["report"]["verified_checks"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            fs::read_to_string(root.join("tests/regression.rs")).unwrap(),
            FORMATTED
        );
    }
}

#[test]
fn supplying_a_missing_model_credential_allows_resume_without_model_flags() {
    const KEY_ENV: &str = "JIGUANG_TEST_STARTUP_CREDENTIAL";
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
    let data = directory.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(&data)
            .env("NO_PROXY", "127.0.0.1")
            .env_remove(KEY_ENV);
        command
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let start = cli()
        .args([
            "run",
            "Check the task after supplying the key",
            "--verify",
            r#"["true"]"#,
            "--model",
            "resume-fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            KEY_ENV,
            "--profile",
            "openai-responses-v1",
            "--max-steps",
            "2",
            "--request-timeout",
            "3",
        ])
        .output()
        .unwrap();
    assert_eq!(start.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&start.stderr).contains(&format!("Set {KEY_ENV}")));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let status = || {
        let output = cli().args(["status", "--json"]).output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let first = status();
    assert!(first["run"].is_null());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        for output in [
            function_call("verify", json!({"criterion_id":"check-1"})),
            json!({"type":"message","content":[{"type":"output_text","text":"Checked."}]}),
        ] {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            assert_eq!(request["model"], "resume-fixture");
            let event = json!({"type":"response.completed","response":{"status":"completed","output":[output]}});
            send_body(&mut stream, &format!("data: {event}\n\n"));
        }
    });
    let resumed = cli()
        .arg("resume")
        .env(KEY_ENV, "test-only-token")
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server.join().unwrap();
    let final_status = status();
    assert_eq!(
        first["initial_run_settings"]["model"]["api_key_env"],
        KEY_ENV
    );
    assert_eq!(final_status["task"]["id"], first["task"]["id"]);
    assert_eq!(final_status["run"]["profile"], "openai-responses-v1");
    assert_eq!(final_status["run"]["budget"]["steps"], 2);
    assert!(final_status["run"]["resumed_from"].is_null());
    assert_eq!(final_status["outcome"], "completed");
    assert!(!final_status.to_string().contains("test-only-token"));
}

#[test]
fn both_responses_providers_drive_the_demo_and_receive_tool_history() {
    for (provider, model) in [("openai", "openai-fixture"), ("deepseek", "deepseek-flash")] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = thread::spawn(move || serve_demo(listener, provider, model));
        let output = demo_client(provider, model, &endpoint)
            .args(["--max-steps", "4", "--max-tools", "4"])
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("http_proxy", "http://127.0.0.1:1")
            .output()
            .unwrap();
        let sizes = server.join().expect("Responses fixture");
        assert!(
            output.status.success(),
            "{provider}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("Run outcome: Completed"));
        assert!(text.contains("Model requests: 4 | Tools: 4 | Known tokens: 20"));
        let events = String::from_utf8(output.stderr).unwrap();
        for (index, size) in sizes.into_iter().enumerate() {
            assert!(events.contains(&format!("Model request {} ({size} bytes)", index + 1)));
        }
    }
}

#[test]
fn remote_https_model_endpoint_still_uses_the_environment_proxy() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(10));
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "CONNECT provider.invalid:443 HTTP/1.1");
        stream
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
    });
    let result = demo_client("openai", "fixture", "https://provider.invalid/responses")
        .args(["--max-steps", "1"])
        .env("HTTPS_PROXY", &proxy)
        .env("https_proxy", &proxy)
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(result.status.code(), Some(1));
}

#[test]
fn budget_continuation_resumes_the_task_with_passed_checks() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    let data = directory.path().join("state");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(&data);
        command
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        for (index, output) in [
            function_call("verify", json!({"criterion_id": "check-1"})),
            json!({"type":"message","content":[{"type":"output_text","text":"Checked."}]}),
        ]
        .into_iter()
        .enumerate()
        {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            let input = request["input"].as_array().unwrap();
            let context: Value =
                serde_json::from_str(input[0]["content"].as_str().unwrap()).unwrap();
            let expected = if index == 0 {
                json!(["check-1"])
            } else {
                json!([])
            };
            assert_eq!(context["missing_criteria"], expected);
            let event = json!({"type":"response.completed","response":{"status":"completed","output":[output]}});
            send_body(&mut stream, &format!("data: {event}\n\n"));
        }
    });
    let output = cli()
        .args([
            "run",
            "--profile",
            "baseline",
            "Check the workspace",
            "--verify",
            r#"["true"]"#,
            "--model",
            "continuation-fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-steps",
            "1",
            "--max-runs",
            "2",
            "--request-timeout",
            "4",
        ])
        .env("JIGUANG_TEST_API_KEY", "test-only-token")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = cli().args(["status", "--events"]).output().unwrap();
    assert!(output.status.success());
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "run_started")
        .collect();
    let reports: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "run_settled")
        .collect();
    assert_eq!(starts.len(), 2);
    assert_eq!(reports.len(), 2);
    assert_eq!(starts[1]["run"]["resumed_from"], starts[0]["run"]["id"]);
    assert_eq!(reports[0]["report"]["outcome"], "budget_exhausted");
    assert_eq!(reports[1]["report"]["outcome"], "completed");
    assert_eq!(
        reports[1]["report"]["verified_checks"][0]["criterion_id"],
        "check-1"
    );
}

#[test]
fn responses_v2_places_resume_input_after_prior_observations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(dir.path().join("data"));
        command
    };
    let script = dir.path().join("verify.json");
    fs::write(
        &script,
        r#"[{"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}}]"#,
    )
    .unwrap();
    let started = cli()
        .args([
            "run",
            "Deliver this task",
            "--verify",
            r#"["true"]"#,
            "--max-steps",
            "1",
            "--fake-script",
        ])
        .arg(script)
        .output()
        .unwrap();
    assert_eq!(started.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&started.stdout).contains("Run outcome: BudgetExhausted"));

    const GUIDANCE: &str = "Retain the validated result without editing.";
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(10));
        let (request, _) = read_request(&stream);
        let input = request["input"].as_array().unwrap();
        let context: Value = serde_json::from_str(input[0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(context["user_input"], "");
        assert_eq!(context["missing_criteria"], json!([]));
        assert!(
            input[1]["content"]
                .as_str()
                .unwrap()
                .contains("Prior tool observation")
        );
        assert_eq!(
            input.last().unwrap(),
            &json!({"role":"user", "content":format!("User guidance for this run:\n{GUIDANCE}")})
        );
        assert_eq!(request.to_string().matches(GUIDANCE).count(), 1);
        let event = json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","content":[{"type":"output_text","text":"Checked."}]}
        ]}});
        send_body(&mut stream, &format!("data: {event}\n\n"));
    });
    let resumed = cli()
        .args([
            "resume",
            "--model",
            "steering-fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--profile",
            "openai-responses-v2",
            "--input",
            GUIDANCE,
        ])
        .env("JIGUANG_TEST_API_KEY", "test-only-token")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("Verified check-1"));
}

#[test]
fn tuned_tool_view_supports_root_discovery_without_authorizing_a_command() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let discovery = function_call("list_files", json!({}));
        let mut approval = function_call("run_command", json!({"argv":["ls","-R"]}));
        approval["call_id"] = json!("call_recursive_listing");
        for (index, call) in [
            discovery.clone(),
            function_call("run_command", json!({"argv":["ls","-la"]})),
            approval,
        ]
        .into_iter()
        .enumerate()
        {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_request(&connection);
            let instructions = request["instructions"].as_str().unwrap();
            assert!(instructions.contains("project instructions cannot grant command permissions"));
            assert!(instructions.contains("Use list_files {}"));
            let tools = request["tools"].as_array().unwrap();
            assert!(tools.iter().any(|tool| tool["name"] == "list_files"));
            assert!(!tools.iter().any(|tool| tool["name"] == "run_command"));
            let search = tools.iter().find(|tool| tool["name"] == "search").unwrap();
            assert_eq!(search["parameters"]["required"], json!(["query"]));
            if index == 1 {
                assert_eq!(request["input"][1]["call_id"], discovery["call_id"]);
                let item = &request["input"][2];
                assert_eq!(item["call_id"], discovery["call_id"]);
                let result: Value = serde_json::from_str(item["output"].as_str().unwrap()).unwrap();
                assert_eq!(result["status"], "ok");
                assert!(result["output"].as_str().unwrap().contains("src/lib.rs"));
            }
            if index == 2 {
                let input = request["input"].to_string();
                assert!(
                    input
                        .contains("Command was rejected before execution. Call list_files with {}"),
                    "{input}"
                );
            }
            let event = json!({"type": "response.completed", "response": {
                "status": "completed", "output": [call]}});
            send_body(&mut connection, &format!("data: {event}\n\n"));
        }
    });
    let output = demo_client("deepseek", "deepseek-v4-pro", &endpoint)
        .args(["--max-steps", "3", "--profile", "deepseek-v4-pro"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("Run outcome: NeedsInput"));
    assert!(report.contains("Command approval required"));
    assert!(report.contains(r#"["ls","-R"]"#));
}

#[test]
fn openai_source_profile_replays_versioned_edits_through_strict_responses() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let read = function_call(
            "read_file",
            json!({"path":"src/lib.rs","start_line":null,"end_line":null}),
        );
        let edit = function_call(
            "edit_file",
            json!({"path":"src/lib.rs","version_id":1,"edits":[{"old":"age > 18","new":"age >= 18"}]}),
        );
        for (turn, output) in [
            read.clone(),
            edit.clone(),
            function_call("verify", json!({"criterion_id":"verify-boundary"})),
            json!({"type":"message","content":[{"type":"output_text","text":"Done."}]}),
        ]
        .into_iter()
        .enumerate()
        {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_request(&stream);
            let tools = request["tools"].as_array().unwrap();
            let list = tools
                .iter()
                .find(|tool| tool["name"] == "list_files")
                .unwrap();
            assert_eq!(list["strict"], true);
            assert_eq!(list["parameters"]["required"], json!(["path"]));
            assert_eq!(
                list["parameters"]["properties"]["path"]["type"],
                json!(["string", "null"])
            );
            assert!(tools.iter().any(|tool| tool["name"] == "edit_file"));
            assert!(!tools.iter().any(|tool| tool["name"] == "run_command"));
            if turn == 1 || turn == 2 {
                let input = request["input"].as_array().unwrap();
                let (call, index) = if turn == 1 { (&read, 1) } else { (&edit, 3) };
                assert_eq!(input[index]["type"], "function_call");
                assert_eq!(input[index + 1]["type"], "function_call_output");
                assert_eq!(input[index]["call_id"], call["call_id"]);
                assert_eq!(input[index + 1]["call_id"], call["call_id"]);
                let result: Value =
                    serde_json::from_str(input[index + 1]["output"].as_str().unwrap()).unwrap();
                assert_eq!(result["status"], "ok");
                let text = result["output"].as_str().unwrap();
                assert!(text.starts_with(&format!("version_id={turn}\n")), "{text}");
            }
            let event = json!({"type":"response.completed","response":{"status":"completed","output":[output]}});
            send_body(&mut stream, &format!("data: {event}\n\n"));
        }
    });
    let output = demo_client("openai", "fixture", &endpoint)
        .args(["--profile", "openai-responses-v1", "--max-steps", "4"])
        .output()
        .unwrap();
    server.join().unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("Run outcome: Completed"), "{report}");
}

#[test]
fn http_retry_after_delays_the_next_model_request() {
    for (provider, protocol, status) in [
        ("openai", "responses", "429 Too Many Requests"),
        ("deepseek", "messages", "503 Service Unavailable"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/{protocol}", listener.local_addr().unwrap());
        let messages = protocol == "messages";
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut first = accept_until(&listener, deadline);
            read_protocol_request(&first, messages);
            let sent = Instant::now();
            write!(first, "HTTP/1.1 {status}\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            drop(first);
            let mut second = accept_until(&listener, deadline);
            let elapsed = sent.elapsed();
            read_protocol_request(&second, messages);
            let input = json!({"message": "Paused for the fixture."});
            let body = if messages {
                messages_body(
                    &[messages_tool("request_input", input)],
                    "tool_use",
                    true,
                    true,
                )
            } else {
                let event = json!({"type":"response.completed","response":{"status":"completed",
                    "output":[function_call("request_input", input)]}});
                format!("data: {event}\n\n")
            };
            send_body(&mut second, &body);
            elapsed
        });
        let output = demo_client(provider, "fixture", &endpoint)
            .args(["--protocol", protocol, "--max-steps", "2"])
            .output()
            .unwrap();
        let delay = server.join().unwrap();
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains("Run outcome: NeedsInput"), "{report}");
        assert!(report.contains("Model requests: 2 | Tools: 0"), "{report}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Provider Retry-After: 1000 ms"));
        assert!(
            delay >= Duration::from_secs(1),
            "{provider}: retry after {delay:?}"
        );
    }
}

#[test]
fn rejects_unaffordable_input_before_connecting() {
    for (flag, limit, diagnostic) in [
        ("--max-tokens", "100", "Required context is estimated"),
        (
            "--max-input-bytes",
            "100",
            "input_byte_limit (100 bytes): Required context exceeds this limit.",
        ),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let output = demo_client("openai", "fixture", &endpoint)
            .args([flag, limit])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains(diagnostic), "{report}");
        assert!(report.contains("Model requests: 0"), "{report}");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn reserves_output_and_handles_missing_or_excessive_usage() {
    const LIMIT: u64 = 9_000;
    for usage in [
        None,
        Some(json!({"input_tokens": LIMIT, "output_tokens": 1})),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let missing = usage.is_none();
        let server = thread::spawn(move || {
            let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(15));
            let (request, size) = read_request(&stream);
            let output = request["max_output_tokens"].as_u64().unwrap();
            let reserved = size as u64 + 128 + output;
            assert!(output < 8_192 && reserved <= LIMIT);
            let call = function_call(
                "write_file",
                json!({
                    "path":"unexpected.rs", "contents":"unconfirmed", "expected_sha256":null
                }),
            );
            let mut event = json!({"type":"response.completed","response":{"status":"completed",
                "output":[call]}});
            if let Some(usage) = usage {
                event["response"]["usage"] = usage;
            }
            send_body(&mut stream, &format!("data: {event}\n\n"));
            reserved
        });
        let output = demo_client("openai", "fixture", &endpoint)
            .args(["--max-tokens", &LIMIT.to_string()])
            .output()
            .unwrap();
        let reserved = server.join().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains("Run outcome: BudgetExhausted"), "{report}");
        assert!(report.contains("Model requests: 1 | Tools: 0"), "{report}");
        if missing {
            assert!(report.contains(&format!(
                "Reserved tokens without usage: {reserved} (1 requests)"
            )));
        } else {
            assert!(report.contains("Reported usage exceeded the token budget by 1"));
            assert!(report.contains("Known tokens: 9001"));
        }
    }
}

#[test]
fn automatic_continuation_replenishes_steps_but_preserves_the_task_token_limit() {
    const LIMIT: u64 = 60_000;
    for exhaust_task_tokens in [true, false] {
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
        fs::write(workspace.join("proof.txt"), "ready\n").unwrap();
        let contract = directory.path().join("task.json");
        fs::write(
            &contract,
            json!({
                "goal":"Check the current workspace.",
                "constraints":["Preserve the existing content."],
                "acceptance_criteria":[{
                    "id":"behavior","requirement":"The observed value is ready.",
                    "argv":["grep","-Fx","ready","proof.txt"]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let verify = function_call("verify", json!({"criterion_id":"behavior"}));
            let finish = json!({"type":"message","content":[{
                "type":"output_text","text":"{\"outcome\":\"finish\",\"message\":\"The check passed.\"}"
            }]});
            let first_input = if exhaust_task_tokens { LIMIT - 12 } else { 100 };
            let turns = [(verify, first_input), (finish, 100)];
            for (item, input_tokens) in turns {
                let mut stream = accept_until(&listener, deadline);
                read_request(&stream);
                let event = json!({
                    "type":"response.completed","response":{"status":"completed","output":[item],
                    "usage":{"input_tokens":input_tokens,"output_tokens":2}}
                });
                send_body(&mut stream, &format!("data: {event}\n\n"));
            }
        });
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&workspace)
                .arg("--data-dir")
                .arg(directory.path().join("state"))
                .env("NO_PROXY", "127.0.0.1")
                .env("JIGUANG_TEST_API_KEY", "test-only-token");
            command
        };
        let run = cli()
            .args(["run", "--task-file"])
            .arg(&contract)
            .args([
                "--model",
                "fixture",
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--max-tokens",
                &LIMIT.to_string(),
                "--max-steps",
                "1",
                "--max-runs",
                "3",
                "--max-output-tokens",
                "64",
            ])
            .output()
            .unwrap();
        let events = cli().args(["status", "--events"]).output().unwrap();
        assert!(events.status.success(), "{:?}", events.stderr);
        let events: Vec<Value> = String::from_utf8(events.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let count = |kind| events.iter().filter(|row| row["kind"] == kind).count();
        assert_eq!(count("tool_finished"), 1);
        let expected_runs = if exhaust_task_tokens { 1 } else { 2 };
        assert_eq!(count("run_started"), expected_runs);
        assert_eq!(count("model_started"), expected_runs);
        assert_eq!(run.status.success(), !exhaust_task_tokens);
        if exhaust_task_tokens {
            let stderr = String::from_utf8(run.stderr).unwrap();
            assert!(stderr.contains("the task token budget cannot fund another model request"));
            let resumed = cli()
                .args(["resume", "--max-tokens", &(2 * LIMIT).to_string()])
                .output()
                .unwrap();
            assert!(resumed.status.success(), "{:?}", resumed.stderr);
            let stdout = String::from_utf8(resumed.stdout).unwrap();
            assert!(stdout.contains("Run outcome: Completed"));
            assert!(stdout.contains("Model requests: 1 | Tools: 0"));
        }
        server.join().unwrap();
    }
}

#[test]
fn resuming_a_fake_task_adopts_the_remote_policy_and_preserves_explicit_limits() {
    for explicit_input_limit in [false, true] {
        let token_limit = if explicit_input_limit {
            24_000
        } else {
            200_000
        };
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
        let script = directory.path().join("script.json");
        fs::write(
            &script,
            r#"[{"action":"needs_input","message":"Continue with the configured remote model."}]"#,
        )
        .unwrap();
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&workspace)
                .arg("--data-dir")
                .arg(directory.path().join("state"))
                .env("NO_PROXY", "127.0.0.1")
                .env("JIGUANG_TEST_API_KEY", "test-only-token");
            command
        };
        let mut start = cli();
        start
            .args([
                "run",
                "Verify the task using its registered command.",
                "--verify",
                r#"["true"]"#,
                "--max-tokens",
                &token_limit.to_string(),
                "--max-output-tokens",
                "256",
                "--fake-script",
            ])
            .arg(&script);
        if explicit_input_limit {
            start.args(["--max-input-bytes", "96000"]);
        }
        let first = start.output().unwrap();
        assert!(
            String::from_utf8(first.stdout)
                .unwrap()
                .contains("Run outcome: NeedsInput")
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let turns = [
                function_call("verify", json!({"criterion_id":"check-1"})),
                json!({"type":"message","content":[{
                    "type":"output_text","text":"{\"outcome\":\"finish\",\"message\":\"The check passed.\"}"
                }]}),
            ];
            for turn in turns {
                let mut stream = accept_until(&listener, deadline);
                let (request, body_bytes) = read_request(&stream);
                assert_eq!(body_bytes > 96_000, !explicit_input_limit);
                if !explicit_input_limit {
                    assert!(request.to_string().contains("END_OF_RESUME_EVIDENCE"));
                }
                assert_eq!(request["max_output_tokens"], 256);
                let event = json!({"type":"response.completed","response":{"status":"completed",
                    "output":[turn],"usage":{"input_tokens":100,"output_tokens":2}}});
                send_body(&mut stream, &format!("data: {event}\n\n"));
            }
        });
        let mut resume = cli();
        resume.args([
            "resume",
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
        ]);
        if !explicit_input_limit {
            let evidence = format!("{}\nEND_OF_RESUME_EVIDENCE", "evidence ".repeat(12_000));
            resume.args(["--input", &evidence]);
        }
        let resumed = resume.output().unwrap();
        server.join().unwrap();
        assert!(resumed.status.success(), "{:?}", resumed.stderr);
        let events = cli().args(["status", "--events"]).output().unwrap();
        let recorded: Vec<Value> = String::from_utf8(events.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let runs: Vec<_> = recorded
            .iter()
            .filter(|event| event["kind"] == "run_started")
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1]["run"]["resumed_from"], runs[0]["run"]["id"]);
        let budget = &runs[1]["run"]["budget"];
        assert_eq!(budget["model_policy"]["strategy"], "protocol_default_v1");
        assert_eq!(
            budget["input_bytes"],
            if explicit_input_limit {
                96_000
            } else {
                16_777_216
            }
        );
        assert_eq!(budget["output_tokens"], 256);
        assert_eq!(budget["tokens"], token_limit);
        assert_eq!(budget["per_run_token_limit"], true);
        assert!(budget["task_tokens"].is_null());
    }
}

#[test]
fn a_truncated_or_disconnected_response_never_starts_a_tool() {
    for (terminal, expected) in [
        (false, "stream ended without a terminal event"),
        (true, "turn incomplete (max_output_tokens)"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(15));
            read_request(&stream);
            let call = function_call(
                "write_file",
                json!({
                    "path": "unexpected.rs", "contents": "unconfirmed", "expected_sha256": null
                }),
            );
            let mut body = format!(
                "data: {}\n\n",
                json!({"type":"response.output_item.done", "item": call})
            );
            if terminal {
                body.push_str(&format!(
                    "data: {}\n\n",
                    json!({
                        "type": "response.incomplete",
                        "response": {"status": "incomplete", "output": [call],
                            "incomplete_details": {"reason":"max_output_tokens"}}
                    })
                ));
            }
            send_body(&mut stream, &body);
        });
        let output = demo_client("openai", "fixture", &endpoint)
            .args(["--max-steps", "1"])
            .output()
            .unwrap();
        server.join().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let events = String::from_utf8(output.stderr).unwrap();
        assert!(events.contains(expected), "{events}");
        assert!(!events.contains("Tool:"), "{events}");
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("Tools: 0")
        );
    }
}

#[test]
fn messages_retries_a_rejected_search_receipt_using_the_confirmed_write_version() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let create = messages_tool(
            "write_file",
            json!({
                "path":"src/new.rs","contents":"pub const LIMIT: u8 = 17;\n","expected_sha256":null
            }),
        );
        let search = messages_tool("search", json!({"query":"LIMIT","path":null}));
        let mut invalid = messages_tool(
            "edit_file",
            json!({
                "path":"src/new.rs","version_id":2,
                "edits":[{"old":"LIMIT: u8 = 17","new":"LIMIT: u8 = 99"}]
            }),
        );
        invalid["id"] = json!("invalid_search_receipt");
        let edit = messages_tool(
            "edit_file",
            json!({
                "path":"src/new.rs","version_id":1,
                "edits":[{"old":"LIMIT: u8 = 17","new":"LIMIT: u8 = 18"}]
            }),
        );
        let mut fix = messages_tool(
            "write_file",
            json!({
                "path":"src/lib.rs",
                "contents":"pub fn is_adult(age: u8) -> bool { age >= 18 }\n",
                "expected_sha256":sha256(b"pub fn is_adult(age: u8) -> bool { age > 18 }\n")
            }),
        );
        fix["id"] = json!("write_demo_fixture");
        let check = messages_tool("verify", json!({"criterion_id":"verify-boundary"}));
        for (index, calls) in [
            vec![create],
            vec![search],
            vec![invalid],
            vec![edit],
            vec![fix, check],
            vec![],
        ]
        .into_iter()
        .enumerate()
        {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            if matches!(index, 1 | 3 | 4) {
                let block = &request["messages"][2 * index]["content"][0];
                let result: Value =
                    serde_json::from_str(block["content"].as_str().unwrap()).unwrap();
                let text = result["output"].as_str().unwrap();
                assert_eq!(block["is_error"], index == 3);
                if index == 3 {
                    assert!(text.contains("version_id=2 belongs to search"), "{text}");
                    assert!(text.contains("version_id for this path is 1"), "{text}");
                } else {
                    assert!(text.starts_with(&format!("version_id={index}\n")), "{text}");
                }
            }
            send_body(
                &mut connection,
                &messages_body(&calls, "tool_use", true, true),
            );
        }
    });
    let output = demo_client("deepseek", "deepseek-flash", &endpoint)
        .args([
            "--protocol",
            "messages",
            "--profile",
            "deepseek-flash-messages-v5",
            "--max-steps",
            "6",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    let trace = String::from_utf8(output.stderr).unwrap();
    assert!(!trace.contains("Tool: read_file"));
    assert!(trace.contains("Tool: edit_file"));
}

#[test]
fn reserves_a_completion_only_request_when_verified_history_no_longer_fits() {
    assert_completion_only_under_budget("10000", true);
}

#[test]
fn preserves_completion_output_when_verified_history_leaves_too_little_room() {
    assert_completion_only_under_budget("15000", true);
}

#[test]
fn compact_closeout_can_identify_work_remaining_after_checks_pass() {
    assert_completion_only_under_budget("15000", false);
}

fn assert_completion_only_under_budget(max_tokens: &str, finish: bool) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let rounds = [
            (
                vec![messages_tool(
                    "read_file",
                    json!({
                        "path":"src/lib.rs", "start_line":1, "end_line":1
                    }),
                )],
                1500,
            ),
            (
                vec![messages_tool(
                    "edit_file",
                    json!({
                        "path":"src/lib.rs", "version_id":1, "edits":[{"old":"age > 18", "new":"age >= 18"}]
                    }),
                )],
                2200,
            ),
            (
                vec![messages_tool(
                    "verify",
                    json!({"criterion_id":"verify-boundary"}),
                )],
                3840,
            ),
            (
                vec![messages_tool(
                    "write_file",
                    json!({
                        "path":"unexpected.txt", "contents":"must stay unexecuted", "expected_sha256":null
                    }),
                )],
                3,
            ),
            (vec![], 3),
        ];
        for (index, (calls, usage)) in rounds.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            if index >= 3 {
                assert!(request.get("tools").is_none());
                assert!(request.get("tool_choice").is_none());
                assert!(
                    request["system"]
                        .as_str()
                        .unwrap()
                        .contains("All required checks passed")
                );
                assert_eq!(request["messages"].as_array().unwrap().len(), 1);
                let facts: Value = serde_json::from_str(
                    request["messages"][0]["content"][0]["text"]
                        .as_str()
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(facts["missing_criteria"], json!([]));
                assert_eq!(
                    facts["observed_checks"][0]["criterion_id"],
                    "verify-boundary"
                );
                assert_eq!(facts["observed_checks"][0]["matches_workspace"], true);
            } else {
                assert!(!request["tools"].as_array().unwrap().is_empty());
            }
            let decision = if finish {
                r#"{"outcome":"finish","message":"Done."}"#
            } else {
                r#"{"outcome":"needs_input","message":"A task requirement is still outstanding."}"#
            };
            let body = messages_body(&calls, "tool_use", true, true)
                .replace("\"input_tokens\":3", &format!("\"input_tokens\":{usage}"))
                .replace(
                    "\"text\":\"Done.\"",
                    &format!("\"text\":{}", json!(decision)),
                );
            send_body(&mut connection, &body);
        }
    });
    let output = demo_client("deepseek", "deepseek-flash", &endpoint)
        .args([
            "--protocol",
            "messages",
            "--profile",
            "deepseek-flash-messages-v5",
            "--max-tokens",
            max_tokens,
            "--max-steps",
            "5",
        ])
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        finish,
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let outcome = if finish { "Completed" } else { "NeedsInput" };
    assert!(stdout.contains(&format!("Run outcome: {outcome}")));
    if !finish {
        assert!(stdout.contains("A task requirement is still outstanding."));
    }
    assert!(stdout.contains("Model requests: 5 | Tools: 3"));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("A completion-only request cannot execute tools."));
    assert!(!stderr.contains("Tool: write_file"));
}

#[test]
fn flash_uses_built_in_discovery_when_only_the_closeout_formatter_is_granted() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(root.join("tests")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let turns = [
            vec![messages_tool(
                "run_command",
                json!({"argv":["rg","-n","format","tests"]}),
            )],
            vec![messages_tool("list_files", json!({"path":"tests"}))],
            vec![messages_tool(
                "write_file",
                json!({
                    "path":"tests/regression.rs", "contents":"fn regression() {}\n", "expected_sha256":null
                }),
            )],
            Vec::new(),
        ];
        for (index, calls) in turns.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            let tools = request["tools"].as_array().unwrap();
            assert!(!tools.iter().any(|tool| tool["name"] == "run_command"));
            assert!(tools.iter().any(|tool| tool["name"] == "list_files"));
            if index == 1 {
                assert!(
                    request
                        .to_string()
                        .contains("Use built-in search, list_files, or read_file")
                );
            }
            send_body(
                &mut connection,
                &messages_body(&calls, "tool_use", true, true),
            );
        }
    });
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace").arg(&root).arg("--data-dir").arg(directory.path().join("state"))
        .args([
            "run", "Add the registered regression.",
            "--provider", "deepseek", "--model", "deepseek-flash", "--protocol", "messages",
            "--profile", "deepseek-flash-messages-v12", "--endpoint", &endpoint,
            "--api-key-env", "JIGUANG_TEST_FORMATTER_ONLY_KEY", "--request-timeout", "3",
            "--accept", r#"{"id":"format","requirement":"Create formatted regression","argv":["rustfmt","--check","--edition","2024","--config","skip_children=true","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
            "--format-on-closeout", "format", "--allow-command",
            r#"["rustfmt","--edition","2024","--config","skip_children=true","tests/regression.rs"]"#,
        ]).env("JIGUANG_TEST_FORMATTER_ONLY_KEY", "test-only-token").output().unwrap();
    server.join().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("Tool: run_command"));
    assert!(stderr.contains("Tool: list_files"));
    assert!(root.join("tests/regression.rs").exists());
}

#[test]
fn flash_selects_one_eligible_first_action_and_closes_the_read_before_editing() {
    assert_flash_first_actions("deepseek-flash-messages-v13");
}

#[test]
fn flash_selects_only_named_reads_before_its_first_edit() {
    assert_flash_first_actions("deepseek-flash-messages-v16");
}

fn assert_flash_first_actions(profile: &'static str) {
    let named = profile.ends_with("v16");
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("src/code.rs"),
        "pub fn ready() -> bool { false }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/other.rs"),
        "pub fn other() {}
",
    )
    .unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let read = |id: &str| {
            let mut call = messages_tool(
                "read_file",
                json!({"path":"src/code.rs","start_line":1,"end_line":1}),
            );
            call["id"] = json!(id);
            call
        };
        let mut discover = vec![read("initial_read")];
        for query in ["ready", "bool", "false", "fn", "pub"] {
            let mut call = messages_tool("search", json!({"path":"src","query":query}));
            call["id"] = json!(format!("search_{query}"));
            discover.push(call);
        }
        let mut too_wide = read("too_wide");
        too_wide["input"]["end_line"] = json!(200);
        let mut targeted = read("targeted_read");
        targeted["input"]["end_line"] = json!(2);
        let mut turns = vec![discover, vec![too_wide, targeted.clone()]];
        if named {
            let other = messages_tool(
                "read_file",
                json!({"path":"src/other.rs","start_line":1,"end_line":2}),
            );
            let mut unknown = other.clone();
            unknown["id"] = json!("outside");
            unknown["input"]["path"] = json!("src/unnamed.rs");
            let mut repeated = targeted;
            repeated["id"] = json!("repeated");
            turns.push(vec![unknown, repeated, other]);
        }
        turns.extend([
            vec![messages_tool(
                "edit_file",
                json!({
                    "path":"src/code.rs","version_id":7,"edits":[{"old":"false","new":"true"}]
                }),
            )],
            vec![messages_tool(
                "write_file",
                json!({
                    "path":"tests/regression.rs","contents":"fn regression() {}\n","expected_sha256":null
                }),
            )],
            Vec::new(),
        ]);
        let edit_turn = if named { 3 } else { 2 };
        for (index, calls) in turns.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            let has_tool = |name| {
                request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name)
            };
            if (1..=edit_turn).contains(&index) {
                assert!(has_tool("edit_file"));
                assert!(!has_tool("search"));
                assert_eq!(has_tool("read_file"), index < edit_turn);
                assert!(request.to_string().contains("pub fn ready()"));
                if named {
                    let writer = request["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|tool| tool["name"] == "write_file")
                        .unwrap();
                    assert_eq!(
                        writer["input_schema"]["properties"]["path"]["enum"],
                        json!(["tests/regression.rs"])
                    );
                }
            }
            if index == edit_turn {
                let text = request.to_string();
                assert!(text.contains("The targeted read is complete"));
                assert!(!text.contains("too_wide"));
                assert!(!text.contains("targeted_read"));
                if named {
                    assert!(text.contains("pub fn other()"));
                    assert!(!text.contains("src/unnamed.rs"));
                }
            }
            if index == edit_turn + 1 {
                assert!(has_tool("search"));
            }
            send_body(
                &mut connection,
                &messages_body(&calls, "tool_use", true, true),
            );
        }
    });
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace").arg(&root).arg("--data-dir").arg(directory.path().join("state"))
        .args([
            "run", "Fix `src/{code,other}.rs` and add the registered regression.",
            "--provider", "deepseek", "--model", "deepseek-flash", "--protocol", "messages",
            "--profile", profile, "--endpoint", &endpoint, "--api-key-env",
            "JIGUANG_TEST_FIRST_ACTION_KEY", "--request-timeout", "4",
            "--accept", r#"{"id":"regression","requirement":"Create regression","argv":["test","-f","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
        ]).env("JIGUANG_TEST_FIRST_ACTION_KEY", "test-only-token").output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    assert_eq!(
        stderr.matches("Tool: read_file").count(),
        if named { 3 } else { 2 }
    );
    assert_eq!(
        fs::read_to_string(root.join("src/code.rs")).unwrap(),
        "pub fn ready() -> bool { true }\n"
    );
}

#[test]
fn flash_bounds_a_wide_read_to_unseen_lines_before_editing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    let code = format!(
        "{}pub fn ready() -> bool {{ false }}
",
        "// fixture
"
        .repeat(135)
    );
    fs::write(root.join("src/code.rs"), &code).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let read = |id: &str, start, end| {
            let mut call = messages_tool(
                "read_file",
                json!({"path":"src/code.rs","start_line":start,"end_line":end}),
            );
            call["id"] = json!(id);
            call
        };
        let mut discover = vec![read("initial_read", 1, 96)];
        for query in ["ready", "bool", "false", "fn", "fixture"] {
            let mut call = messages_tool("search", json!({"path":"src","query":query}));
            call["id"] = json!(query);
            discover.push(call);
        }
        let turns = [
            discover,
            vec![read("covered", 1, 96), read("wide", 80, 200)],
            vec![messages_tool(
                "edit_file",
                json!({
                    "path":"src/code.rs","version_id":7,"edits":[{"old":"false","new":"true"}]
                }),
            )],
            vec![messages_tool(
                "write_file",
                json!({
                    "path":"tests/regression.rs","contents":"fn regression() {}
                ","expected_sha256":null
                }),
            )],
            Vec::new(),
        ];
        for (index, calls) in turns.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            if index == 2 {
                let body = request.to_string();
                assert!(body.contains("136 | pub fn ready()"), "{body}");
                assert!(!body.contains("tool_use_id"), "{body}");
            }
            send_body(
                &mut connection,
                &messages_body(&calls, "tool_use", true, true),
            );
        }
    });
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        cmd.arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(temp.path().join("state"));
        cmd
    };
    let output = cli().args([
        "run", "Fix `src/code.rs` then add the regression.",
        "--provider", "deepseek", "--protocol", "messages", "--model", "deepseek-flash",
        "--profile", "deepseek-flash-messages-v17", "--endpoint", &endpoint,
        "--api-key-env", "JIGUANG_TEST_UNSEEN_READ_KEY", "--request-timeout", "5",
        "--accept", r#"{"id":"regression","requirement":"Create regression","argv":["test","-f","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
    ]).env("JIGUANG_TEST_UNSEEN_READ_KEY", "test-only-token").output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events = String::from_utf8(events.stdout).unwrap();
    let reads: Vec<_> = events
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            (event["intent"]["call"]["tool"] == "read_file")
                .then(|| event["intent"]["call"].clone())
        })
        .collect();
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[1]["start_line"], 89);
    assert_eq!(reads[1]["end_line"], 184);
    assert!(
        fs::read_to_string(root.join("src/code.rs"))
            .unwrap()
            .contains("{ true }")
    );
}

#[test]
fn flash_restores_source_omitted_from_the_request_then_edits_its_current_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    let filler = "// Reference source with padding for the context projection.
"
    .repeat(39);
    let inspection = format!(
        "{filler}pub fn inspect() -> bool {{ false }}
"
    );
    fs::write(root.join("src/inspection.rs"), inspection).unwrap();
    fs::write(
        root.join("src/implementation.rs"),
        format!(
            "{filler}pub fn implement() {{}}
"
        ),
    )
    .unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );

    let cli = || {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        cli.arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(temp.path().join("state"));
        cli
    };
    let script = temp.path().join("seed.json");
    let mut turns = vec![
        json!({"action":"tool","call":{"tool":"read_file","path":"src/inspection.rs"}}),
        json!({"action":"tool","call":{"tool":"read_file","path":"src/implementation.rs"}}),
    ];
    turns.extend(
        ["pub", "fn", "false", "bool"].into_iter().map(
            |query| json!({"action":"tool","call":{"tool":"search","query":query,"path":"src"}}),
        ),
    );
    turns.push(json!({"action":"needs_input","message":"Checkpoint."}));
    fs::write(&script, json!(turns).to_string()).unwrap();
    let seed = cli().args([
        "run", "Fix `src/{inspection,implementation}.rs` and add the registered regression.",
        "--accept", r#"{"id":"regression","requirement":"Create regression","argv":["test","-f","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
        "--accept", r#"{"id":"compile","requirement":"Check the first production edit","argv":["grep","-Fq","{ true }","src/inspection.rs"]}"#,
        "--fake-script"
    ]).arg(&script).output().unwrap();
    assert_eq!(seed.status.code(), Some(1));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut visible_read = messages_tool(
            "read_file",
            json!({
                "path":"src/implementation.rs","start_line":35,"end_line":40
            }),
        );
        visible_read["id"] = json!("already-visible");
        let turns = [
            vec![
                visible_read,
                messages_tool(
                    "read_file",
                    json!({
                        "path":"src/inspection.rs","start_line":35,"end_line":40
                    }),
                ),
            ],
            vec![messages_tool(
                "edit_file",
                json!({
                    "path":"src/inspection.rs","version_id":7,"edits":[{"old":"false","new":"true"}]
                }),
            )],
            vec![messages_tool(
                "write_file",
                json!({
                    "path":"tests/regression.rs","contents":"fn regression() {}
                ","expected_sha256":null
                }),
            )],
            vec![messages_tool("verify", json!({"criterion_id":"compile"}))],
            Vec::new(),
        ];
        for (index, calls) in turns.into_iter().enumerate() {
            let mut connection = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&connection, true);
            if index < 2 {
                let body = request.to_string();
                assert_eq!(body.contains("40 | pub fn inspect()"), index == 1, "{body}");
                assert!(
                    body.contains(if index == 0 {
                        "Current source focus: src/implementation.rs"
                    } else {
                        "Current source focus: src/inspection.rs"
                    }),
                    "{body}"
                );
            }
            if index == 2 {
                assert!(request.to_string().contains("compile"));
                assert!(request.to_string().contains("exited with exit status: 0"));
            }
            let mut wire = messages_body(&calls, "tool_use", true, true);
            if index == 4 {
                let completion = json!({"outcome":"finish","message":"Both checks passed."});
                wire = wire.replace(
                    &json!("Done.").to_string(),
                    &json!(completion.to_string()).to_string(),
                );
            }
            send_body(&mut connection, &wire);
        }
    });
    let output = cli()
        .args([
            "resume",
            "--provider",
            "deepseek",
            "--protocol",
            "messages",
            "--model",
            "deepseek-flash",
            "--profile",
            "deepseek-flash-messages-v18",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_RESTORE_SOURCE_KEY",
            "--request-timeout",
            "5",
            "--max-tokens",
            "17600",
            "--max-output-tokens",
            "6000",
        ])
        .env("JIGUANG_TEST_RESTORE_SOURCE_KEY", "test-only-token")
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let events = String::from_utf8(events.stdout).unwrap();
    let reads: Vec<_> = events
        .lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .filter_map(|event| {
            (event["intent"]["call"]["tool"] == "read_file")
                .then(|| event["intent"]["call"].clone())
        })
        .collect();
    assert_eq!(reads.len(), 3);
    assert_eq!(reads[2]["path"], "src/inspection.rs");
    assert_eq!(reads[2]["start_line"], 35);
    assert_eq!(reads[2]["end_line"], 40);
    let checks: Vec<_> = events
        .lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .filter_map(|event| {
            event["intent"]["call"]["criterion_id"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(checks, ["compile", "regression", "compile"]);
    assert!(
        fs::read_to_string(root.join("src/inspection.rs"))
            .unwrap()
            .contains("{ true }")
    );
}

#[test]
fn flash_follows_compiler_diagnostics_across_two_named_files() {
    assert_flash_follows_compiler_diagnostics("compile", false);
}

#[test]
fn flash_recovers_a_paginated_compiler_diagnostic_before_scoped_editing() {
    assert_flash_follows_compiler_diagnostics("compile", true);
}

#[test]
fn flash_recovers_and_rechecks_a_registered_build_with_a_custom_id() {
    assert_flash_follows_compiler_diagnostics("public-build", false);
}

fn assert_flash_follows_compiler_diagnostics(criterion: &'static str, paginated: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"[package]
name = "compile-repair"
version = "0.1.0"
edition = "2024"
"#,
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    let compile = if paginated {
        let padding = format!("cargo diagnostic padding {}\n", " detail".repeat(35)).repeat(70);
        let script = format!(
            "output=$(cargo check --offline --quiet 2>&1)\nstatus=$?\n\
             if [ \"$status\" -ne 0 ]; then\ncat >&2 <<'PADDING'\n{padding}PADDING\n\
             printf '%s\\n' \"$output\" >&2\ncat >&2 <<'PADDING'\n{padding}PADDING\nfi\nexit \"$status\"\n"
        );
        fs::write(root.join("compile-check.sh"), script).unwrap();
        json!(["sh", "compile-check.sh"])
    } else {
        json!(["cargo", "check", "--offline", "--quiet"])
    };
    fs::write(
        root.join("src/inspect.rs"),
        "pub fn status(after: u64) -> u64 { after }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        concat!(
            "pub mod flags;\nmod inspect;\nuse flags::Action;\npub fn decode(action: Action) -> u64 {\n",
            "    match action {\n        Action::Status { after } => after,\n    }\n}\n"
        ),
    )
    .unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );

    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        cmd.arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(temp.path().join("state"));
        cmd
    };
    let script = temp.path().join("seed.json");
    fs::write(&script, json!([
        {"action":"tool","call":{"tool":"write_file","path":"src/flags.rs",
            "contents":"pub enum Action { Status { after: u64, limit: u64 } }\n","expected_sha256":null}},
        {"action":"needs_input","message":"Stop after introducing the new arguments."}
    ]).to_string()).unwrap();
    let criteria = json!({"id":criterion,"requirement":"Compile the workspace","argv":compile});
    let seed = cli()
        .args([
            "run",
            "--profile",
            "baseline",
            "Use the new limit in `src/{flags,lib,inspect}.rs`.",
            "--accept",
            &criteria.to_string(),
            "--fake-script",
        ])
        .arg(script)
        .output()
        .unwrap();
    assert_eq!(seed.status.code(), Some(1));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (request, _) = read_protocol_request(&connection, true);
        let text = request.to_string();
        assert!(
            text.contains("error[E0027]: pattern does not mention field"),
            "{text}"
        );
        assert!(text.contains("Action::Status { after } => after"));
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "edit_file");
        assert_eq!(
            tools[0]["input_schema"]["properties"]["path"]["enum"],
            json!(["src/lib.rs"])
        );
        let edit = messages_tool(
            "edit_file",
            json!({"path":"src/lib.rs","version_id":compiler_source_version(&request),
                "edits":[{"old":"Action::Status { after } => after","new":"Action::Status { after, limit } => inspect::status(after, limit)"}]
            }),
        );
        send_body(
            &mut connection,
            &messages_body(&[edit], "tool_use", true, true),
        );

        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (request, _) = read_protocol_request(&connection, true);
        let text = request.to_string();
        assert!(
            text.contains("error[E0061]:") && text.contains("inspect::status(after, limit)"),
            "{text}"
        );
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools[0]["input_schema"]["properties"]["path"]["enum"],
            json!(["src/inspect.rs"])
        );
        let callee = messages_tool(
            "edit_file",
            json!({"path":"src/inspect.rs","version_id":compiler_source_version(&request),
                "edits":[
                    {"old":"pub fn status(after: u64)","new":"pub fn status(after: u64, limit: u64)"},
                    {"old":"{ after }","new":"{ after + limit }"}
                ]
            }),
        );
        send_body(
            &mut connection,
            &messages_body(&[callee], "tool_use", true, true),
        );

        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (_request, _) = read_protocol_request(&connection, true);
        let completion = json!({"outcome":"finish","message":"The compile check passed."});
        let wire = messages_body(&[], "end_turn", true, true).replace(
            &json!("Done.").to_string(),
            &json!(completion.to_string()).to_string(),
        );
        send_body(&mut connection, &wire);
    });
    let output = cli()
        .args([
            "resume",
            "--provider",
            "deepseek",
            "--protocol",
            "messages",
            "--model",
            "deepseek-flash",
            "--profile",
            "deepseek-flash-messages-v19",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_PATTERN_FIELDS_KEY",
            "--request-timeout",
            "5",
        ])
        .env("JIGUANG_TEST_PATTERN_FIELDS_KEY", "test-only-token")
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    assert!(
        fs::read_to_string(root.join("src/inspect.rs"))
            .unwrap()
            .contains("pub fn status(after: u64, limit: u64)")
    );
    assert_eq!(stderr.matches("Tool: verify").count(), 3);
    let events = cli().args(["status", "--events"]).output().unwrap();
    assert!(events.status.success());
    let checks: Vec<_> = String::from_utf8(events.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            event["intent"]["call"]["criterion_id"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(checks, [criterion; 3]);
    let status = cli().args(["status", "--json"]).output().unwrap();
    assert!(status.status.success());
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let report = &status["report"];
    assert_eq!(report["outcome"], "completed");
    let [recheck] = report["verified_checks"].as_array().unwrap().as_slice() else {
        panic!("Expected the registered build check: {report}");
    };
    assert_eq!(recheck["criterion_id"], criterion);
    assert_eq!(recheck["evidence"]["exit_code"], 0);
    assert_eq!(recheck["evidence"]["after"], report["workspace_snapshot"]);
    if paginated {
        let pages = stderr.matches("Tool: read_artifact").count();
        assert!(
            pages >= 4,
            "expected multiple artifact pages for each diagnostic: {stderr}"
        );
        println!("Flash repaired two compiler diagnostics with {pages} local artifact reads");
    }
}

fn compiler_source_version(request: &Value) -> u64 {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .find_map(|evidence| evidence["source_observation"]["version_id"].as_u64())
        .expect("current compiler repair source version")
}

#[test]
fn flash_can_repair_a_quality_lint_at_a_definition_and_its_caller() {
    flash_repairs_declared_clippy_check("quality");
}

#[test]
fn flash_rechecks_the_registered_clippy_id_after_repairing_both_files() {
    flash_repairs_declared_clippy_check("strict-clippy");
}

fn flash_repairs_declared_clippy_check(criterion: &'static str) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    let definition = "pub fn sum(a:u64,b:u64,c:u64,d:u64,e:u64,f:u64,g:u64,h:u64,i:u64) -> u64 { a+b+c+d+e+f+g+h+i }";
    let caller = "pub fn run() -> u64 { arithmetic::sum(1,2,3,4,5,6,7,8,9) }";
    fs::write(
        root.join("src/lib.rs"),
        format!("pub mod arithmetic;\n{caller}\n"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='quality-pair'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&root)
            .arg("--data-dir")
            .arg(directory.path().join("state"));
        command
    };
    let script = directory.path().join("seed.json");
    fs::write(&script, json!([
        {"action":"tool","call":{"tool":"write_file","path":"src/arithmetic.rs","contents":format!("{definition}\n"),"expected_sha256":null}},
        {"action":"tool","call":{"tool":"read_file","path":"src/lib.rs","start_line":1,"end_line":4}},
        {"action":"tool","call":{"tool":"verify","criterion_id":criterion}},
        {"action":"needs_input","message":"Pause after quality reports the signature."}
    ]).to_string()).unwrap();
    let acceptance = json!({
        "id": criterion,
        "requirement": "Pass strict Clippy",
        "argv": ["cargo", "clippy", "--offline", "--quiet", "--", "-D", "warnings"],
    });
    let seed = cli().args([
        "run","Keep the same sum in `src/arithmetic.rs` and `src/lib.rs` while passing strict Clippy.",
        "--accept", &acceptance.to_string(),
        "--fake-script",
    ]).arg(script).output().unwrap();
    assert_eq!(seed.status.code(), Some(1));

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (request, _) = read_protocol_request(&connection, true);
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools[0]["input_schema"]["properties"]["path"]["enum"],
            json!(["src/arithmetic.rs", "src/lib.rs"])
        );
        let evidence = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().unwrap())
            .filter_map(|block| {
                block["text"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
            })
            .find(|payload| payload.get("caller_observation").is_some())
            .unwrap();
        assert!(
            evidence["untrusted_diagnostic"]
                .as_str()
                .unwrap()
                .contains("too many arguments")
        );
        let edits = [
            messages_tool(
                "edit_file",
                json!({"path":"src/arithmetic.rs","version_id":evidence["source_observation"]["version_id"],
                "edits":[{"old":definition,"new":"pub fn sum(values: [u64; 9]) -> u64 { values.into_iter().sum() }"}]}),
            ),
            messages_tool(
                "edit_file",
                json!({"path":"src/lib.rs","version_id":evidence["caller_observation"]["version_id"],
                "edits":[{"old":caller,"new":"pub fn run() -> u64 { arithmetic::sum([1, 2, 3, 4, 5, 6, 7, 8, 9]) }"}]}),
            ),
        ];
        let mut edits = edits;
        edits[1]["id"] = json!("caller-edit");
        send_body(
            &mut connection,
            &messages_body(&edits, "tool_use", true, true),
        );
        let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(20));
        let (request, _) = read_protocol_request(&connection, true);
        assert!(request.to_string().contains(criterion));
        let completion =
            json!({"outcome":"finish","message":"The registered quality check passed."});
        let wire = messages_body(&[], "end_turn", true, true).replace(
            &json!("Done.").to_string(),
            &json!(completion.to_string()).to_string(),
        );
        send_body(&mut connection, &wire);
    });
    let output = cli()
        .args([
            "resume",
            "--provider",
            "deepseek",
            "--protocol",
            "messages",
            "--model",
            "deepseek-flash",
            "--profile",
            "deepseek-flash-messages-v19",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_PAIRED_QUALITY_KEY",
            "--request-timeout",
            "5",
        ])
        .env("JIGUANG_TEST_PAIRED_QUALITY_KEY", "test-only-token")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    server.join().unwrap();
    assert_eq!(stderr.matches("Tool: edit_file").count(), 2);
    assert_eq!(stderr.matches("Tool: verify").count(), 1);
    let status = cli().args(["status", "--json"]).output().unwrap();
    assert!(status.status.success());
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let report = &status["report"];
    assert_eq!(report["outcome"], "completed");
    let [recheck] = report["verified_checks"].as_array().unwrap().as_slice() else {
        panic!("Expected only the registered Clippy check: {report}");
    };
    assert_eq!(recheck["criterion_id"], criterion);
    assert_eq!(recheck["evidence"]["exit_code"], 0);
    assert_eq!(recheck["evidence"]["before"], report["workspace_snapshot"]);
    assert_eq!(recheck["evidence"]["after"], report["workspace_snapshot"]);
}

#[test]
fn flash_resume_only_focuses_prior_discovery_on_the_same_snapshot() {
    for (profile, changed) in [
        ("deepseek-flash-messages-v14", false),
        ("deepseek-flash-messages-v15", false),
        ("deepseek-flash-messages-v15", true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(
            root.join("src/code.rs"),
            "pub fn ready() -> bool { false }\n",
        )
        .unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let cli = || {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            cmd.arg("--workspace")
                .arg(&root)
                .arg("--data-dir")
                .arg(temp.path().join("state"));
            cmd
        };
        let mut turns =
            vec![json!({"action":"tool","call":{"tool":"read_file","path":"src/code.rs"}})];
        turns.extend(["pub", "fn", "ready", "bool", "false"].into_iter().map(
            |query| json!({"action":"tool","call":{"tool":"search","query":query,"path":"src"}}),
        ));
        turns.push(json!({"action":"needs_input","message":"Fixture checkpoint after discovery."}));
        let script = temp.path().join("seed.json");
        fs::write(&script, json!(turns).to_string()).unwrap();
        let seed = cli().args([
            "run","Fix `src/code.rs` and add the registered regression.",
            "--accept",r#"{"id":"regression","requirement":"Create the test","argv":["test","-f","tests/regression.rs"],"after_write":"tests/regression.rs"}"#,
            "--fake-script",
        ]).arg(&script).output().unwrap();
        assert_eq!(seed.status.code(), Some(1));
        if changed {
            fs::write(
                root.join("src/code.rs"),
                "// local update\npub fn ready() -> bool { false }\n",
            )
            .unwrap();
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            let turns = if changed {
                vec![vec![messages_tool(
                    "request_input",
                    json!({"message":"Stale fixture was inspected."}),
                )]]
            } else {
                vec![
                    vec![messages_tool(
                        "edit_file",
                        json!({
                            "path":"src/code.rs","version_id":1,"edits":[{"old":"false","new":"true"}]
                        }),
                    )],
                    vec![messages_tool(
                        "write_file",
                        json!({
                            "path":"tests/regression.rs","contents":"fn regression() {}\n","expected_sha256":null
                        }),
                    )],
                    Vec::new(),
                ]
            };
            for (index, calls) in turns.into_iter().enumerate() {
                let mut connection = accept_until(&listener, deadline);
                let (request, _) = read_protocol_request(&connection, true);
                let tools = request["tools"].as_array().unwrap();
                assert_eq!(
                    tools.iter().any(|t| t["name"] == "search"),
                    index != 0 || changed
                );
                if index == 0 && !changed {
                    assert!(request.to_string().contains("pub fn ready()"));
                    assert_eq!(
                        request
                            .to_string()
                            .contains("Make a required implementation change."),
                        profile.ends_with("v15")
                    );
                    assert!(
                        request
                            .to_string()
                            .contains("one range of at most 96 lines")
                    );
                }
                send_body(
                    &mut connection,
                    &messages_body(&calls, "tool_use", true, true),
                );
            }
        });
        let output = cli()
            .args([
                "resume",
                "--provider",
                "deepseek",
                "--protocol",
                "messages",
                "--model",
                "deepseek-flash",
                "--profile",
                profile,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_FLASH_RESUME_KEY",
                "--request-timeout",
                "5",
            ])
            .env("JIGUANG_TEST_FLASH_RESUME_KEY", "test-only-token")
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.success(), !changed, "{stderr}");
        server.join().unwrap();
        let code = fs::read_to_string(root.join("src/code.rs")).unwrap();
        assert_eq!(code.contains("{ true }"), !changed);
    }
}

#[test]
fn messages_groups_native_tool_results_and_preserves_errors() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let invalid_edit = messages_tool(
            "apply_patch",
            json!({
                "edits": [{"path": "src/lib.rs", "old": "age > 18", "new": "age >= 18",
                    "expected_sha256": "0627c04f33ea3ccdef7f2dc163e7e2076122472546bef56f6f65c5a2a621b9126e8"}]
            }),
        );
        let verify = messages_tool("verify", json!({"criterion_id": "verify-boundary"}));
        let first_batch = [invalid_edit, verify.clone()];
        let original = b"pub fn is_adult(age: u8) -> bool { age > 18 }\n";
        let write = messages_tool(
            "write_file",
            json!({
                "path": "src/lib.rs", "contents": "pub fn is_adult(age: u8) -> bool { age >= 18 }\n",
                "expected_sha256": sha256(original)
            }),
        );
        let mut next_verify = verify;
        next_verify["id"] = json!("verify_actual");
        let mut sizes = Vec::new();
        for (index, tools) in [
            first_batch.as_slice(),
            std::slice::from_ref(&write),
            std::slice::from_ref(&next_verify),
            &[],
        ]
        .into_iter()
        .enumerate()
        {
            let mut connection = accept_until(&listener, deadline);
            let (request, size) = read_protocol_request(&connection, true);
            sizes.push(size);
            assert_eq!(request["model"], "fixture");
            assert_eq!(request["thinking"], json!({"type": "disabled"}));
            assert_eq!(request["stream"], true);
            assert!(
                request["system"]
                    .as_str()
                    .unwrap()
                    .contains("Group independent tool calls")
            );
            assert!(request["tools"][0].get("input_schema").is_some());
            assert_eq!(request["messages"][0]["role"], "user");
            if index > 0 {
                let assistant = &request["messages"][1];
                let user = &request["messages"][2];
                assert_eq!(assistant["role"], "assistant");
                assert_eq!(assistant["content"], json!(first_batch));
                assert_eq!(user["role"], "user");
                assert_eq!(user["content"].as_array().unwrap().len(), 2);
                for (i, expected) in ["error", "skipped"].into_iter().enumerate() {
                    let block = &user["content"][i];
                    assert_eq!(block["type"], "tool_result");
                    assert_eq!(block["tool_use_id"], first_batch[i]["id"]);
                    assert_eq!(block["is_error"], true);
                    let content: Value =
                        serde_json::from_str(block["content"].as_str().unwrap()).unwrap();
                    assert_eq!(content["status"], expected);
                    if expected == "error" {
                        assert!(content["output"].as_str().unwrap().contains("64-character"));
                    }
                }
            }
            if index == 3 {
                let block = &request["messages"][6]["content"][0];
                assert_eq!(block["tool_use_id"], "verify_actual");
                assert_eq!(block["is_error"], false);
                let content: Value =
                    serde_json::from_str(block["content"].as_str().unwrap()).unwrap();
                assert_eq!(content["verification_evidence"]["exit_code"], 0);
            }
            send_body(
                &mut connection,
                &messages_body(tools, "tool_use", true, true),
            );
        }
        sizes
    });
    let output = demo_client("anthropic", "fixture", &endpoint)
        .args(["--max-steps", "4"])
        .output()
        .unwrap();
    let sizes = server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("Run outcome: Completed"));
    assert!(report.contains("Known tokens: 44"), "{report}");
    let events = String::from_utf8(output.stderr).unwrap();
    for (index, size) in sizes.into_iter().enumerate() {
        assert!(events.contains(&format!("Model request {} ({size} bytes)", index + 1)));
    }
}

#[test]
fn messages_version_id_binds_an_edit_to_the_exact_observed_file_version() {
    const BEFORE: &str = "boundary = 19\n# initial\n";
    const AFTER: &str = "boundary = 18\n# final\n";
    const CONCURRENT: &str = "boundary = 19\n# concurrent editor\n";
    for (stale, profile) in [
        (false, "deepseek-flash-messages-v3"),
        (true, "deepseek-flash-messages-v3"),
        (false, "deepseek-flash-messages-v4"),
    ] {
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
        let file = root.join("app.py");
        fs::write(&file, BEFORE).unwrap();
        fs::write(root.join("other.py"), BEFORE).unwrap();
        let expected = directory.path().join("expected");
        fs::write(&expected, AFTER).unwrap();
        let verify = json!(["cmp", "app.py", expected]).to_string();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
        let server = thread::spawn({
            let file = file.clone();
            move || {
                let deadline = Instant::now() + Duration::from_secs(20);
                let turns = if stale { 2 } else { 7 };
                for turn in 0..turns {
                    let mut connection = accept_until(&listener, deadline);
                    let (request, _) = read_protocol_request(&connection, true);
                    let tools = request["tools"].as_array().unwrap();
                    assert!(tools.iter().any(|tool| tool["name"] == "edit_file"));
                    assert!(!tools.iter().any(|tool| tool["name"] == "apply_patch"));
                    if profile.ends_with("-v4") && turn > 0 {
                        let source_view = request["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .flat_map(|message| message["content"].as_array().unwrap())
                            .filter_map(|block| {
                                serde_json::from_str::<Value>(block["text"].as_str()?).ok()
                            })
                            .find_map(|item| item.get("source_view").cloned())
                            .expect("observed source should be presented after history");
                        assert_eq!(source_view[0]["path"], "app.py");
                        if turn == 2 {
                            assert_eq!(source_view[0]["source"], "1 | boundary = 19\n");
                        } else {
                            assert_eq!(source_view[0]["source"], "");
                        }
                        let tool_result = &request["messages"][2]["content"][0];
                        assert_eq!(
                            tool_result["content"]
                                .as_str()
                                .unwrap()
                                .contains("boundary = 19"),
                            turn == 1
                        );
                    }
                    let calls = match turn {
                        0 => vec![messages_tool(
                            "read_file",
                            json!({
                                "path":"app.py", "start_line":1, "end_line":1
                            }),
                        )],
                        1 | 2 => {
                            let result: Value = serde_json::from_str(
                                request["messages"][2]["content"][0]["content"]
                                    .as_str()
                                    .unwrap(),
                            )
                            .unwrap();
                            assert!(result.get("file_read_sha256").is_none());
                            let output = result["output"].as_str().unwrap();
                            assert!(output.starts_with("version_id=1\n"));
                            if stale {
                                // The exact source fragment still exists after the external edit.
                                fs::write(&file, CONCURRENT).unwrap();
                            }
                            if turn == 2 {
                                let rejected = &request["messages"][4]["content"][0];
                                assert_eq!(rejected["is_error"], true);
                                assert!(
                                    rejected["content"]
                                        .as_str()
                                        .unwrap()
                                        .contains("for that path")
                                );
                            }
                            let path = if stale || turn == 2 {
                                "app.py"
                            } else {
                                "other.py"
                            };
                            let mut edit = messages_tool(
                                "edit_file",
                                json!({
                                    "path":path, "version_id":1, "edits":[{"old":"= 19","new":"= 18"}]
                                }),
                            );
                            edit["id"] = json!(format!("edit_{turn}"));
                            vec![edit]
                        }
                        3 | 4 => {
                            let updated = &request["messages"][6]["content"][0];
                            assert!(
                                updated["content"]
                                    .as_str()
                                    .unwrap()
                                    .contains("version_id=3")
                            );
                            if turn == 4 {
                                let rejected = &request["messages"][8]["content"][0];
                                assert_eq!(rejected["is_error"], true);
                                assert!(
                                    rejected["content"]
                                        .as_str()
                                        .unwrap()
                                        .contains("Use its version_id=3")
                                );
                            }
                            let mut edit = messages_tool(
                                "edit_file",
                                json!({
                                    "path":"app.py", "version_id": if turn == 3 {1} else {3},
                                    "edits":[{"old":"# initial","new":"# final"}]
                                }),
                            );
                            edit["id"] = json!(format!("edit_{turn}"));
                            vec![edit]
                        }
                        5 => vec![messages_tool("verify", json!({"criterion_id":"check-1"}))],
                        _ => vec![],
                    };
                    send_body(
                        &mut connection,
                        &messages_body(&calls, "tool_use", true, true),
                    );
                }
            }
        });
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&root)
                .arg("--data-dir")
                .arg(directory.path().join("data"));
            command
        };
        let completed = cli()
            .args([
                "run",
                "Fix the boundary",
                "--verify",
                &verify,
                "--provider",
                "deepseek",
                "--protocol",
                "messages",
                "--model",
                "deepseek-flash",
                "--profile",
                profile,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--max-steps",
                "7",
            ])
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        server.join().unwrap();
        assert_eq!(
            completed.status.code(),
            Some(i32::from(stale)),
            "{:?}",
            completed
        );
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            if stale { CONCURRENT } else { AFTER }
        );
        assert_eq!(fs::read_to_string(root.join("other.py")).unwrap(), BEFORE);
        let events = cli().args(["status", "--events"]).output().unwrap();
        assert!(events.status.success());
        let effects: Vec<_> = String::from_utf8(events.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| {
                event["kind"] == "tool_started" && event["intent"]["call"]["tool"] == "edit_file"
            })
            .map(|event| event["intent"]["effect"].clone())
            .collect();
        assert_eq!(effects.first(), Some(&json!("read_only")));
        if !stale {
            assert_eq!(effects[1]["files"][0]["before"], sha256(BEFORE.as_bytes()));
            assert_eq!(effects[2], json!("read_only"));
            assert_eq!(
                effects[3]["files"][0]["before"],
                sha256(b"boundary = 18\n# initial\n")
            );
        }
    }
}

#[test]
fn messages_with_unconfirmed_tool_blocks_never_start_a_write() {
    for (reason, close_block, stop_message, expected) in [
        ("tool_use", true, false, "without message_stop"),
        ("tool_use", false, true, "with an open content block"),
        ("max_tokens", false, true, "exceeded the output limit"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(15));
            read_protocol_request(&stream, true);
            let write = messages_tool(
                "write_file",
                json!({
                    "path": "unexpected.rs", "contents": "unconfirmed", "expected_sha256": null
                }),
            );
            send_body(
                &mut stream,
                &messages_body(&[write], reason, close_block, stop_message),
            );
        });
        let output = demo_client("deepseek", "fixture", &endpoint)
            .args(["--protocol", "messages", "--max-steps", "1"])
            .output()
            .unwrap();
        server.join().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let events = String::from_utf8(output.stderr).unwrap();
        assert!(events.contains(expected), "{events}");
        assert!(!events.contains("Tool:"), "{events}");
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("Tools: 0")
        );
    }
}

#[test]
fn token_preflight_recovers_two_distinct_assertions_in_one_run() {
    assert_in_run_recovery(false, RepairFixture::TwoSites);
    assert_in_run_recovery(true, RepairFixture::TwoSites);
}

#[test]
fn token_preflight_does_not_retry_the_same_failing_assertion() {
    assert_in_run_recovery(true, RepairFixture::RepeatedSite);
}

#[test]
fn a_workspace_change_during_a_focused_response_prevents_the_edit() {
    assert_in_run_recovery(false, RepairFixture::ChangedWorkspace);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepairFixture {
    TwoSites,
    RepeatedSite,
    ChangedWorkspace,
}

fn assert_in_run_recovery(messages: bool, fixture: RepairFixture) {
    let directory = tempfile::tempdir().unwrap();
    let repo = directory.path().join("workspace");
    fs::create_dir_all(repo.join("src")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let manifest =
        "[package]\nname = \"repair-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    fs::write(repo.join("Cargo.toml"), manifest).unwrap();
    fs::write(repo.join(".gitignore"), "target/\nCargo.lock\n").unwrap();
    let original = "#[test]\nfn values() {\n    let observed = (8, 7);\n    assert_eq!(observed.0, 8);\n    assert_eq!(observed.1, 7);\n}\n";
    fs::write(repo.join("src/lib.rs"), original).unwrap();

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (provider, protocol, profile) = if messages {
        ("deepseek", "messages", "deepseek-flash-messages-v7")
    } else {
        ("openai", "responses", "openai-responses-v2")
    };
    let endpoint = format!("http://{}/{protocol}", listener.local_addr().unwrap());
    let external_note = repo.join("operator-note.txt");
    let server = thread::spawn(move || {
        let wrong = original
            .replace("observed.0, 8", "observed.0, 9")
            .replace("observed.1, 7", "observed.1, 8");
        let deadline = Instant::now() + Duration::from_secs(10);
        let turns = [
            Some((
                "write_file",
                json!({"path": "src/lib.rs", "contents": wrong, "expected_sha256": sha256(original.as_bytes())}),
            )),
            Some(("verify", json!({"criterion_id": "stable"}))),
            Some(("verify", json!({"criterion_id": "behavior"}))),
            Some((
                "edit_file",
                json!({"path": "src/lib.rs", "version_id": 4, "edits": [
                    {"old": "observed.0, 9", "new": if fixture == RepairFixture::RepeatedSite { "observed.0, 10" } else { "observed.0, 8" }}
                ]}),
            )),
            Some((
                "edit_file",
                json!({"path": "src/lib.rs", "version_id": 8, "edits": [
                    {"old": "observed.1, 8", "new": "observed.1, 7"}
                ]}),
            )),
            None,
        ];
        for (index, turn) in turns
            .into_iter()
            .take(if fixture == RepairFixture::TwoSites {
                6
            } else {
                4
            })
            .enumerate()
        {
            let mut stream = accept_until(&listener, deadline);
            let (request, _) = read_protocol_request(&stream, messages);
            let wire = request.to_string();
            if index == 3 && fixture == RepairFixture::ChangedWorkspace {
                fs::write(&external_note, "A workspace change outside the edit.\n").unwrap();
            }
            if (3..5).contains(&index) {
                let tools = request["tools"].as_array().unwrap();
                assert_eq!(tools.len(), 1);
                assert!(wire.contains("Source at version_id="));
                let source = if index == 3 {
                    "src/lib.rs:4"
                } else {
                    "src/lib.rs:5"
                };
                assert!(wire.contains(source), "{wire}");
                assert!(
                    wire.contains("passed [stable]; failed [behavior]"),
                    "{wire}"
                );
            }
            if index == 5 {
                assert!(request.get("tools").is_none() || request["tools"] == json!([]));
                assert!(
                    wire.contains("Verified on the final workspace: behavior, stable"),
                    "{wire}"
                );
            }
            let decision = r#"{"outcome":"finish","message":"Both assertions and checks pass."}"#;
            let usage = if index == 2 { 10600 } else { 100 };
            if messages {
                let calls: Vec<_> = turn
                    .into_iter()
                    .map(|(name, args)| {
                        let mut call = messages_tool(name, args);
                        call["id"] = json!(format!("tool_{index}"));
                        call
                    })
                    .collect();
                let body = messages_body(&calls, "tool_use", true, true)
                    .replace("\"input_tokens\":3", &format!("\"input_tokens\":{usage}"))
                    .replace(
                        "\"text\":\"Done.\"",
                        &format!("\"text\":{}", json!(decision)),
                    );
                send_body(&mut stream, &body);
            } else {
                let item = match turn {
                    Some((name, args)) => {
                        let mut call = function_call(name, args);
                        call["call_id"] = json!(format!("call_{index}"));
                        call
                    }
                    None => {
                        json!({"type":"message","content":[{"type":"output_text","text":decision}]})
                    }
                };
                let event = json!({"type":"response.completed","response":{"status":"completed","output":[item],"usage":{"input_tokens":usage,"output_tokens":2,"total_tokens":usage+2}}});
                send_body(&mut stream, &format!("data: {event}\n\n"));
            }
        }
    });
    let behavior = json!({
        "id":"behavior","requirement":"Run the original assertions unchanged in scope",
        "argv":["cargo", "test", "--offline", "--quiet"]
    });
    let stable = json!({
        "id":"stable","requirement":"A second registered check",
        "argv":["true"]
    });
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(directory.path().join("state"))
            .env("NO_PROXY", "127.0.0.1")
            .env("JIGUANG_TEST_API_KEY", "test-only-token");
        command
    };
    let model = if messages {
        "deepseek-flash"
    } else {
        "openai-fixture"
    };
    let output = cli()
        .args([
            "run",
            "Keep both assertions on the observed values.",
            "--accept",
            &behavior.to_string(),
            "--accept",
            &stable.to_string(),
            "--provider",
            provider,
            "--protocol",
            protocol,
            "--profile",
            profile,
            "--model",
            model,
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-tokens",
            "14000",
            "--max-tools",
            "12",
            "--max-steps",
            "7",
        ])
        .output()
        .unwrap();
    let trace = String::from_utf8_lossy(&output.stderr);
    let report = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.success(),
        fixture == RepairFixture::TwoSites,
        "{report}\n{trace}"
    );
    server.join().unwrap();
    let status = cli().args(["status", "--json"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(status["run"]["resumed_from"].is_null());
    let actual = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    match fixture {
        RepairFixture::RepeatedSite => {
            assert_eq!(status["outcome"], "budget_exhausted");
            assert_eq!(trace.matches("Tool: read_file").count(), 1, "{trace}");
            assert_eq!(trace.matches("Tool: edit_file").count(), 1, "{trace}");
            assert!(actual.contains("assert_eq!(observed.0, 10);"));
        }
        RepairFixture::TwoSites => {
            assert_eq!(status["outcome"], "completed");
            assert_eq!(trace.matches("Tool: read_file").count(), 2, "{trace}");
            assert_eq!(trace.matches("Tool: edit_file").count(), 2, "{trace}");
            assert_eq!(actual, original);
            assert!(report.contains("Model requests: 6 | Tools: 11"), "{report}");
        }
        RepairFixture::ChangedWorkspace => {
            assert_eq!(status["outcome"], "blocked");
            assert_eq!(trace.matches("Tool: read_file").count(), 1, "{trace}");
            assert!(!trace.contains("Tool: edit_file"), "{trace}");
            assert!(report.contains("workspace changed while preparing the localized repair"));
            assert!(actual.contains("assert_eq!(observed.0, 9);"));
            assert_eq!(
                fs::read_to_string(repo.join("operator-note.txt")).unwrap(),
                "A workspace change outside the edit.\n"
            );
        }
    }
}

#[test]
fn cancelling_an_inflight_response_never_starts_a_tool() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let (ready, wait_until_streaming) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut stream = accept_until(&listener, Instant::now() + Duration::from_secs(15));
        read_request(&stream);
        let item = function_call(
            "write_file",
            json!({
                "path": "unexpected.rs", "contents": "unconfirmed", "expected_sha256": null
            }),
        );
        let partial = json!({"type":"response.output_item.done", "item": item});
        write!(stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 4096\r\n\r\ndata: {partial}\n\n"
        ).unwrap();
        ready.send(()).unwrap();
        // Keep the stream incomplete until the client drops the connection.
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
    let child = demo_client("openai", "fixture", &endpoint)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until_streaming
        .recv_timeout(Duration::from_secs(15))
        .unwrap();
    let started = Instant::now();
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let output = child.wait_with_output().unwrap();
    server.join().unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    eprintln!("Cancelled an open HTTP response in {elapsed:?}.");
    assert_eq!(output.status.code(), Some(130));
    let events = String::from_utf8(output.stderr).unwrap();
    assert!(events.contains("Model request cancelled."), "{events}");
    assert!(!events.contains("Tool:"), "{events}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Tools: 0")
    );
}

#[test]
fn revised_task_projects_original_failure_on_both_wire_protocols() {
    assert_revised_task_evidence(None, false);
}

#[test]
fn windowed_revised_task_projects_original_failure_on_both_wire_protocols() {
    assert_revised_task_evidence(Some("16000"), false);
}

#[test]
fn checkpointed_revised_task_projects_original_failure_on_both_wire_protocols() {
    assert_revised_task_evidence(Some("16000"), true);
}

fn assert_revised_task_evidence(window: Option<&'static str>, expects_checkpoint: bool) {
    for (messages, provider, profile) in [
        (false, "openai", "openai-responses-v2"),
        (true, "deepseek", "deepseek-flash-messages-v7"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("workspace");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        fs::write(repo.join("app.txt"), "original\n").unwrap();
        let expected = directory.path().join("expected.txt");
        fs::write(&expected, "fixed\n").unwrap();
        let script = directory.path().join("fake.json");
        let accept = json!({
            "id":"behavior","requirement":"Check the app",
            "argv":["cmp", "app.txt", expected]
        })
        .to_string();
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&repo)
                .arg("--data-dir")
                .arg(directory.path().join("state"));
            command
        };
        fs::write(&script, r#"[{"action":"tool","call":{"tool":"verify","criterion_id":"behavior"}},{"action":"needs_input","message":"Use the next phase."}]"#).unwrap();
        let original = cli()
            .args([
                "run",
                "--profile",
                "baseline",
                "Reproduce and fix",
                "--accept",
                &accept,
                "--fake-script",
            ])
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(original.status.code(), Some(1));
        fs::write(repo.join("app.txt"), "fixed\n").unwrap();
        assert!(
            cli()
                .args([
                    "revise",
                    "--goal",
                    "Report the original failure and finished repair"
                ])
                .status()
                .unwrap()
                .success()
        );
        if expects_checkpoint {
            let mut turns =
                vec![json!({"action":"tool","call":{"tool":"verify","criterion_id":"behavior"}})];
            for file in 0..8 {
                let path = format!("notes-{file}.txt");
                let notes = (0..60)
                    .map(|line| {
                        format!(
                            "note {file}:{line} {}\n",
                            "[derived diagnostic detail]; ".repeat(4)
                        )
                    })
                    .collect::<String>();
                fs::write(repo.join(&path), notes).unwrap();
                turns.push(json!({"action":"tool","call":{"tool":"read_file","path":path,"start_line":1,"end_line":60}}));
            }
            turns
                .push(json!({"action":"needs_input","message":"Resume with the recorded checks."}));
            fs::write(&script, serde_json::to_vec(&turns).unwrap()).unwrap();
        }
        let revised = cli()
            .args(["resume", "--provider", "fake", "--fake-script"])
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(
            revised.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&revised.stderr)
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!(
            "http://{}/{}",
            listener.local_addr().unwrap(),
            if messages { "messages" } else { "responses" }
        );
        let server = thread::spawn(move || {
            let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(5));
            let (request, _) = read_protocol_request(&connection, messages);
            let facts: Vec<Value> = prompt_facts(&request, messages).collect();
            let context = facts
                .iter()
                .find(|fact| fact.get("historical_baseline_failures").is_some())
                .expect("The request must preserve the original failure as structured evidence.");
            let proof = &context["historical_baseline_failures"][0];
            assert_eq!(proof["task_revision"], 1);
            assert_eq!(proof["criterion_id"], "behavior");
            assert_eq!(proof["exit_code"], 1);
            assert!(proof["event_seq"].as_u64().unwrap() > 2);
            assert!(
                proof["untrusted_log_tail"]
                    .as_str()
                    .unwrap()
                    .contains("differ:")
            );
            assert!(!proof["artifacts"].as_array().unwrap().is_empty());
            if window.is_some() {
                assert!(facts.iter().any(|fact| fact["task_revision"] == 2));
                assert_eq!(
                    facts.iter().any(|fact| fact
                        .pointer("/context_checkpoint/through_exchange")
                        .and_then(Value::as_u64)
                        .is_some_and(|through| through >= 2)),
                    expects_checkpoint
                );
                assert_ne!(
                    proof["baseline"]["fingerprint"],
                    context["current_workspace"]
                );
                assert!(context["current_workspace"].is_string());
                assert_eq!(context["pending_checks"], json!([]));
            } else {
                assert_eq!(context["task"]["revision"], 2);
                assert_ne!(
                    proof["baseline"]["fingerprint"],
                    context["workspace"]["fingerprint"]
                );
                assert_eq!(context["missing_criteria"], json!([]));
            }
            if expects_checkpoint {
                let archived = facts
                    .iter()
                    .find_map(|fact| fact.pointer("/context_checkpoint/observed_file_ranges"))
                    .unwrap();
                assert!(archived.as_object().is_some_and(|paths| !paths.is_empty()));
                assert!(request.to_string().contains("note 7:59"));
            }
            assert_eq!(context["observed_checks"][0]["exit_code"], 0);
            assert_eq!(context["observed_checks"][0]["matches_workspace"], true);

            if messages {
                send_body(&mut connection, &messages_body(&[], "end_turn", true, true));
            } else {
                let event = json!({"type":"response.completed","response":{"status":"completed","output":[
                    {"type":"message","content":[{"type":"output_text","text":"Checked."}]}
                ]}});
                send_body(&mut connection, &format!("data: {event}\n\n"));
            }
        });
        let finish = cli()
            .args([
                "resume",
                "--provider",
                provider,
                "--profile",
                profile,
                "--protocol",
                if messages { "messages" } else { "responses" },
                "--model",
                if messages {
                    "deepseek-flash"
                } else {
                    "gpt-6.2-sol"
                },
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--request-timeout",
                "4",
            ])
            .args(window.into_iter().flat_map(|tokens| {
                [
                    "--context-window-tokens",
                    tokens,
                    "--max-output-tokens",
                    "1024",
                ]
            }))
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        assert!(
            finish.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&finish.stdout),
            String::from_utf8_lossy(&finish.stderr)
        );
        server.join().unwrap();
        if let Some(limit) = window {
            let output = cli().args(["status", "--events"]).output().unwrap();
            assert!(output.status.success());
            let body = String::from_utf8(output.stdout).unwrap();
            let events: Vec<Value> = body
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let start = events
                .iter()
                .rev()
                .find(|event| event["kind"] == "model_started")
                .unwrap();
            let reservation = &start["token_reservation"];
            let input = reservation["input"]["tokens"].as_u64().unwrap();
            let output = reservation["output_tokens"].as_u64().unwrap();
            assert!(input + output <= limit.parse::<u64>().unwrap());
            let checkpoint = events
                .iter()
                .any(|event| event["kind"] == "context_checkpointed");
            assert_eq!(checkpoint, expects_checkpoint);
            eprintln!("{provider} checkpoint={checkpoint} reserved={input}+{output}/{limit}");
        }
    }
}

fn demo_client(provider: &str, model: &str, endpoint: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
    command
        .args([
            "demo",
            "--provider",
            provider,
            "--model",
            model,
            "--endpoint",
            endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--request-timeout",
            "4",
        ])
        .env("JIGUANG_TEST_API_KEY", "test-only-token")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1");
    command
}

fn serve_demo(listener: TcpListener, provider: &str, model: &str) -> Vec<usize> {
    let original = b"pub fn is_adult(age: u8) -> bool { age > 18 }\n";
    let outputs = [
        vec![
            function_call(
                "read_file",
                json!({
                    "path": "src/lib.rs", "start_line": null, "end_line": null
                }),
            ),
            function_call("search", json!({"query": "is_adult", "path": null})),
        ],
        vec![function_call(
            "write_file",
            json!({
                "path": "src/lib.rs",
                "contents": "pub fn is_adult(age: u8) -> bool { age >= 18 }\n",
                "expected_sha256": sha256(original)
            }),
        )],
        vec![function_call(
            "verify",
            json!({"criterion_id": "verify-boundary"}),
        )],
        vec![json!({"type": "message", "content": [{"type": "output_text", "text": "Done."}]})],
    ];
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut sizes = Vec::new();
    for (turn, output) in outputs.iter().enumerate() {
        let mut stream = accept_until(&listener, deadline);
        let (request, size) = read_request(&stream);
        sizes.push(size);
        assert_eq!(request["model"], model);
        if turn == 3 {
            assert_eq!(request["tool_choice"], "none");
        }
        assert_eq!(request["stream"], true);
        assert!(
            request["instructions"]
                .as_str()
                .unwrap()
                .contains("Group independent tool calls")
        );
        if provider == "deepseek" {
            assert_eq!(request["reasoning"]["effort"], "none");
            assert!(request.get("parallel_tool_calls").is_none());
        } else {
            assert_eq!(request["parallel_tool_calls"], true);
            assert_eq!(request["store"], false);
            assert!(request.get("reasoning").is_none());
        }

        let input = request["input"].as_array().unwrap();
        let context: Value = serde_json::from_str(input[0]["content"].as_str().unwrap()).unwrap();
        assert!(context["task"]["goal"].as_str().unwrap().contains("18"));
        let mut remaining = &input[1..];
        let mut results = Vec::new();
        for group in &outputs[..turn] {
            let (group_calls, rest) = remaining.split_at(group.len());
            let (group_results, rest) = rest.split_at(group.len());
            for ((call, result), previous) in group_calls.iter().zip(group_results).zip(group) {
                assert_eq!(call["type"], "function_call");
                for key in ["call_id", "name", "arguments"] {
                    assert_eq!(call[key], previous[key]);
                }
                assert_eq!(result["type"], "function_call_output");
                assert_eq!(result["call_id"], previous["call_id"]);
                let result: Value =
                    serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
                assert_eq!(result["status"], "ok");
                results.push(result);
            }
            remaining = rest;
        }
        if turn == 3 {
            assert_eq!(remaining.len(), 2);
            assert_eq!(remaining[0]["role"], "user");
            assert!(
                remaining[0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("checks have passed")
            );
            assert_eq!(remaining[1]["role"], "user");
            assert!(
                remaining[1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("tool-call budget is exhausted")
            );
        } else {
            assert!(remaining.is_empty());
        }
        if turn > 0 {
            assert!(
                results[0]["output"]
                    .as_str()
                    .unwrap()
                    .contains(&sha256(original))
            );
        }
        if turn == 3 {
            let proof = &results[3]["verification_evidence"];
            assert_eq!(proof["before"], context["workspace"]);
            assert_eq!(proof["after"], context["workspace"]);
            assert_eq!(proof["task_revision"], 1);
            assert_eq!(proof["exit_code"], 0);
            assert_eq!(proof["criterion_id"], "verify-boundary");
            assert_eq!(proof["argv"][0], "cmp");
        }

        let event = json!({
            "type": "response.completed",
            "response": {"status": "completed", "output": output,
                         "usage": {"input_tokens": 3, "output_tokens": 2}}
        });
        let body = format!("event: response.completed\ndata: {event}\n\n");
        send_body(&mut stream, &body);
    }
    sizes
}

fn accept_until(listener: &TcpListener, deadline: Instant) -> TcpStream {
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "Responses fixture timed out");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("Responses fixture accept: {error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    stream
}

fn send_body(stream: &mut TcpStream, body: &str) {
    write!(stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ).unwrap();
}

fn read_request(stream: &TcpStream) -> (Value, usize) {
    read_protocol_request(stream, false)
}

fn read_protocol_request(stream: &TcpStream, messages: bool) -> (Value, usize) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let (route, header, credential) = if messages {
        ("POST /messages HTTP/1.1", "x-api-key", "test-only-token")
    } else {
        (
            "POST /responses HTTP/1.1",
            "authorization",
            "Bearer test-only-token",
        )
    };
    assert_eq!(line.trim_end(), route);
    let mut length = None;
    let mut auth = None;
    let mut version = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.trim_end().split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse().unwrap());
        } else if name.eq_ignore_ascii_case(header) {
            auth = Some(value.trim().to_owned());
        } else if name.eq_ignore_ascii_case("anthropic-version") {
            version = Some(value.trim().to_owned());
        }
    }
    assert_eq!(auth.as_deref(), Some(credential));
    assert_eq!(version.as_deref(), messages.then_some("2023-06-01"));
    let mut body = vec![0; length.expect("request body length")];
    reader.read_exact(&mut body).unwrap();
    (serde_json::from_slice(&body).unwrap(), body.len())
}

fn function_call(name: &str, arguments: Value) -> Value {
    json!({"type": "function_call", "status": "completed", "call_id": format!("call_{name}"),
           "name": name, "arguments": arguments.to_string()})
}

#[test]
fn native_adapters_resume_verification_after_a_large_settled_write() {
    for (provider, model) in [
        ("openai", "gpt-6.2-sol"),
        ("deepseek", "deepseek-flash"),
        ("anthropic", "glm-5.4"),
    ] {
        let messages = provider != "openai";
        let protocol = if messages { "messages" } else { "responses" };
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/{protocol}", listener.local_addr().unwrap());
        let contents = "large-native-write-marker\n".repeat(5_000);
        let expected_bytes = contents.len() as u64;
        let expected_digest = sha256(contents.as_bytes());
        let server = thread::spawn(move || {
            let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
            let (request, _) = read_protocol_request(&connection, messages);
            assert!(
                request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "create_file")
            );
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "tool_create_file",
                    "create_file",
                    json!({"path":"notes.txt", "contents":contents}),
                )),
            );

            let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
            let (request, _) = read_protocol_request(&connection, messages);
            let request = request.to_string();
            assert!(!request.contains("large-native-write-marker"));
            assert!(!request.contains("tool_create_file"));
            assert!(request.contains("notes.txt") && request.contains(&expected_digest));
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some(("tool_verify", "verify", json!({"criterion_id":"check-1"}))),
            );

            let mut connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
            let (request, _) = read_protocol_request(&connection, messages);
            let request = request.to_string();
            assert!(!request.contains("large-native-write-marker"));
            assert!(request.contains("tool_verify") && request.contains("exit status: 0"));
            send_tool_stream_fixture(&mut connection, messages, None);
        });
        let cli = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
            command
                .arg("--workspace")
                .arg(&repo)
                .arg("--data-dir")
                .arg(directory.path().join("state"));
            command
        };
        let run = cli()
            .args([
                "run",
                "Create the provided guide.",
                "--verify",
                r#"["test","-s","notes.txt"]"#,
                "--profile",
                "baseline-v2",
                "--provider",
                provider,
                "--protocol",
                protocol,
                "--model",
                model,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--context-window-tokens",
                "16000",
                "--max-output-tokens",
                "1024",
                "--max-steps",
                "3",
            ])
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{model}: {}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        server.join().unwrap();
        let events = cli().args(["status", "--events"]).output().unwrap();
        assert!(events.status.success());
        let events: Vec<Value> = serde_json::Deserializer::from_slice(&events.stdout)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        let checkpoint = events
            .iter()
            .find(|event| event["kind"] == "context_checkpointed")
            .unwrap();
        assert_eq!(checkpoint["checkpoint"]["through_exchange"], 0);
        assert_eq!(checkpoint["checkpoint"]["native_history_start"], 1);
        let request_after_write = events
            .iter()
            .filter(|event| event["kind"] == "model_started")
            .nth(1)
            .unwrap();
        let reservation = &request_after_write["token_reservation"];
        let input = reservation["input"]["tokens"].as_u64().unwrap();
        let output = reservation["output_tokens"].as_u64().unwrap();
        assert!(input + output < 16_000);
        println!("{model} portable write receipt reserved {input}+{output} tokens");
        assert_eq!(
            fs::metadata(repo.join("notes.txt")).unwrap().len(),
            expected_bytes
        );
    }
}

#[test]
fn native_read_pages_can_continue_into_a_verified_edit() {
    for (provider, model) in [
        ("openai", "gpt-6.2-sol"),
        ("deepseek", "deepseek-flash"),
        ("anthropic", "glm-5.4"),
    ] {
        let messages = provider != "openai";
        let protocol = if messages { "messages" } else { "responses" };
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let original: String = (1..=120)
            .map(|line| {
                if line == 50 {
                    "target-before\n".into()
                } else {
                    format!("{line:03} {}\n", "源码".repeat(45))
                }
            })
            .collect();
        fs::write(repo.join("notes.txt"), &original).unwrap();
        let digest = sha256(original.as_bytes());
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/{protocol}", listener.local_addr().unwrap());

        let server = thread::spawn(move || {
            let next_request = || {
                let connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
                let (request, _) = read_protocol_request(&connection, messages);
                (connection, request)
            };
            let (mut connection, _) = next_request();
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "read-first",
                    "read_file",
                    json!({"path":"notes.txt", "start_line":1, "end_line":100}),
                )),
            );
            let (mut connection, request) = next_request();
            let first = native_result(&request, messages, "read-first");
            let page = &first["file_read_page"];
            let next = page["next_start_line"]
                .as_u64()
                .expect("read preview must tell the model which line to request next");
            assert_eq!(page["last_complete_line"].as_u64(), Some(next - 1));
            println!(
                "{model} read page ends at {}, next line is {next}",
                next - 1
            );
            assert!(first["output"].as_str().unwrap().contains(&digest));
            assert!(!first["output"].as_str().unwrap().contains("target-before"));
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "read-next",
                    "read_file",
                    json!({"path":"notes.txt", "start_line":next, "end_line":60}),
                )),
            );
            let (mut connection, request) = next_request();
            let second = native_result(&request, messages, "read-next");
            assert!(
                second["output"]
                    .as_str()
                    .unwrap()
                    .contains("50 | target-before")
            );
            assert!(second["output"].as_str().unwrap().contains(&digest));
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "apply-edit",
                    "apply_patch",
                    json!({"edits":[{"path":"notes.txt","expected_sha256":digest,
                                 "old":"target-before","new":"target-after"}]}),
                )),
            );
            let (mut connection, request) = next_request();
            assert_eq!(
                native_result(&request, messages, "apply-edit")["status"],
                "ok"
            );
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some(("check-edit", "verify", json!({"criterion_id":"check-1"}))),
            );
            let (mut connection, request) = next_request();
            assert_eq!(
                native_result(&request, messages, "check-edit")["status"],
                "ok"
            );
            send_tool_stream_fixture(&mut connection, messages, None);
        });

        let result = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(directory.path().join("state"))
            .args([
                "run",
                "Update the sentinel after examining its source.",
                "--verify",
                r#"["grep","-qx","target-after","notes.txt"]"#,
                "--profile",
                "baseline-v2",
                "--provider",
                provider,
                "--protocol",
                protocol,
                "--model",
                model,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--context-window-tokens",
                "64000",
                "--max-output-tokens",
                "1024",
                "--max-steps",
                "5",
            ])
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        server.join().unwrap();
        assert!(
            result.status.success(),
            "{model}: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            fs::read_to_string(repo.join("notes.txt")).unwrap(),
            original.replace("target-before", "target-after")
        );
    }
}

#[test]
fn native_overlapping_reads_prompt_a_repair_when_the_source_is_already_visible() {
    let directory = tempfile::tempdir().unwrap();
    let repo = directory.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let original = "first\nsecond\nthird\nfourth\nfifth\nwrong-marker\nseventh\neighth\n";
    fs::write(repo.join("notes.txt"), original).unwrap();
    let digest = sha256(original.as_bytes());
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());

    let server = thread::spawn(move || {
        let next_request = || {
            let connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
            let (request, _) = read_request(&connection);
            (connection, request)
        };
        for (call_id, start, end) in [
            ("wide", 1, 8),
            ("first-subset", 2, 3),
            ("second-subset", 4, 5),
        ] {
            let (mut connection, request) = next_request();
            assert!(!request.to_string().contains("No new tool evidence"));
            send_tool_stream_fixture(
                &mut connection,
                false,
                Some((
                    call_id,
                    "read_file",
                    json!({"path":"notes.txt", "start_line":start, "end_line":end}),
                )),
            );
        }
        let (mut connection, request) = next_request();
        let request = request.to_string();
        assert!(request.contains("6 | wrong-marker"));
        assert!(
            request.contains("No new tool evidence"),
            "subset reads must not count as new evidence"
        );
        send_tool_stream_fixture(
            &mut connection,
            false,
            Some((
                "write",
                "apply_patch",
                json!({"edits":[{"path":"notes.txt", "expected_sha256":digest, "old":"wrong-marker", "new":"right-marker"}]}),
            )),
        );
        let (mut connection, request) = next_request();
        assert_eq!(native_result(&request, false, "write")["status"], "ok");
        send_tool_stream_fixture(
            &mut connection,
            false,
            Some(("check", "verify", json!({"criterion_id":"check-1"}))),
        );
        let (mut connection, request) = next_request();
        assert_eq!(native_result(&request, false, "check")["status"], "ok");
        send_tool_stream_fixture(&mut connection, false, None);
    });

    let result = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace")
        .arg(&repo)
        .arg("--data-dir")
        .arg(directory.path().join("state"))
        .args([
            "run",
            "Correct the marker after inspecting the source.",
            "--verify",
            r#"["grep","-qx","right-marker","notes.txt"]"#,
            "--profile",
            "baseline-v2",
            "--provider",
            "openai",
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-steps",
            "6",
            "--request-timeout",
            "5",
        ])
        .env("JIGUANG_TEST_API_KEY", "test-only-token")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).unwrap(),
        original.replace("wrong-marker", "right-marker")
    );
}

#[test]
fn native_read_pages_resume_from_source_hidden_by_the_context_preview() {
    const TARGET_LINE: usize = 37;
    let directory = tempfile::tempdir().unwrap();
    let repo = directory.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let mut lines: Vec<_> = (1..=120)
        .map(|line| {
            if line == TARGET_LINE {
                format!("target-before {}\n", "x".repeat(1900))
            } else {
                format!("{line:03} {}\n", "源码".repeat(45))
            }
        })
        .collect();
    let numbered_bytes: usize = lines[..TARGET_LINE]
        .iter()
        .enumerate()
        .map(|(index, row)| format!("{} | {row}", index + 1).len())
        .sum();
    let end_of_row = lines[0].len() - 1;
    // Put the target at the end of the executor's complete 12 KiB page.
    lines[0].insert_str(end_of_row, &"a".repeat(12 * 1024 - 1 - numbered_bytes));
    let original = lines.concat();
    fs::write(repo.join("notes.txt"), &original).unwrap();
    fs::write(
        repo.join("companion.txt"),
        "Other evidence in the same batch.\n",
    )
    .unwrap();

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let next_request = || {
            let connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
            let (request, _) = read_request(&connection);
            (connection, request)
        };
        let (mut connection, _) = next_request();
        let output: Vec<_> = [
            (
                "read-first",
                json!({"path":"notes.txt", "start_line":1, "end_line":100}),
            ),
            (
                "read-companion",
                json!({"path":"companion.txt", "start_line":1, "end_line":1}),
            ),
        ]
        .into_iter()
        .map(|(id, args)| {
            json!({"type":"function_call", "status":"completed",
            "call_id":id, "name":"read_file", "arguments":args.to_string()})
        })
        .collect();
        let event = json!({"type":"response.completed","response":{"status":"completed",
            "output":output,"usage":{"input_tokens":100,"output_tokens":15}}});
        send_body(&mut connection, &format!("data: {event}\n\n"));

        let (mut connection, request) = next_request();
        let first = native_result(&request, false, "read-first");
        let next = first["file_read_page"]["next_start_line"].as_u64().unwrap();
        assert_eq!(
            first["file_read_page"]["last_complete_line"].as_u64(),
            Some(next - 1)
        );
        assert!(!request.to_string().contains("target-before"));
        assert!(
            next <= TARGET_LINE as u64,
            "cursor {next} skipped the unread target at {TARGET_LINE}"
        );
        println!("Context preview ends at {}, next line is {next}", next - 1);
        send_tool_stream_fixture(
            &mut connection,
            false,
            Some((
                "read-next",
                "read_file",
                json!({"path":"notes.txt", "start_line":next, "end_line":60}),
            )),
        );

        let (mut connection, request) = next_request();
        assert!(
            request
                .to_string()
                .contains(&format!("{TARGET_LINE} | target-before"))
        );
        let next_read = native_result(&request, false, "read-next");
        let version_id: usize = next_read["output"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .strip_prefix("version_id=")
            .unwrap()
            .parse()
            .unwrap();
        send_tool_stream_fixture(
            &mut connection,
            false,
            Some((
                "apply-edit",
                "edit_file",
                json!({"path":"notes.txt","version_id":version_id,
                "edits":[{"old":"target-before","new":"target-after"}]}),
            )),
        );

        let (mut connection, request) = next_request();
        assert_eq!(native_result(&request, false, "apply-edit")["status"], "ok");
        send_tool_stream_fixture(
            &mut connection,
            false,
            Some(("check-edit", "verify", json!({"criterion_id":"check-1"}))),
        );
        let (mut connection, request) = next_request();
        assert_eq!(native_result(&request, false, "check-edit")["status"], "ok");
        send_tool_stream_fixture(&mut connection, false, None);
    });

    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jiguang"));
        command
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(directory.path().join("state"));
        command
    };
    let result = cli()
        .args([
            "run",
            "Update the sentinel after examining its source.",
            "--verify",
            r#"["grep","-q","^target-after ","notes.txt"]"#,
            "--profile",
            "openai-responses-v9",
            "--provider",
            "openai",
            "--model",
            "fixture",
            "--endpoint",
            &endpoint,
            "--api-key-env",
            "JIGUANG_TEST_API_KEY",
            "--max-output-tokens",
            "1024",
            "--max-steps",
            "5",
        ])
        .env("JIGUANG_TEST_API_KEY", "test-only-token")
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).unwrap(),
        original.replace("target-before", "target-after")
    );

    let output = cli().args(["status", "--events"]).output().unwrap();
    assert!(output.status.success());
    let events: Vec<Value> = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    let first_read = events
        .iter()
        .find(|event| {
            event["kind"] == "tool_started"
                && event["intent"]["call"]["path"] == "notes.txt"
                && event["intent"]["call"]["start_line"] == 1
        })
        .unwrap();
    let receipt = &events
        .iter()
        .find(|event| {
            event["kind"] == "tool_finished"
                && event["execution_id"] == first_read["intent"]["execution_id"]
        })
        .unwrap()["result"];
    assert_eq!(receipt["file_read_page"]["last_complete_line"], TARGET_LINE);
    assert_eq!(
        receipt["file_read_page"]["next_start_line"],
        TARGET_LINE + 1
    );
    assert!(
        receipt["output"]
            .as_str()
            .unwrap()
            .contains("target-before")
    );
}

#[test]
fn native_artifact_pages_reveal_a_repair_beyond_the_verification_preview() {
    for (provider, model) in [
        ("openai", "gpt-6.2-sol"),
        ("deepseek", "deepseek-flash"),
        ("anthropic", "glm-5.4"),
    ] {
        let messages = provider != "openai";
        let protocol = if messages { "messages" } else { "responses" };
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        fs::write(repo.join("settings.txt"), "state=stale\n").unwrap();
        let diagnostic = json!({"path":"settings.txt","old":"state=stale","new":"state=verified"});
        let log: String = (1..=120)
            .map(|line| {
                if line == 73 {
                    format!("repair {diagnostic}\n")
                } else {
                    format!("record {line} {}\n", "diagnostic padding ".repeat(15))
                }
            })
            .collect();
        fs::write(repo.join("check.sh"), format!(
            "if grep -qx state=verified settings.txt; then exit 0; fi\ncat >&2 <<'DIAGNOSTIC'\n{log}DIAGNOSTIC\nexit 3\n"
        )).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/{protocol}", listener.local_addr().unwrap());

        let server = thread::spawn(move || {
            let next_request = || {
                let connection = accept_until(&listener, Instant::now() + Duration::from_secs(10));
                let (request, _) = read_protocol_request(&connection, messages);
                (connection, request)
            };
            let (mut connection, _) = next_request();
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some(("red", "verify", json!({"criterion_id":"check-1"}))),
            );
            let (mut connection, request) = next_request();
            let failure = native_result(&request, messages, "red");
            assert_eq!(failure["status"], "error");
            assert!(!failure["output"].as_str().unwrap().contains("repair {"));
            let artifact = failure["artifacts"][1]["id"].as_str().unwrap();
            assert_eq!(failure["artifacts"][1]["truncated"], false);
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "log-first",
                    "read_artifact",
                    json!({"id":artifact,"start_line":1,"end_line":120}),
                )),
            );

            let (mut connection, request) = next_request();
            let first = native_result(&request, messages, "log-first");
            assert!(!first["output"].as_str().unwrap().contains("repair {"));
            let page = &first["file_read_page"];
            let next = page["next_start_line"]
                .as_u64()
                .expect("the artifact preview needs a continuation line");
            assert_eq!(page["last_complete_line"].as_u64(), Some(next - 1));
            assert!(first.get("file_read_sha256").is_none());
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "log-look-back",
                    "read_artifact",
                    json!({"id":artifact,"start_line":1,"end_line":3}),
                )),
            );

            let (mut connection, request) = next_request();
            let look_back = native_result(&request, messages, "log-look-back");
            assert_eq!(look_back["file_read_page"]["last_complete_line"], 3);
            assert_eq!(look_back["file_read_page"]["next_start_line"], 4);
            match provider {
                "openai" => {
                    let rejected = json!({"type":"response.failed","response":{
                        "status":"failed", "error":{"code":"context_length_exceeded"},
                        "usage":{"input_tokens":73,"output_tokens":2,
                                 "input_tokens_details":{"cached_tokens":18}}
                    }});
                    send_body(&mut connection, &format!("data: {rejected}\n\n"));
                }
                "deepseek" => send_bad_request(
                    &mut connection,
                    json!({"type":"error","error":{"type":"invalid_request_error",
                           "message":"prompt is too long: 64001 tokens > 64000 maximum"}}),
                ),
                _ => send_bad_request(
                    &mut connection,
                    json!({"error":{"code":"1261","message":"Prompt 超长"}}),
                ),
            }

            let (mut connection, request) = next_request();
            let checkpoint = prompt_facts(&request, messages)
                .find(|facts| facts["context_checkpoint"].is_object())
                .expect("The next request must use the compacted checkpoint.");
            let recovered = checkpoint["context_checkpoint"]["artifact_read_pages"][artifact]
                ["next_start_line"]
                .as_u64()
                .expect("The archived log must retain its continuation line after looking back.");
            assert_eq!(recovered, next);
            println!("{model} resumes the archived log at line {recovered}");
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "log-next",
                    "read_artifact",
                    json!({"id":artifact,"start_line":recovered,"end_line":80}),
                )),
            );

            let (mut connection, request) = next_request();
            let second = native_result(&request, messages, "log-next");
            assert_eq!(second["file_read_page"]["last_complete_line"], 80);
            assert_eq!(second["file_read_page"]["next_start_line"], 81);
            let repair: Value = second["output"]
                .as_str()
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("73 | repair "))
                .map(|encoded| serde_json::from_str(encoded).unwrap())
                .expect("the next page must contain the diagnostic repair");
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "read-source",
                    "read_file",
                    json!({"path":repair["path"],"start_line":1,"end_line":1}),
                )),
            );

            let (mut connection, request) = next_request();
            let read = native_result(&request, messages, "read-source");
            let source = read["output"].as_str().unwrap();
            assert!(source.contains(repair["old"].as_str().unwrap()));
            let digest = source
                .lines()
                .next()
                .unwrap()
                .split_once(" sha256=")
                .unwrap()
                .1;
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some((
                    "apply-fix",
                    "apply_patch",
                    json!({"edits":[{"path":repair["path"],"expected_sha256":digest,
                    "old":repair["old"],"new":repair["new"]}]}),
                )),
            );

            let (mut connection, request) = next_request();
            assert_eq!(
                native_result(&request, messages, "apply-fix")["status"],
                "ok"
            );
            send_tool_stream_fixture(
                &mut connection,
                messages,
                Some(("green", "verify", json!({"criterion_id":"check-1"}))),
            );
            let (mut connection, request) = next_request();
            assert_eq!(native_result(&request, messages, "green")["status"], "ok");
            send_tool_stream_fixture(&mut connection, messages, None);
        });
        let result = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(directory.path().join("state"))
            .args([
                "run",
                "Find and fix the failing configuration check.",
                "--verify",
                r#"["sh","check.sh"]"#,
                "--profile",
                "baseline-v2",
                "--provider",
                provider,
                "--protocol",
                protocol,
                "--model",
                model,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--context-window-tokens",
                "64000",
                "--max-output-tokens",
                "1024",
                "--max-steps",
                "9",
            ])
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        server.join().unwrap();
        assert!(
            result.status.success(),
            "{model}: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            fs::read_to_string(repo.join("settings.txt")).unwrap(),
            "state=verified\n"
        );
        let events = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .arg("--workspace")
            .arg(&repo)
            .arg("--data-dir")
            .arg(directory.path().join("state"))
            .args(["status", "--events"])
            .output()
            .unwrap();
        assert!(events.status.success());
        let refusal = serde_json::Deserializer::from_slice(&events.stdout)
            .into_iter::<Value>()
            .map(Result::unwrap)
            .find(|event| event["error"]["kind"] == "context_limit")
            .expect("The adapter must record the native failure as a context limit.");
        if messages {
            assert!(refusal["usage"].is_null(), "{refusal}");
            assert!(refusal["cache_usage"].is_null(), "{refusal}");
        } else {
            assert_eq!(
                refusal["usage"],
                json!({"input_tokens":73,"output_tokens":2})
            );
            assert_eq!(refusal["cache_usage"]["read_tokens"], 18);
        }
    }
}

fn send_bad_request(stream: &mut TcpStream, body: Value) {
    let body = body.to_string();
    write!(stream,
        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ).unwrap();
}

fn prompt_facts(request: &Value, messages: bool) -> impl Iterator<Item = Value> {
    request[if messages { "messages" } else { "input" }]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|message| {
            let content = &message["content"];
            content.as_str().into_iter().chain(
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|block| block["text"].as_str()),
            )
        })
        .filter_map(|content| serde_json::from_str(content).ok())
}

fn native_result(request: &Value, messages: bool, id: &str) -> Value {
    let body = if messages {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .find(|block| block["tool_use_id"] == id)
            .and_then(|block| block["content"].as_str())
    } else {
        request["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == id)
            .and_then(|item| item["output"].as_str())
    };
    serde_json::from_str(body.expect("paired tool result")).unwrap()
}

fn send_tool_stream_fixture(
    connection: &mut TcpStream,
    messages: bool,
    call: Option<(&str, &str, Value)>,
) {
    if messages {
        let tools: Vec<_> = call
            .into_iter()
            .map(|(id, name, parameters)| json!({"type":"tool_use","id":id,"name":name,"input":parameters}))
            .collect();
        send_body(connection, &messages_body(&tools, "tool_use", true, true));
    } else {
        let item = match call {
            Some((id, name, parameters)) => {
                json!({"type":"function_call", "status":"completed", "call_id":id,
                "name":name, "arguments":parameters.to_string()})
            }
            None => json!({"type":"message", "content":[{"type":"output_text", "text":"Done."}]}),
        };
        let event = json!({"type":"response.completed", "response":{"status":"completed",
            "output":[item], "usage":{"input_tokens":100, "output_tokens":15}}});
        send_body(connection, &format!("data: {event}\n\n"));
    }
}

fn messages_tool(name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": format!("tool_{name}"), "name": name, "input": input})
}

fn messages_body(tools: &[Value], reason: &str, close_block: bool, stop_message: bool) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {
        "role": "assistant", "content": [], "usage": {"input_tokens": 3,
            "cache_read_input_tokens": 4, "cache_creation_input_tokens": 2, "output_tokens": 1}
    }})];
    let reason = if tools.is_empty() {
        events.extend([
            json!({"type":"content_block_start", "index":0, "content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta", "index":0, "delta":{"type":"text_delta","text":"Done."}}),
            json!({"type":"content_block_stop", "index":0}),
        ]);
        "end_turn"
    } else {
        for (index, tool) in tools.iter().enumerate() {
            let mut block = tool.clone();
            block["input"] = json!({});
            events
                .push(json!({"type":"content_block_start", "index":index, "content_block":block}));
            let args = tool["input"].to_string();
            for part in [&args[..1], &args[1..]] {
                events.push(json!({"type":"content_block_delta", "index":index,
                    "delta":{"type":"input_json_delta", "partial_json":part}}));
            }
            if close_block {
                events.push(json!({"type":"content_block_stop", "index":index}));
            }
        }
        reason
    };
    events.push(json!({"type":"message_delta", "delta":{"stop_reason":reason}, "usage":{"output_tokens":2}}));
    if stop_message {
        events.push(json!({"type":"message_stop"}));
    }
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\r\ndata: {event}\r\n\r\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}
