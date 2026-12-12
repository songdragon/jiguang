//! Model-free checks and agent checks use the same assessment in jiguang-core.
use crate::{NativeTurn, Project, Report, State, store::Store};
use jiguang_core::{
    completion::{self, MissingReason},
    event::Ledger,
    ports::{
        Artifact, Effect, Snapshot, ToolCall, ToolExchange, ToolIntent, VerificationEvidence,
        WorkControl,
    },
    task::Task,
};
use jiguang_platform::{
    storage::artifacts::ArtifactStore,
    tools::{IsolatedReadScope, WorkspaceTools},
    workspace::Workspace,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Receipt {
    pub state: State,
    pub detail: String,
    pub proof: Option<Box<VerificationEvidence>>,
    pub artifacts: Vec<Artifact>,
}

impl Project {
    pub fn task(
        &self,
        r: &Report,
        selector: &str,
        id: String,
        goal: String,
    ) -> Result<Task, String> {
        let brief = self.brief(r, selector)?;
        let acceptance_criteria = self
            .catalog
            .select(selector, &r.impact)?
            .iter()
            .map(|b| b.check())
            .collect();
        Ok(Task {
            id,
            revision: 1,
            goal,
            constraints: vec![brief],
            acceptance_criteria,
            allowed_commands: vec![],
        })
    }

    pub fn bind_task(&self, task: &str) -> Result<(), String> {
        self.current()?;
        self.store.bind(task, self.revision)
    }

    pub fn selected(&self, r: &Report, selector: &str) -> Result<Vec<String>, String> {
        Ok(self
            .catalog
            .select(selector, &r.impact)?
            .iter()
            .map(|b| b.id.clone())
            .collect())
    }

    /// Always execute the selected checks when the user explicitly asks to verify.
    pub async fn verify(
        &self,
        selector: &str,
        expected: &Snapshot,
        work: &WorkControl,
    ) -> Result<Report, String> {
        self.verify_since(selector, expected, None, false, work)
            .await
    }

    /// Only the live dispatch owner may run checks under its existing worktree lock.
    pub async fn verify_turn(
        &self,
        owner: &NativeTurn,
        ids: &[String],
        work: &WorkControl,
    ) -> Result<Report, String> {
        let before = self.report(work).await?;
        if before.pending_turn.as_deref() != Some(&owner.turn) || !self.auto_verify()? {
            return Err("No active verification grant for this project turn.".into());
        }
        self.check_ids(ids, &before, &owner.turn, work).await
    }

    /// Resume an explicit local check after interruption, reusing only exact current passes.
    pub async fn verify_pending(
        &self,
        selector: &str,
        expected: &Snapshot,
        work: &WorkControl,
    ) -> Result<Report, String> {
        self.verify_since(selector, expected, None, true, work)
            .await
    }

    /// Recompute impact under the lock. CLI passes the pinned commit from the preview.
    pub async fn verify_since(
        &self,
        selector: &str,
        expected: &Snapshot,
        base: Option<&str>,
        pending: bool,
        work: &WorkControl,
    ) -> Result<Report, String> {
        let _guard = self.acquire()?;
        let before = self.report_since(base, work).await?;
        if &before.snapshot != expected {
            return Err("Worktree changed before verification.".into());
        }
        let mut ids = self.selected(&before, selector)?;
        if !pending {
            return self.check_ids(&ids, &before, "local", work).await;
        }
        ids.retain(|id| {
            !before
                .checks
                .iter()
                .any(|c| c.id == *id && c.state == State::Passed)
        });
        if ids.is_empty() {
            return Ok(before);
        }
        self.check_ids(&ids, &before, "resume", work).await
    }

    async fn check_ids(
        &self,
        ids: &[String],
        before: &Report,
        source: &str,
        work: &WorkControl,
    ) -> Result<Report, String> {
        let acceptance_criteria = self
            .catalog
            .behaviors
            .iter()
            .filter(|b| ids.contains(&b.id))
            .map(|b| b.check())
            .collect::<Vec<_>>();
        if acceptance_criteria.is_empty() || acceptance_criteria.len() != ids.len() {
            return Err("Invalid project check selection".into());
        }
        let task = Task {
            id: "project".into(),
            revision: self.revision,
            goal: self.catalog.objective.clone(),
            constraints: vec![],
            acceptance_criteria,
            allowed_commands: vec![],
        };
        let artifacts = ArtifactStore::open(self.workspace.state.join("project-artifacts"))?;
        let tools = WorkspaceTools {
            workspace: &self.workspace,
            artifacts: &artifacts,
            task: &task,
            grants: &[],
        };
        for item in &task.acceptance_criteria {
            work.check()?;
            self.verify_one(&tools, &before.snapshot, &item.id, source, work)
                .await?;
        }
        let after = self.report_since(before.base.as_deref(), work).await?;
        if before.snapshot != after.snapshot {
            return Err("Worktree changed while verifying. Recheck the new candidate.".into());
        }
        Ok(after)
    }

    async fn verify_one(
        &self,
        tools: &WorkspaceTools<'_>,
        snapshot: &Snapshot,
        id: &str,
        source: &str,
        work: &WorkControl,
    ) -> Result<(), String> {
        let seq = self
            .store
            .start(self.revision, id, source, &snapshot.fingerprint)?;
        let scope = IsolatedReadScope {
            private_roots: &[],
            readable_roots: &[],
        };
        let seconds = self
            .catalog
            .behaviors
            .iter()
            .find(|b| b.id == id)
            .ok_or("Unknown check")?
            .timeout_seconds;
        let mut child = work.clone();
        child.cancel = work.cancel.child_token();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds.into());
        let deadline = work.deadline.map_or(deadline, |end| end.min(deadline));
        child.deadline = Some(deadline);
        let verify = tools.verify_isolated(id, snapshot, &scope, &child);
        tokio::pin!(verify);
        let result = tokio::select! {
            result=&mut verify=>result,
            _=tokio::time::sleep_until(deadline)=>{
                // Let the runner reap its process group before releasing the writer lock.
                child.cancel.cancel();
                let _=verify.await;
                jiguang_core::ports::ToolResult::new(jiguang_core::ports::ToolStatus::Uncertain,"Verification timed out. Inspect the test environment before retrying.")
            }
        };
        let exchange = ToolExchange {
            intent: ToolIntent {
                execution_id: format!("project-{seq}"),
                batch_id: None,
                call: ToolCall::Verify {
                    criterion_id: id.into(),
                },
                effect: Effect::Command,
                replay: None,
            },
            result,
        };
        let receipt = assess(
            tools.task,
            std::slice::from_ref(&exchange),
            snapshot,
            id,
            &exchange,
        );
        self.store.finish(seq, &receipt)
    }

    /// Only publish evidence from the current invocation. A resume must not re-issue
    /// a previous green receipt after a more recent, independent failure.
    pub async fn capture_run(
        workspace: &Workspace,
        ledger: &Ledger,
        start: usize,
        work: &WorkControl,
    ) -> Result<(), String> {
        if !workspace.state.join("engineering.sqlite3").exists() {
            return Ok(());
        }
        let store = Store::open(&workspace.state)?;
        let Some(revision) = store.bound(&ledger.task.id)? else {
            return Ok(());
        };
        if store.revision()? != revision || ledger.task.revision != 1 {
            return Ok(());
        }
        store.record_edit_state(revision, &ledger.task.id, ledger.unresolved_edit())?;
        if work.cancel.is_cancelled() {
            return Ok(());
        }
        let project = Self::open(workspace)?;
        let snapshot = workspace.snapshot(work).await?;
        for item in &project.catalog.behaviors {
            if ledger.task.criterion(&item.id) != Some(&item.check()) {
                continue;
            }
            let current = ledger
                .history
                .get(start..)
                .ok_or("Invalid project history cursor")?;
            if let Some(x)=current.iter().rev().find(|x|matches!(&x.intent.call,ToolCall::Verify{criterion_id} if criterion_id==&item.id)){
                let receipt=assess(&ledger.task,&ledger.history,&snapshot,&item.id,x);
                let seq=store.start(revision,&item.id,&ledger.task.id,&snapshot.fingerprint)?;
                store.finish(seq,&receipt)?;
            }
        }
        Ok(())
    }
}

