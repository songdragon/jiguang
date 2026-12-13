use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use jiguang_core::event::{Envelope, Event, EventStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct TaskSummary {
    pub id: String,
    pub goal: String,
    pub revision: u64,
    pub updated_at_ms: u64,
}

pub struct SqliteStore(Connection, Option<super::billing::Price>);

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let connection = Connection::open(path).map_err(db_error)?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(db_error)?;
        connection
            .execute_batch(include_str!("../../migrations/001_events.sql"))
            .map_err(db_error)?;
        connection
            .execute_batch(super::billing::SCHEMA)
            .map_err(db_error)?;
        Ok(Self(connection, None))
    }

    pub fn set_pricing(&mut self, price: Option<super::billing::Price>) -> Result<(), String> {
        if let Some(p) = &price {
            p.validate()?;
        }
        self.1 = price;
        Ok(())
    }

    pub fn billing(&self) -> Result<serde_json::Value, String> {
        super::billing::summary(&self.0)
    }

    pub fn reconcile_charge(&mut self, task: &str, seq: u64, nanos: u64) -> Result<(), String> {
        super::billing::reconcile(&self.0, task, seq, nanos)
    }

    pub fn latest_task(&self) -> Result<String, String> {
        self.0
            .query_row(
                "SELECT id FROM tasks ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?
            .ok_or_else(|| "This workspace has no tasks.".into())
    }

    pub fn recent_tasks(
        &self,
        limit: u32,
        query: Option<&str>,
    ) -> Result<Vec<TaskSummary>, String> {
        let mut stmt = self
            .0
            .prepare(
                "SELECT tasks.id, json_extract(definition.envelope, '$.task.goal'),
                        json_extract(definition.envelope, '$.task.revision'), tasks.updated_at
                 FROM tasks
                 LEFT JOIN events AS definition ON definition.task_id = tasks.id
                     AND definition.seq = (
                         SELECT seq FROM events INDEXED BY task_definition_events
                         WHERE task_id = tasks.id
                           AND json_extract(envelope, '$.kind') IN ('task_created', 'task_revised')
                         ORDER BY seq DESC LIMIT 1
                     )
                 WHERE ?2 IS NULL OR instr(json_extract(definition.envelope, '$.task.goal'), ?2) > 0
                 ORDER BY tasks.updated_at DESC, tasks.rowid DESC LIMIT ?1",
            )
            .map_err(db_error)?;
        stmt.query_map(params![limit, query], |row| {
            Ok(TaskSummary {
                id: row.get(0)?,
                goal: row.get(1)?,
                revision: row.get(2)?,
                updated_at_ms: row.get(3)?,
            })
        })
        .map_err(db_error)?
        .collect::<Result<_, _>>()
        .map_err(db_error)
    }
}

/// Drafts must never displace "latest task" or become resumable coding tasks.
/// Only the price holds and receipts share the persistent workbench database.
impl SqliteStore {
    pub fn draft(self) -> impl EventStore {
        DraftStore {
            billing: self,
            events: Vec::new(),
        }
    }
}

struct DraftStore {
    billing: SqliteStore,
    events: Vec<Envelope>,
}

impl EventStore for DraftStore {
    fn requires_usage_receipt(&self) -> bool {
        self.billing.requires_usage_receipt()
    }

    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        if expected_version != self.events.len() as u64
            || self.events.first().is_some_and(|e| e.task_id != task_id)
        {
            return Err("Draft version conflict.".into());
        }
        let item = Envelope {
            schema_version: 1,
            task_id: task_id.into(),
            seq: expected_version + 1,
            at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            run_id: run_id.map(str::to_owned),
            event: event.clone(),
        };
        if let Some(price) = &self.billing.1 {
            let tx = self
                .billing
                .0
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_error)?;
            super::billing::observe(&tx, price, &item)?;
            tx.commit().map_err(db_error)?;
        }
        self.events.push(item.clone());
        Ok(item)
    }

    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.task_id == task_id && e.seq > after)
            .cloned()
            .collect())
    }
}

impl EventStore for SqliteStore {
    fn requires_usage_receipt(&self) -> bool {
        self.1.is_some()
    }

