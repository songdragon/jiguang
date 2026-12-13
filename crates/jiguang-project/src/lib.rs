//! Project state outlives both the native provider session and the built-in agent.
//! Reading state never launches a model or executes a registered check.
mod catalog;
mod engine;
pub use engine::{Engine, EngineJob, EngineProfile};
mod knowledge;
pub use knowledge::{
    CoverageReport, Discovery, Knowledge, MutationReport, Strengthen, StrengthenReport,
};
mod report;
mod store;
mod verify;

pub use catalog::{Behavior, Catalog, Impact};
use jiguang_core::ports::WorkControl;
use jiguang_platform::workspace::{Workspace, WorktreeGuard};
pub use report::{Comparison, Finding, Report, State};
use std::path::Path;
pub use store::Attempt;
use store::{Store, err};
pub use verify::Receipt;

/// Bump when the set of authorized interpretations or their semantics change.
pub const LANGUAGE_POLICY: &str = "bounded-contracts-v1";

pub struct Project {
    workspace: Workspace,
    store: Store,
    revision: u64,
    catalog: Catalog,
}

fn lock(workspace: &Workspace) -> Result<WorktreeGuard, String> {
    workspace
        .lock()?
        .ok_or("Another execution owns this worktree.".into())
}

/// Explicit import copies a reviewed definition into private state. Editing a
/// repository file cannot silently replace a registered command.
pub fn register(
    workspace: &Workspace,
    file: &Path,
    verify_after_work: bool,
) -> Result<u64, String> {
    let _guard = lock(workspace)?;
    let bytes = std::fs::read(file).map_err(err)?;
    if bytes.len() > 1024 * 1024 {
        return Err("Project definition exceeds 1 MiB".into());
    }
    let catalog: Catalog = serde_json::from_slice(&bytes).map_err(err)?;
    catalog.validate()?;
    let mut store = Store::open(&workspace.state)?;
    ensure_idle(&store)?;
    store.register(&catalog, verify_after_work)
}

fn ensure_idle(store: &Store) -> Result<(), String> {
    if let Some(turn) = store.pending()? {
        return Err(format!(
            "Project execution {turn} is unresolved. Inspect the provider and files before reconciling this exact turn."
        ));
    }
    Ok(())
}

/// Called with the workspace lock held, including on ordinary agent runs.
pub fn check_pending(workspace: &Workspace) -> Result<(), String> {
    if !workspace
        .state
        .join("engineering.sqlite3")
        .try_exists()
        .map_err(err)?
    {
        return Ok(());
    }
    ensure_idle(&Store::open(&workspace.state)?)
}

impl Project {
    pub fn open(workspace: &Workspace) -> Result<Self, String> {
        if !workspace
            .state
            .join("engineering.sqlite3")
            .try_exists()
            .map_err(err)?
        {
            return Err(
                "Project not registered. Run jiguang project register <file> first.".into(),
            );
        }
        let store = Store::open(&workspace.state)?;
        let revision = store.revision()?;
        let catalog = store.definition(revision)?;
        catalog.validate()?;
        Ok(Self {
            workspace: workspace.clone(),
            store,
            revision,
            catalog,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Prevent a concurrent managed dispatch from racing a CI decision.
    pub async fn gate_report(&self, work: &WorkControl) -> Result<Report, String> {
        self.gate_since(None, work).await
    }

    pub async fn gate_since(
        &self,
        base: Option<&str>,
        work: &WorkControl,
    ) -> Result<Report, String> {
        let _guard = lock(&self.workspace)?;
        let report = self.report_since(base, work).await?;
        if self.workspace.snapshot(work).await? != report.snapshot {
            return Err("Snapshot changed during CI gate.".into());
        }
        Ok(report)
    }
    pub fn auto_verify(&self) -> Result<bool, String> {
        self.store.auto(self.revision)
    }

    pub fn definition(&self, revision: u64) -> Result<Catalog, String> {
        self.store.definition(revision)
    }

    pub fn impact(&self, paths: &[String]) -> Result<Impact, String> {
        for path in paths {
            catalog::validate_path(path)?;
        }
        Ok(self.catalog.impact(paths))
    }

    pub fn history(&self, id: Option<&str>, limit: u32) -> Result<Vec<Attempt>, String> {
        self.store.history(id, limit)
    }

    fn current(&self) -> Result<(), String> {
        if self.revision != self.store.revision()? {
            return Err("Project definition changed. Refresh the project.".into());
        }
        Ok(())
    }

    fn acquire(&self) -> Result<WorktreeGuard, String> {
        let file = lock(&self.workspace)?;
        self.current()?;
        ensure_idle(&self.store)?;
        Ok(file)
    }

    pub fn reconcile(&self, turn: &str) -> Result<(), String> {
        let _guard = lock(&self.workspace)?;
        self.store.release(turn)
    }

    /// A provider crash leaves the durable marker behind even when the OS releases the lock.
    pub async fn begin_native(
        &self,
        turn: &str,
        expected: &str,
        work: &WorkControl,
    ) -> Result<NativeTurn, String> {
        let guard = self.acquire()?;
        if self.workspace.snapshot(work).await?.fingerprint != expected {
            return Err("Worktree changed during project dispatch. Refresh before sending.".into());
        }
        let store = Store::open(&self.workspace.state)?;
        store.begin_native(turn)?;
        Ok(NativeTurn {
            _guard: guard,
            store,
            turn: turn.into(),
        })
    }
}

/// Drop alone never acknowledges successful termination.
pub struct NativeTurn {
    _guard: WorktreeGuard,
    store: Store,
    turn: String,
}

impl NativeTurn {
    pub fn confirm(self) -> Result<(), String> {
        self.store.release(&self.turn)
    }
}
