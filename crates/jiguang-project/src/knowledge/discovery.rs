//! This projection can propose relationships, never grant commands or proof.
mod coverage;
pub use coverage::{
    CoverageReport,
    mutation::{MutationReport, Strengthen, StrengthenReport},
};
mod delta;
mod rank;
mod review;
mod score;
use super::{Facts, Knowledge, Symbol, sha256, targets::Test};
use crate::{Project, err};
use jiguang_core::ports::{Snapshot, WorkControl};
use jiguang_platform::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub struct Discovery {
    authority: &'static str,
    base: Option<String>,
    snapshot: Snapshot,
    revision: Option<u64>,
    paths: Vec<PathSummary>,
    groups: Vec<Recommendation>,
    changed_tests: Vec<Check>,
    // A test may cover different code paths. Keep review choices separate,
    // but allow one batch preview of the exact command across these paths.
    by_check: BTreeMap<String, Vec<String>>,
    previous_failures: BTreeMap<String, i64>,
    warnings: Vec<String>,
    omitted: usize,
    #[serde(skip)]
    root: String,
}
#[derive(Debug, Serialize)]
struct PathSummary {
    path: String,
    role: &'static str,
    symbols: Vec<String>,
    registered: BTreeMap<String, &'static str>,
    references: Vec<String>,
    suggestions: Vec<String>,
    gap: Option<&'static str>,
}
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Check {
    name: String,
    file: String,
    line: usize,
    argv: Vec<String>,
    conditions: Vec<String>,
    assertions: usize,
    available: bool,
    digest: String,
    assertions_digest: String,
}
impl Check {
    fn new(t: &Test<'_>) -> Self {
        Self {
            name: t.name.clone(),
            file: t.file.into(),
            line: t.symbol.line,
            argv: t.argv(),
            conditions: t.conditions.clone(),
            assertions: t.symbol.signals.assertions.len(),
            available: !t.unavailable(),
            digest: t.symbol.digest.clone(),
            assertions_digest: sha256(t.symbol.signals.assertions.join("").as_bytes()),
        }
    }
}

#[derive(Debug, Serialize)]
struct Recommendation {
    id: String,
    behavior: String,
    path: String,
    symbol: String,
    line: usize,
    end_line: usize,
    evidence: Vec<String>,
    strength: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<coverage::Link>,
    check: Check,
    decision: String,
    registered: Vec<String>,
    risk: &'static str,
    #[serde(skip)]
    score: usize,
    #[serde(skip)]
    anchor: String,
    #[serde(skip)]
    previous_id: Option<String>,
}

impl Discovery {
    pub fn matches_report(&self, report: &crate::Report) -> bool {
        self.snapshot == report.snapshot && self.revision == Some(report.revision)
    }
    pub fn summary(&self) -> String {
        use std::fmt::Write;
        let mut text = format!(
            "Suggested checks for {} paths · {} without recommendations · {} other matches omitted.\n",
            self.paths.len(),
            self.paths.iter().filter(|p| p.gap.is_some()).count(),
            self.omitted
        );
        // A risky word in a test name should not crowd a concrete call or
        // route off the three-line summary. Preserve risk order within each tier.
        let mut active: Vec<_> = self
            .groups
            .iter()
            .filter(|g| matches!(g.decision.as_str(), "new" | "saved"))
            .collect();
        active.sort_by_key(|g| match g.strength {
            "observed" => 0,
            "historical" => 1,
            "linked" => 2,
            _ => 3,
        });
        let mut presented = BTreeSet::new();
        for group in active
            .into_iter()
            .filter(|g| presented.insert(&g.check.argv))
            .take(3)
        {
            let _ = writeln!(
                text,
                "  {} · {}#{} → {} [{} · {}]",
                group.id,
                group.path,
                group.symbol,
                group.check.name,
                group.strength,
                group.decision
            );
            if group.runtime.as_ref().is_some_and(coverage::Link::survived) {
                text.push_str("    Mutation survived. Review test inputs and assertions.\n");
            }
        }
        for warning in self.warnings.iter().take(3) {
            let _ = writeln!(text, "  Review: {warning}");
        }
        text.push_str("Inspect evidence and gaps with jiguang project discover.\n");
        text
    }
}

impl Knowledge {
    /// Recheck input identity after consulting the old tree and private preferences.
    pub async fn discover(
        &self,
        ws: &Workspace,
        base: Option<&str>,
        path: Option<&str>,
        blind: bool,
        work: &WorkControl,
    ) -> Result<Discovery, String> {
        let (base, mut paths) = ws.changes_since(base, work)?;
        let base = base.or_else(|| self.snapshot.head.clone());
        let focus = path.filter(|p| !paths.iter().any(|f| f == p)).is_some();
        if let Some(path) = path {
            crate::catalog::validate_path(path)?;
            if focus && !self.paths.contains(path) {
                return Err("No such indexed or changed path.".into());
            }
            paths = vec![path.into()];
        }
        let project = Project::registered(ws)?;
        let mut result = Discovery {
            authority: "advisory",
            base,
            snapshot: self.snapshot.clone(),
            revision: project.as_ref().map(Project::revision),
            root: sha256(ws.root.as_os_str().as_encoded_bytes()),
            paths: vec![],
            groups: vec![],
            changed_tests: vec![],
            by_check: BTreeMap::new(),
            previous_failures: BTreeMap::new(),
            warnings: self.errors.clone(),
            omitted: 0,
        };
        if let Some(p) = &project {
            for (id, attempts) in p.store.latest()? {
                if let Some(failed) = attempts.iter().rev().find(|a| {
                    a.revision == p.revision
                        && a.receipt
                            .as_ref()
                            .is_some_and(|r| r.state == crate::State::Failed)
                }) {
                    result.previous_failures.insert(id, failed.sequence);
                }
            }
        }
        let decisions = review::decisions(ws)?;
        let empty = paths.is_empty();
        if empty {
            paths = self.entry_paths(&decisions);
            result.warnings.push("Clean tree: showing entry points and saved associations. Supply --base to compare commits.".into());
        }
        let mut analysis =
            rank::Analysis::new(self, &decisions, project.as_ref(), &mut result.warnings);
        for path in paths {
            work.check()?;
            let delta = delta::Delta::read(self, ws, &path, &mut result, empty || focus, work)?;
            analysis.recommend(&path, delta, blind, &mut result);
        }
        analysis.finish(&mut result);
        drop(project);
        if self.snapshot != ws.snapshot(work).await?
            || Project::registered(ws)?.as_ref().map(Project::revision) != result.revision
        {
            return Err("Project changed during discovery. Refresh first.".into());
        }
        Ok(result)
    }

    fn entry_paths(&self, decisions: &[review::Decision]) -> Vec<String> {
        let mut paths: BTreeSet<_> = decisions.iter().map(|d| d.path.clone()).collect();
        paths.extend(
            self.files
                .iter()
                .filter(|(p, f)| {
                    p.ends_with("/lib.rs") || p.ends_with("/main.rs") || !f.routes.is_empty()
                })
                .map(|(p, _)| p.clone()),
        );
        paths.into_iter().collect()
    }
}
