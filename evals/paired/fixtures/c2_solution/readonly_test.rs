#[test]
fn budget_json_does_not_initialize_missing_state() {
    let project = tempfile::tempdir().unwrap();
    let state_parent = tempfile::tempdir().unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(project.path())
            .status()
            .unwrap()
            .success()
    );
    let data_dir = state_parent.path().join("no-task-state");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace")
        .arg(project.path())
        .arg("--data-dir")
        .arg(&data_dir)
        .args(["status", "--budget-json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!data_dir.exists(), "budget query created task state");
    assert!(!project.path().join(".git/jiguang.lock").exists());
}
