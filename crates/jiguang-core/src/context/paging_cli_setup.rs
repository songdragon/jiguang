use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn launch(root: &Path, args: &[&str]) -> String {
    let repo = root.join("repo");
    let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .current_dir(&repo)
        .args(args)
        .arg("--workspace")
        .arg(&repo)
        .arg("--data-dir")
        .arg(root.join("state"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn start_paging_fixture() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q", "--template="])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let script = root.path().join("fake.json");
    let turns = json!([
        {"action": "tool", "call": {"tool": "verify", "criterion_id": "behavior"}},
        {"action": "finish", "message": "Checked the fixture."}
    ]);
    fs::write(&script, turns.to_string()).unwrap();
    let script = script.to_str().unwrap();
    let acceptance = json!({
        "id": "behavior",
        "requirement": "Set up the fixture",
        "argv": ["true"]
    })
    .to_string();

    launch(
        root.path(),
        &[
            "run",
            "Collect events",
            "--fake-script",
            script,
            "--accept",
            &acceptance,
        ],
    );
    let status: Value = serde_json::from_str(&launch(root.path(), &["status", "--json"])).unwrap();
    let task_id = status["task"]["id"].as_str().unwrap().to_owned();
    fs::write(repo.join("note.txt"), "changed before resume\n").unwrap();
    launch(root.path(), &["resume", &task_id, "--fake-script", script]);
    (root, task_id)
}

fn read_events(root: &Path, task_id: Option<&str>, options: &[&str]) -> Vec<Value> {
    let mut args = vec!["status"];
    args.extend(task_id);
    args.push("--events");
    args.extend_from_slice(options);
    launch(root, &args)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn started_run_ids(events: &[Value]) -> Vec<&str> {
    let mut run_ids = Vec::new();
    for event in events {
        if event["kind"] == "run_started" {
            let id = event["run_id"].as_str().unwrap();
            if !run_ids.contains(&id) {
                run_ids.push(id);
            }
        }
    }
    run_ids
}
