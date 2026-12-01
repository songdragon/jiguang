use jiguang_core::{
    completion,
    event::{EventStore, Ledger},
    ports::WorkControl,
};
use jiguang_platform::{storage::sqlite::SqliteStore, workspace::Workspace};

use crate::render;

pub(crate) async fn status(
    store: &SqliteStore,
    workspace: &Workspace,
    id: String,
    events: bool,
    after: u64,
    json: bool,
    work: &WorkControl,
) -> Result<(), String> {
    if events {
        for event in store.read(&id, after)? {
            println!(
                "{}",
                serde_json::to_string(&event).map_err(|error| error.to_string())?
            );
        }
        return Ok(());
    }
    let probe = workspace.lock()?;
    let active = probe.is_none();
    let ledger = Ledger::replay(store.read(&id, 0)?)?;
    let (missing, snapshot_error) = match workspace.snapshot(work).await {
        Ok(_) if ledger.pending.is_some() || ledger.pending_batch.is_some() => (
            Some(
                ledger
                    .task
                    .acceptance_criteria
                    .iter()
                    .map(|criterion| completion::MissingCheck {
                        criterion_id: criterion.id.clone(),
                        reason: completion::MissingReason::EvidenceUnavailable,
                    })
                    .collect(),
            ),
            None,
        ),
        Ok(snapshot) => (
            Some(completion::gaps(&ledger.task, &ledger.history, &snapshot)),
            None,
        ),
        Err(error) => (None, Some(error)),
    };
    render::status(
        &ledger,
        workspace,
        active,
        missing.as_deref(),
        snapshot_error.as_deref(),
        json,
    )
}

pub(crate) fn tasks(
    store: &SqliteStore,
    limit: u32,
    json: bool,
    query: Option<&str>,
) -> Result<(), String> {
    render::tasks(&store.recent_tasks(limit, query)?, json)
}