fn assess(
    task: &Task,
    history: &[ToolExchange],
    snapshot: &Snapshot,
    id: &str,
    x: &ToolExchange,
) -> Receipt {
    let gap = completion::gaps(task, history, snapshot)
        .into_iter()
        .find(|g| g.criterion_id == id);
    let state = match gap.map(|g| g.reason) {
        None if x.result.verification_evidence.is_some() => State::Passed,
        Some(MissingReason::Failed) if failed_behavior(x) => State::Failed,
        Some(MissingReason::WorkspaceChanged) => State::Stale,
        _ => State::Blocked,
    };
    Receipt {
        state,
        detail: x.result.output.chars().take(2048).collect(),
        proof: x.result.verification_evidence.clone(),
        artifacts: x.result.artifacts.clone(),
    }
}

fn failed_behavior(x: &ToolExchange) -> bool {
    let Some(proof) = x.result.verification_evidence.as_deref() else {
        return false;
    };
    if proof.no_tests_executed || proof.exit_code.is_none() {
        return false;
    }
    // On macOS sandbox-exec reports execvp failures as EX_OSERR (71).
    // Neither a launcher error nor an empty test selection refutes a behavior.
    !(proof.exit_code == Some(71) && x.result.output.contains("sandbox-exec: execvp()"))
}
