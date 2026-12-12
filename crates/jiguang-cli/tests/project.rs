use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};

#[test]
fn unified_command_surface_keeps_native_and_engine_help_distinct() {
    for (args, needle) in [
        (vec!["--help"], "workbench"),
        (vec!["workbench", "--help"], "project-config"),
        (vec!["project", "--help"], "verify"),
        (vec!["run", "--help"], "--project"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains(needle));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn agent_and_model_free_cli_share_the_same_project_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q", "--template="])
            .status()
            .unwrap()
            .success()
    );
    let spec = dir.path().join("rules.json");
    let script = dir.path().join("fake.json");
    fs::write(&spec,json!({"version":1,"objective":"Project verification","behaviors":[
        {"id":"entry","requirement":"CLI is wired","decision":"compilation alone is insufficient","paths":["cli"],
        "argv":["/usr/bin/grep","-qx","connected","cli"]}
    ]}).to_string()).unwrap();
    fs::write(&script,r#"[{"action":"tool","call":{"tool":"verify","criterion_id":"entry"}},{"action":"finish","message":"Verified CLI."},{"action":"finish","message":"Verified CLI."}]"#).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .current_dir(&repo)
            .env("JIGUANG_DATA_DIR", dir.path().join("data"))
            .env_remove("JIGUANG_WORKBENCH_PORT")
            .args(args)
            .output()
            .unwrap()
    };
    let parse = |out: Output| -> Value {
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    assert!(!invoke(&["project", "status"]).status.success());
    assert!(
        invoke(&["project", "register", spec.to_str().unwrap()])
            .status
            .success()
    );
    let first = invoke(&["project", "verify", "entry", "--json"]);
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&first.stdout).unwrap()["checks"][0]["state"],
        "failed"
    );
    fs::write(repo.join("cli"), "connected\n").unwrap();
    assert_eq!(
        parse(invoke(&["project", "status", "--json"]))["checks"][0]["state"],
        "stale"
    );
    let done = invoke(&[
        "run",
        "Confirm the entry behavior",
        "--project",
        "entry",
        "--fake-script",
        script.to_str().unwrap(),
    ]);
    assert!(done.status.success(), "{done:?}");
    let report = parse(invoke(&["project", "status", "--json"]));
    assert_eq!(report["all_registered_passed"], true, "{report}");
    assert_eq!(report["checks"][0]["comparison"], "recovered");
    let gate = parse(invoke(&["project", "gate"]));
    assert_eq!(
        parse(invoke(&["project", "review"]))["status"],
        "ready_for_review"
    );
    assert_eq!(gate["passed"], true);
    assert!(!gate.to_string().contains("grep"));
    let pending = parse(invoke(&["project", "verify", "--pending", "--json"]));
    assert_eq!(pending["all_registered_passed"], true);
    let today = invoke(&["today"]);
    assert!(String::from_utf8_lossy(&today.stdout).contains("Next: Review"));
    let history = parse(invoke(&["project", "history", "entry"]));
    assert_eq!(history.as_array().unwrap().len(), 2, "{history}");
    assert_ne!(history[0]["source"], "local");
    assert_eq!(history[1]["source"], "local");
    assert!(
        !invoke(&["run", "bad", "--project", "entry", "--verify", "[\"true\"]"])
            .status
            .success()
    );
    assert!(!invoke(&["project", "why", "../secret"]).status.success());
    assert_eq!(parse(invoke(&["project", "why", "cli"]))[0]["id"], "entry");
    let info = invoke(&["workbench", "config", "show"]);
    assert!(info.status.success());
    assert!(String::from_utf8_lossy(&info.stdout).contains("7879"));
    let settings = parse(invoke(&[
        "project",
        "engine",
        "enable",
        "--fake-script",
        script.to_str().unwrap(),
        "--max-steps",
        "6",
    ]));
    assert_eq!(settings["budget"]["steps"], 6);
    assert_eq!(settings, parse(invoke(&["project", "engine", "show"])));
    assert!(parse(invoke(&["project", "engine", "disable"])).is_null());
    assert!(
        !invoke(&[
            "project",
            "engine",
            "enable",
            "--provider",
            "bigmodel",
            "--model",
            "glm-5.4"
        ])
        .status
        .success()
    );
    let rates = dir.path().join("rates.json");
    fs::write(&rates,r#"{"currency":"CNY","limit_nanos":10000,"input_nanos":8,"cached_nanos":1,"output_nanos":32}"#).unwrap();
    for (provider, model) in [("bigmodel", "glm-5.4"), ("deepseek", "deepseek-v4-flash")] {
        let settings = parse(invoke(&[
            "project",
            "engine",
            "enable",
            "--model",
            model,
            "--provider",
            provider,
            "--protocol",
            "messages",
            "--pricing",
            rates.to_str().unwrap(),
        ]));
        assert_eq!(settings["model"]["model"], model);
        assert_eq!(settings["pricing"]["currency"], "CNY");
        assert_eq!(
            parse(invoke(&["project", "engine", "billing"]))["currencies"],
            json!([])
        );
    }
    fs::write(repo.join("unknown"), "not mapped").unwrap();
    let stale = invoke(&["project", "gate"]);
    assert_eq!(stale.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&stale.stdout).unwrap()["passed"],
        false
    );
    let rechecked = parse(invoke(&["project", "verify", "--pending", "--json"]));
    assert_eq!(rechecked["checks"][0]["last"]["source"], "resume");
    assert_eq!(invoke(&["project", "gate"]).status.code(), Some(1));
}

#[cfg(target_os = "macos")]
#[test]
fn base_keeps_committed_changes_in_verification_review_and_gate() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q", "--template="]);
    fs::write(repo.join("old"), "content").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "base"]);
    let base = git(&["rev-parse", "HEAD"]);
    git(&["mv", "old", "entry"]);
    git(&["commit", "-qm", "move"]);
    let spec = dir.path().join("rules");
    fs::write(&spec,json!({"version":1,"objective":"Check entry","behaviors":[{"id":"main","paths":["entry"],"requirement":"wired","decision":"must exist","argv":["/bin/test","-s","entry"]}]}).to_string()).unwrap();
    let run = |args: &[&str], code: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .current_dir(&repo)
            .env("JIGUANG_DATA_DIR", dir.path().join("data"))
            .arg("project")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null)
    };
    run(&["register", spec.to_str().unwrap()], 0);
    let checked = run(&["verify", "changed", "--base", "HEAD~1", "--json"], 0);
    assert_eq!(checked["base"], base);
    assert_eq!(checked["changed_paths"], json!(["entry", "old"]));
    assert_eq!(checked["checks"][0]["state"], "passed");
    assert_eq!(run(&["gate"], 0)["passed"], true);
    let gate = run(&["gate", "--base", &base], 1);
    assert_eq!(gate["unmapped"], 1);
    assert_eq!(gate["base"], base);
    assert_eq!(
        run(&["review", "--base", &base], 0)["unmapped"],
        json!(["old"])
    );
    fs::write(repo.join("staged"), "s").unwrap();
    git(&["add", "staged"]);
    fs::write(repo.join("untracked"), "u").unwrap();
    let impact = run(&["impact", "--base", &base], 0);
    assert_eq!(impact["unmapped"], json!(["old", "staged", "untracked"]));
    run(&["gate", "--base", "does-not-exist"], 2);
    run(&["verify", "changed", "--base", "missing"], 2);
    run(&["impact", "--base", "HEAD", "entry"], 2);
}
