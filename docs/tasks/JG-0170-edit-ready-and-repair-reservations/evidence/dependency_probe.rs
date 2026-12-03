use std::{env, path::PathBuf};

use jiguang_core::{
    event::{Event, EventStore},
    task::Task,
};
use jiguang_platform::storage::sqlite::SqliteStore;
use serde_json::json;

fn main() {
    let path = PathBuf::from(env::args_os().nth(1).unwrap());
    let mut store = SqliteStore::open(&path).unwrap();
    for id in ["selected", "other"] {
        let task = Task {
            id: id.into(),
            revision: 1,
            goal: "Probe storage page eligibility.".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        store
            .append(
                id,
                0,
                None,
                &Event::TaskCreated {
                    task,
                    initial_run_settings: None,
                },
            )
            .unwrap();
        for (version, run) in ["first", "later", "later"].into_iter().enumerate() {
            let event: Event = serde_json::from_value(
                json!({"kind": "model_finished", "usage": null, "error": null}),
            )
            .unwrap();
            store
                .append(id, version as u64 + 1, Some(run), &event)
                .unwrap();
        }
    }

    let page = store
        .event_page("selected", 0, Some("later"), Some(1))
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!((page[0].task_id.as_str(), page[0].seq), ("selected", 3));
    let unbounded = store
        .event_page("selected", 3, Some("later"), None)
        .unwrap();
    assert_eq!(unbounded.iter().map(|row| row.seq).collect::<Vec<_>>(), [4]);
    assert!(
        store
            .event_page("selected", 0, Some("missing"), Some(1))
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .event_page("selected", u64::MAX, None, Some(1))
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.read("selected", 0).unwrap().len(), 4);
    println!(
        "{}",
        json!({"filtered_first_page": 3, "cursor_page": 4,
        "unknown_run_empty": true, "unsigned_cursor_empty": true,
        "legacy_read_count": 4})
    );
}
