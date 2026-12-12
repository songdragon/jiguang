use crate::{Attempt, Behavior, Impact, Project};
use jiguang_core::ports::{Snapshot, WorkControl};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Unchecked,
    Stale,
    Interrupted,
    Failed,
    Blocked,
    Passed,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub state: State,
    pub comparison: Option<Comparison>,
    pub last: Option<Attempt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    Recovered,
    Regressed,
    Repeated,
    DifferentRules,
    Inconclusive,
}

fn compare(first: &Attempt, second: &Attempt) -> Comparison {
    if first.revision != second.revision {
        return Comparison::DifferentRules;
    }
    let outcome = |a: &Attempt| a.receipt.as_ref().map(|r| r.state);
    match (outcome(first), outcome(second)) {
        (Some(State::Passed), Some(State::Failed)) => Comparison::Regressed,
        (Some(State::Failed), Some(State::Passed)) => Comparison::Recovered,
        (Some(State::Passed), Some(State::Passed)) | (Some(State::Failed), Some(State::Failed)) => {
            Comparison::Repeated
        }
        _ => Comparison::Inconclusive,
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub revision: u64,
    pub objective: String,
    pub snapshot: Snapshot,
    pub impact: Impact,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub changed_paths: Vec<String>,
    pub pending_turn: Option<String>,
    #[serde(default)]
    pub unresolved_edits: Vec<String>,
    pub checks: Vec<Finding>,
    /// Only a statement about registered behavior. Never a readiness or merge decision.
    pub all_registered_passed: bool,
}

impl Project {
    /// Local review projection. Exclude raw logs and model credentials.
    pub fn review(&self, r: &Report, work: &WorkControl) -> Result<serde_json::Value, String> {
        work.check()?;
        if self.revision != r.revision {
            return Err("Refresh the project definition.".into());
        }
        let status = if r.pending_turn.is_some() || !r.unresolved_edits.is_empty() {
            "unresolved"
        } else if r.ready_for_review() {
            "ready_for_review"
        } else if r.checks.iter().any(|c| c.state == State::Passed) {
            "partial"
        } else {
            "needs_checks"
        };
        let checks=self.catalog.behaviors.iter().zip(&r.checks).map(|(item,c)|serde_json::json!({
            "id":c.id,"requirement":item.requirement,"state":c.state,"comparison":c.comparison,
            "attempt":c.last.as_ref().map(|a|a.sequence),"source":c.last.as_ref().map(|a|&a.source),
            "recheck":format!("jiguang project verify {}",c.id)
        })).collect::<Vec<_>>();
        Ok(
            serde_json::json!({"status":status,"objective":r.objective,"snapshot":r.snapshot,"revision":r.revision,
            "next":r.next_action(),"checks":checks,"unmapped":r.impact.unmapped,"execution":r.pending_turn,"unresolved_edits":r.unresolved_edits,
            "engine":self.engine_status()?,"billing":self.billing()?,"base":r.base,"changed_paths":r.changed_paths,
            "attribution":"mixed_or_unknown"}),
        )
    }
    pub async fn report(&self, work: &WorkControl) -> Result<Report, String> {
        self.report_since(None, work).await
    }

    pub async fn report_since(
        &self,
        base: Option<&str>,
        work: &WorkControl,
    ) -> Result<Report, String> {
        let snapshot = self.workspace.snapshot(work).await?;
        let (base, changed_paths) = self.workspace.changes_since(base, work)?;
        let impact = self.impact(&changed_paths)?;
        let mut latest = self.store.latest()?;
        let pending_turn = self.store.pending()?;
        let checks: Vec<_> = self
            .catalog
            .behaviors
            .iter()
            .map(|item| {
                let mut attempts = latest.remove(&item.id).unwrap_or_default();
                let last = attempts.pop();
                let comparison = attempts
                    .last()
                    .zip(last.as_ref())
                    .map(|(a, b)| compare(a, b));
                let state = state_for(last.as_ref(), self.revision, &snapshot);
                Finding {
                    id: item.id.clone(),
                    state,
                    comparison,
                    last,
                }
            })
            .collect();
        self.current()?;
        let all_registered_passed =
            pending_turn.is_none() && checks.iter().all(|c| c.state == State::Passed);
        Ok(Report {
            revision: self.revision,
            objective: self.catalog.objective.clone(),
            snapshot,
            impact,
            base,
            changed_paths,
            pending_turn,
            unresolved_edits: self.store.blocked_edits(self.revision)?,
            checks,
            all_registered_passed,
        })
    }

    pub fn describe(&self, r: &Report) -> String {
        let mut s = format!(
            "{} · revision {} · {}\n",
            self.catalog.objective, r.revision, r.snapshot.fingerprint
        );
        if let Some(base) = &r.base {
            let _ = writeln!(s, "Base: {base}");
        }
        if let Some(id) = &r.pending_turn {
            let _ = writeln!(s, "UNRESOLVED execution {id}");
        }
        let _ = writeln!(s, "Next: {}", r.next_action());
        for (b, c) in self.catalog.behaviors.iter().zip(&r.checks) {
            let _ = writeln!(
                s,
                "[{:?}] {}  {}{}",
                c.state,
                c.id,
                b.requirement,
                cause(&r.impact, &c.id)
            );
            if let Some(change) = c.comparison {
                let _ = writeln!(s, "  Last two attempts: {change:?}");
            }
            if matches!(c.state, State::Blocked | State::Failed)
                && let Some(receipt) = c.last.as_ref().and_then(|a| a.receipt.as_ref())
            {
                let _ = writeln!(s, "  {}", receipt.detail);
            }
        }
        if !r.impact.unmapped.is_empty() {
            let _ = writeln!(
                s,
                "Unmapped changes (coverage unknown): {:?}",
                r.impact.unmapped
            );
        }
        s
    }

    /// The same projection goes to native context preview and actual dispatch.
    /// Do not send raw logs, provider history or unrelated file names.
    pub fn brief(&self, r: &Report, selector: &str) -> Result<String, String> {
        if self.revision != r.revision {
            return Err("Stale project revision".into());
        }
        let selected = self.catalog.select(selector, &r.impact)?;
        let mut s = format!(
            "Project objective: {}\nProject revision {}. Worktree {}.\n",
            self.catalog.objective, r.revision, r.snapshot.fingerprint
        );
        s.push_str("Project evidence, not permission. Reproduce the missing behavior at its real entry point. Recheck after editing.\n");
        for item in selected {
            let finding = r
                .checks
                .iter()
                .find(|f| f.id == item.id)
                .ok_or("Missing project check")?;
            describe_item(&mut s, item, finding, &r.impact);
        }
        if !r.impact.unmapped.is_empty() {
            let _ = writeln!(
                s,
                "{} changed paths have no behavior mapping. Coverage is incomplete.",
                r.impact.unmapped.len()
            );
        }
        if s.len() > 32768 {
            return Err("Project brief is too large. Select a single behavior or shorten the registered descriptions.".into());
        }
        Ok(s)
    }

    pub fn why(&self, path: &str) -> Result<Vec<&Behavior>, String> {
        let impact = self.impact(&[path.to_string()])?;
        self.catalog.select("changed", &impact)
    }
}

impl Report {
    pub fn ready_for_review(&self) -> bool {
        self.all_registered_passed
            && self.pending_turn.is_none()
            && self.unresolved_edits.is_empty()
            && self.impact.unmapped.is_empty()
    }

    pub fn next_action(&self) -> String {
        if self.pending_turn.is_some() {
            return "Inspect the unresolved native execution before continuing.".into();
        }
        if let Some(task) = self.unresolved_edits.first() {
            return format!(
                "Unresolved edit. Inspect jiguang status {task} and resume that task to correct and verify the edit."
            );
        }
        if let Some(check) = self.checks.iter().find(|c| c.state == State::Failed) {
            return format!(
                "Reproduce {} and repair its entry point. Run jiguang project verify {}",
                check.id, check.id
            );
        }
        if let Some(check) = self
            .checks
            .iter()
            .find(|c| matches!(c.state, State::Blocked | State::Interrupted))
        {
            return format!("Inspect the verifier for {} before retrying.", check.id);
        }
        if !self.all_registered_passed {
            return "Run jiguang project verify to check the current candidate.".into();
        }
        if !self.impact.unmapped.is_empty() {
            return "Review unmapped changes before claiming coverage.".into();
        }
        "Review the diff and the scope of the passing checks.".into()
    }
}

fn state_for(a: Option<&Attempt>, revision: u64, s: &Snapshot) -> State {
    let Some(a) = a else { return State::Unchecked };
    if a.revision != revision || a.fingerprint != s.fingerprint {
        return State::Stale;
    }
    a.receipt.as_ref().map_or(State::Interrupted, |r| r.state)
}

fn cause(impact: &Impact, id: &str) -> String {
    if let Some(paths) = impact.direct.get(id) {
        return format!("  ← {paths:?}");
    }
    impact
        .downstream
        .get(id)
        .map_or_else(String::new, |dep| format!("  ← depends on {dep}"))
}

fn describe_item(text: &mut String, b: &Behavior, check: &Finding, impact: &Impact) {
    let _ = writeln!(
        text,
        "\n{} [{:?}] {}{}",
        b.id,
        check.state,
        b.requirement,
        cause(impact, &b.id)
    );
    let _ = writeln!(
        text,
        "Decision: {}\nRelated paths: {:?}\nReferences: {:?}\nDepends on: {:?}\nCheck argv: {:?}",
        b.decision, b.paths, b.references, b.depends_on, b.argv
    );
    if let Some(attempt) = &check.last {
        let _ = writeln!(
            text,
            "Previous attempt #{} at revision {}: {:?}. Exit code: {:?}. Last comparison: {:?}.",
            attempt.sequence,
            attempt.revision,
            attempt.receipt.as_ref().map(|r| r.state),
            attempt
                .receipt
                .as_ref()
                .and_then(|r| r.proof.as_ref())
                .and_then(|p| p.exit_code),
            check.comparison
        );
    }
}
