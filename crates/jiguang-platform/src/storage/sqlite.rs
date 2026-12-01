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

pub struct SqliteStore(Connection);

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let connection = Connection::open(path).map_err(db_error)?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(db_error)?;
        connection
            .execute_batch(include_str!("../../migrations/001_events.sql"))
            .map_err(db_error)?;
        Ok(Self(connection))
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

    pub fn recent_tasks(&self, limit: u32) -> Result<Vec<TaskSummary>, String> {
        let mut query = self
            .0
            .prepare(
                "SELECT recent.id, json_extract(definition.envelope, '$.task.goal'),
                        json_extract(definition.envelope, '$.task.revision'), recent.updated_at
                 FROM (
                     SELECT id, updated_at, rowid AS insertion_order
                     FROM tasks ORDER BY updated_at DESC, rowid DESC LIMIT ?1
                 ) AS recent
                 LEFT JOIN events AS definition ON definition.task_id = recent.id
                     AND definition.seq = (
                         SELECT seq FROM events INDEXED BY task_definition_events
                         WHERE task_id = recent.id
                           AND json_extract(envelope, '$.kind') IN ('task_created', 'task_revised')
                         ORDER BY seq DESC LIMIT 1
                     )
                 ORDER BY recent.updated_at DESC, recent.insertion_order DESC",
            )
            .map_err(db_error)?;
        query
            .query_map([limit], |row| {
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

impl EventStore for SqliteStore {
    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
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
            || version.is_none() != matches!(event, Event::TaskCreated { .. })
        {
            return Err(format!(
                "Event version conflict for task {task_id} at version {expected_version}."
            ));
        }
        let envelope = Envelope {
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
        tx.execute(
            "INSERT INTO tasks (id, version, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET version=excluded.version, updated_at=excluded.updated_at",
            params![task_id, envelope.seq, envelope.at_ms],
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
        tx.commit().map_err(db_error)?;
        Ok(envelope)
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
