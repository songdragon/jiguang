
#[test]
fn creates_two_runs_for_one_task() {
    let (root, task) = start_paging_fixture();
    let output = launch(root.path(), &["status", &task, "--events"]);
    let ids: std::collections::BTreeSet<_> = output.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["kind"] == "run_started")
        .map(|event| event["run_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2);
}
