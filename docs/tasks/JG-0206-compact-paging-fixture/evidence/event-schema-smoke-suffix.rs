
#[test]
fn reads_the_observed_kinds_and_two_distinct_runs() {
    let (root, task) = start_paging_fixture();
    let events = read_events(root.path(), &task, &[]);
    let ids = started_run_ids(&events);
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert!(read_events(root.path(), &task, &["--run-id", ids[1]]).iter().all(|event| event["run_id"] == ids[1]));
    assert!(!read_events(root.path(), &task, &["--run-id", ids[1]]).is_empty());
}
