PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    version INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    task_id TEXT NOT NULL REFERENCES tasks(id),
    seq INTEGER NOT NULL,
    envelope TEXT NOT NULL,
    PRIMARY KEY (task_id, seq)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS tasks_updated_at ON tasks (updated_at);

CREATE INDEX IF NOT EXISTS task_definition_events
    ON events (task_id, seq DESC)
    WHERE json_extract(envelope, '$.kind') IN ('task_created', 'task_revised');
