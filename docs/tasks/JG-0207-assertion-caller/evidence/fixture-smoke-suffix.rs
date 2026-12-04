
#[test]
fn explicit_and_default_task_reads_agree() {
    let (root, task) = start_paging_fixture();
    let events = read_events(root.path(), Some(&task), &[]);
    let ids = started_run_ids(&events);
    assert_eq!(ids.len(), 2);
    assert_eq!(read_events(root.path(), None, &[]), events);
    assert_eq!(read_events(root.path(), None, &["--limit", "1"]), events[..1]);
    let second = read_events(root.path(), Some(&task), &["--run-id", ids[1]]);
    assert!(!second.is_empty());
    assert!(second.iter().all(|event| event["run_id"] == ids[1]));
}
