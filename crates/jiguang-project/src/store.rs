//! One database per canonical worktree. Keep definitions, attempts and bindings
//! separate from agent transcripts. An interrupted attempt supersedes prior green.
use crate::{Catalog, Receipt};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

pub(crate) struct Store(Connection);

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempt {
    pub sequence: i64,
    pub time: i64,
    pub revision: u64,
    pub behavior: String,
    pub source: String,
    pub fingerprint: String,
    pub receipt: Option<Receipt>,
}

fn read_attempt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Attempt> {
    let value: Option<String> = row.get(6)?;
    let receipt = value
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?;
    Ok(Attempt {
        sequence: row.get(0)?,
        time: row.get(1)?,
        revision: row.get(2)?,
        behavior: row.get(3)?,
        source: row.get(4)?,
        fingerprint: row.get(5)?,
        receipt,
    })
}

impl Store {
    pub(crate) fn open(state: &Path) -> Result<Self, String> {
        let db = Connection::open(state.join("engineering.sqlite3")).map_err(err)?;
        db.execute_batch("
          CREATE TABLE IF NOT EXISTS catalog(
            revision INTEGER PRIMARY KEY, digest TEXT NOT NULL, data TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS attempts(
            id INTEGER PRIMARY KEY, created INTEGER NOT NULL DEFAULT (unixepoch()),
            revision INTEGER NOT NULL, behavior TEXT NOT NULL, source TEXT NOT NULL,
            fingerprint TEXT NOT NULL, receipt TEXT);
          CREATE INDEX IF NOT EXISTS attempts_by_behavior ON attempts(behavior,id);
          CREATE TABLE IF NOT EXISTS tasks(task TEXT PRIMARY KEY, revision INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS edit_blocks(
            task TEXT PRIMARY KEY, revision INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS language_policy(
            revision INTEGER PRIMARY KEY, version TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS verify_policy(revision INTEGER PRIMARY KEY);
          CREATE TABLE IF NOT EXISTS engine_policy(slot INTEGER PRIMARY KEY CHECK(slot=1), revision INTEGER NOT NULL, settings TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS native(slot INTEGER PRIMARY KEY CHECK(slot=1), turn TEXT NOT NULL);
        ").map_err(err)?;
        Ok(Self(db))
    }

    pub(crate) fn register(&mut self, catalog: &Catalog, auto: bool) -> Result<u64, String> {
        let data = serde_json::to_string(catalog).map_err(err)?;
        let digest = jiguang_platform::storage::artifacts::sha256(data.as_bytes());
        let tx = self.0.transaction().map_err(err)?;
        tx.execute("INSERT INTO catalog(digest,data)
            SELECT ?1,?2 WHERE ?1 IS NOT (SELECT digest FROM catalog ORDER BY revision DESC LIMIT 1)",
            params![digest,data]).map_err(err)?;
        let revision = tx
            .query_row("SELECT max(revision) FROM catalog", [], |r| {
                r.get::<_, u64>(0)
            })
            .map_err(err)?;
        // Existing catalogs have no row. Only a new registration (including
        // registering the same catalog again) adopts the current grammar.
        tx.execute(
            "INSERT OR REPLACE INTO language_policy(revision,version) VALUES(?1,?2)",
            params![revision, crate::LANGUAGE_POLICY],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM verify_policy", []).map_err(err)?;
        if auto {
            tx.execute("INSERT INTO verify_policy VALUES(?)", [revision])
                .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(revision)
    }

    // Separate from verifier receipts: a manual recheck must not erase a
    // refused edit. Only the owning task may report its correction.
    pub(crate) fn record_edit_state(
        &self,
        rev: u64,
        task: &str,
        unresolved: bool,
    ) -> Result<(), String> {
        let sql = if unresolved {
            "INSERT OR REPLACE INTO edit_blocks(task,revision) VALUES(?1,?2)"
        } else {
            "DELETE FROM edit_blocks WHERE task=?1 AND revision=?2"
        };
        self.0.execute(sql, params![task, rev]).map_err(err)?;
        Ok(())
    }

    pub(crate) fn blocked_edits(&self, rev: u64) -> Result<Vec<String>, String> {
        self.0
            .prepare("SELECT task FROM edit_blocks WHERE revision=? ORDER BY task")
            .map_err(err)?
            .query_map([rev], |row| row.get(0))
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)
    }

    pub(crate) fn language_enabled(&self, rev: u64) -> Result<bool, String> {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM language_policy WHERE revision=?1 AND version=?2)",
                params![rev, crate::LANGUAGE_POLICY],
                |r| r.get(0),
            )
            .map_err(err)
    }

    pub(crate) fn auto(&self, rev: u64) -> Result<bool, String> {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM verify_policy WHERE revision=?)",
                [rev],
                |r| r.get(0),
            )
            .map_err(err)
    }

    pub(crate) fn set_engine(
        &self,
        rev: u64,
        settings: Option<&crate::EngineProfile>,
    ) -> Result<(), String> {
        match settings {
            Some(s) => self.0.execute(
                "INSERT OR REPLACE INTO engine_policy VALUES(1,?,?)",
                params![rev, serde_json::to_string(s).map_err(err)?],
            ),
            None => self.0.execute("DELETE FROM engine_policy", []),
        }
        .map_err(err)?;
        Ok(())
    }

    pub(crate) fn engine(&self, rev: u64) -> Result<Option<crate::EngineProfile>, String> {
        let json: Option<String> = self
            .0
            .query_row(
                "SELECT settings FROM engine_policy WHERE revision=?",
                [rev],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        json.map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()
    }

    pub(crate) fn revision(&self) -> Result<u64, String> {
        self.0
            .query_row("SELECT coalesce(max(revision),0) FROM catalog", [], |r| {
                r.get(0)
            })
            .map_err(err)
    }

    pub(crate) fn definition(&self, rev: u64) -> Result<Catalog, String> {
        let data: String = self
            .0
            .query_row("SELECT data FROM catalog WHERE revision=?", [rev], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)?
            .ok_or("No such project revision. Run jiguang project register <file> first.")?;
        serde_json::from_str(&data).map_err(err)
    }

    pub(crate) fn start(
        &self,
        revision: u64,
        id: &str,
        source: &str,
        snapshot: &str,
    ) -> Result<i64, String> {
        self.0
            .execute(
                "INSERT INTO attempts(revision,behavior,source,fingerprint)
            VALUES (?,?,?,?)",
                params![revision, id, source, snapshot],
            )
            .map_err(err)?;
        Ok(self.0.last_insert_rowid())
    }

    pub(crate) fn finish(&self, id: i64, receipt: &Receipt) -> Result<(), String> {
        let n = self
            .0
            .execute(
                "UPDATE attempts SET receipt=? WHERE id=? AND receipt IS NULL",
                params![serde_json::to_string(receipt).map_err(err)?, id],
            )
            .map_err(err)?;
        if n != 1 {
            return Err("Unknown or already settled verification".into());
        }
        Ok(())
    }

    pub(crate) fn latest(&self) -> Result<BTreeMap<String, Vec<Attempt>>, String> {
        let mut query = self
            .0
            .prepare(
                "WITH ranked AS (SELECT id, row_number() OVER
                 (PARTITION BY behavior ORDER BY id DESC) AS position FROM attempts)
                 SELECT id,created,revision,behavior,source,fingerprint,receipt
                 FROM attempts WHERE id IN (SELECT id FROM ranked WHERE position <= 2)
                 ORDER BY id ASC",
            )
            .map_err(err)?;
        let mut grouped = BTreeMap::<String, Vec<Attempt>>::new();
        for row in query.query_map([], read_attempt).map_err(err)? {
            let attempt = row.map_err(err)?;
            grouped
                .entry(attempt.behavior.clone())
                .or_default()
                .push(attempt);
        }
        Ok(grouped)
    }

    pub(crate) fn history(&self, id: Option<&str>, limit: u32) -> Result<Vec<Attempt>, String> {
        let mut query = self
            .0
            .prepare(
                "SELECT id,created,revision,behavior,source,fingerprint,receipt
            FROM attempts WHERE ?1 IS NULL OR behavior=?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(err)?;
        query
            .query_map(params![id, limit], read_attempt)
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)
    }

    pub(crate) fn bind(&self, task: &str, rev: u64) -> Result<(), String> {
        self.0
            .execute("INSERT INTO tasks VALUES(?,?)", params![task, rev])
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn bound(&self, task: &str) -> Result<Option<u64>, String> {
        self.0
            .query_row("SELECT revision FROM tasks WHERE task=?", [task], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)
    }

    pub(crate) fn pending(&self) -> Result<Option<String>, String> {
        self.0
            .query_row("SELECT turn FROM native WHERE slot=1", [], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    pub(crate) fn begin_native(&self, turn: &str) -> Result<(), String> {
        self.0
            .execute("INSERT INTO native VALUES(1,?)", [turn])
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn release(&self, turn: &str) -> Result<(), String> {
        let n = self
            .0
            .execute("DELETE FROM native WHERE turn=?", [turn])
            .map_err(err)?;
        if n != 1 {
            return Err("No pending project turn with this exact id".into());
        }
        Ok(())
    }
}

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    format!("Project record: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;

    #[test]
    fn only_an_explicit_registration_can_enable_the_current_policy() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let catalog = Catalog {
            version: 1,
            objective: "test".into(),
            behaviors: vec![],
        };
        let rev = store.register(&catalog, false).unwrap();
        assert!(store.language_enabled(rev).unwrap());
        store.0.execute("DELETE FROM language_policy", []).unwrap();
        assert!(!store.language_enabled(rev).unwrap());
        assert_eq!(store.register(&catalog, false).unwrap(), rev);
        assert!(store.language_enabled(rev).unwrap());
        store
            .0
            .execute("UPDATE language_policy SET version='previous'", [])
            .unwrap();
        assert!(!store.language_enabled(rev).unwrap());
    }

    #[test]
    fn interrupted_verification_supersedes_green_and_cannot_settle_twice() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = store.start(1, "entry", "native", "same-tree").unwrap();
        let pass = Receipt {
            state: State::Passed,
            detail: "ok".into(),
            proof: None,
            artifacts: vec![],
        };
        store.finish(id, &pass).unwrap();
        assert!(store.finish(id, &pass).is_err());
        let next = store.start(1, "entry", "local", "same-tree").unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        let rows = store.latest().unwrap();
        assert_eq!(rows["entry"][1].sequence, next);
        assert_eq!(rows["entry"][1].receipt, None);
        assert_eq!(rows["entry"][0].receipt.as_ref(), Some(&pass));
    }
}