    fn request_denied(&self, reason: &str) -> bool {
        self.1.is_some() && reason.starts_with("Billing hold:")
    }

    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        self.append_batch(
            task_id,
            expected_version,
            run_id,
            std::slice::from_ref(event),
        )?
        .pop()
        .ok_or_else(|| "Task storage did not append the event.".into())
    }

    fn append_batch(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        events: &[Event],
    ) -> Result<Vec<Envelope>, String> {
        let Some(first) = events.first() else {
            return Ok(Vec::new());
        };
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let version: Option<u64> = tx
            .query_row(
                "SELECT version FROM tasks WHERE id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if version.unwrap_or(0) != expected_version
            || version.is_none() != matches!(first, Event::TaskCreated { .. })
            || events
                .iter()
                .skip(1)
                .any(|event| matches!(event, Event::TaskCreated { .. }))
        {
            return Err(format!(
                "Event version conflict for task {task_id} at version {expected_version}."
            ));
        }
        let at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut envelopes = Vec::with_capacity(events.len());
        for (offset, event) in events.iter().enumerate() {
            let envelope = Envelope {
                schema_version: 1,
                task_id: task_id.into(),
                seq: expected_version + offset as u64 + 1,
                at_ms,
                run_id: run_id.map(str::to_owned),
                event: event.clone(),
            };
            if let Some(price) = &self.1 {
                super::billing::observe(&tx, price, &envelope)?;
            }
            tx.execute(
                "INSERT INTO tasks (id, version, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET version=excluded.version, updated_at=excluded.updated_at",
                params![task_id, envelope.seq, at_ms],
            ).map_err(db_error)?;
            tx.execute(
                "INSERT INTO events (task_id, seq, envelope) VALUES (?1, ?2, ?3)",
                params![
                    task_id,
                    envelope.seq,
                    serde_json::to_string(&envelope).map_err(db_error)?
                ],
            )
            .map_err(db_error)?;
            envelopes.push(envelope);
        }
        tx.commit().map_err(db_error)?;
        Ok(envelopes)
    }

    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String> {
        let mut query = self
            .0
            .prepare("SELECT envelope FROM events WHERE task_id = ?1 AND seq > ?2 ORDER BY seq")
            .map_err(db_error)?;
        let rows = query
            .query_map(params![task_id, after], |row| row.get::<_, String>(0))
            .map_err(db_error)?;
        rows.map(|row| serde_json::from_str(&row.map_err(db_error)?).map_err(db_error))
            .collect()
    }
}

fn db_error(error: impl std::fmt::Display) -> String {
    format!("Task storage: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiguang_core::{event::Ledger, task::Task};

    #[test]
    fn a_draft_cannot_be_resumed_as_a_coding_task_or_cross_task_ids() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("tasks.sqlite3");
        let mut store = SqliteStore::open(&db).unwrap().draft();
        let task = Task {
            id: "proposal".into(),
            goal: "Propose".into(),
            revision: 1,
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        Ledger::create(&mut store, task, None).unwrap();
        let created = store.read("proposal", 0).unwrap().remove(0);
        assert!(store.append("other", 1, None, &created.event).is_err());
        assert!(store.append("proposal", 0, None, &created.event).is_err());
        assert!(store.read("other", 0).unwrap().is_empty());
        assert!(SqliteStore::open(&db).unwrap().latest_task().is_err());
    }

    #[test]
    fn a_failure_on_the_second_insert_rolls_back_the_entire_batch() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let task = Task {
            id: "atomic".into(),
            revision: 1,
            goal: "Check atomic persistence".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        Ledger::create(&mut store, task.clone(), None).unwrap();
        store
            .0
            .execute_batch(
                "CREATE TRIGGER reject_third BEFORE INSERT ON events WHEN NEW.seq = 3
             BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END;",
            )
            .unwrap();
        let events = [
            Event::TaskRevised {
                task: Task {
                    revision: 2,
                    ..task.clone()
                },
                documents: None,
            },
            Event::TaskRevised {
                task: Task {
                    revision: 3,
                    ..task.clone()
                },
                documents: None,
            },
        ];
        assert!(store.append_batch(&task.id, 1, None, &events).is_err());
        assert_eq!(store.read(&task.id, 0).unwrap().len(), 1);
        store.0.execute_batch("DROP TRIGGER reject_third").unwrap();
        let appended = store.append_batch(&task.id, 1, None, &events).unwrap();
        assert_eq!((appended[0].seq, appended[1].seq), (2, 3));
        assert_eq!(
            Ledger::replay(store.read(&task.id, 0).unwrap())
                .unwrap()
                .task
                .revision,
            3
        );
    }
}
