use std::{collections::BTreeSet, path::Path};

use serde_json::{Value, json};

use crate::{
    ports::{FileChange, ToolCall, ToolExchange, ToolStatus, VerificationEvidence},
    task::AcceptanceCriterion,
};

use super::{Context, SourceWindow, source_view};

const MAX_ASSERTION_BYTES: usize = 512;
const MAX_REPLACEMENT_BYTES: usize = 640;
const SOURCE_LINES: usize = 96;

pub(crate) struct FailedRepair<'a> {
    before: &'a VerificationEvidence,
    after: &'a VerificationEvidence,
    prior_assertion: &'a str,
    current_assertion: &'a str,
    change: &'a FileChange,
    old: &'a str,
    new: &'a str,
    prior_history: &'a [ToolExchange],
}

impl Context<'_> {
    pub(crate) fn failed_repair(&self) -> Option<FailedRepair<'_>> {
        let index = self
            .history
            .iter()
            .rposition(ToolExchange::may_change_workspace)?;
        let (edit, following) = self.history.get(index..)?.split_first()?;
        let change = edit.confirmed_single_file_edit()?;
        if !self.task.names_path(Path::new(&change.path)) {
            return None;
        }
        let (old, new) = single_replacement(&edit.intent.call, &change.path)?;
        let prior_history = &self.history[..index];
        let prior_attempts = prior_history
            .iter()
            .rev()
            .take_while(|entry| !entry.may_change_workspace());
        self.task
            .acceptance_criteria
            .iter()
            .filter(|check| self.missing_criteria.contains(&check.id))
            .find_map(|check| {
                let (after, current_assertion) =
                    failed_assertion(following.iter().rev(), check, self.task.revision)?;
                let (before, prior_assertion) =
                    failed_assertion(prior_attempts.clone(), check, self.task.revision)?;
                (&after.before == self.workspace
                    && before.before != after.before
                    && before.before.head == after.before.head)
                    .then_some(FailedRepair {
                        before,
                        after,
                        current_assertion,
                        prior_assertion,
                        change,
                        old,
                        new,
                        prior_history,
                    })
            })
    }
}

impl FailedRepair<'_> {
    pub(super) fn criterion_id(&self) -> &str {
        &self.after.criterion_id
    }

    pub(super) fn unchanged(&self) -> bool {
        self.before.exit_code == self.after.exit_code
            && self.prior_assertion == self.current_assertion
    }

    pub(super) fn evidence(&self) -> Value {
        json!({
            "criterion_id": self.after.criterion_id,
            "assertion_unchanged": self.unchanged(),
            "before_edit": {"snapshot": self.before.before.fingerprint, "diagnostic": self.prior_assertion},
            "after_edit": {"snapshot": self.after.before.fingerprint, "diagnostic": self.current_assertion},
            "untrusted_replacement_excerpt": {
                "path": self.change.path,
                "old": source_view::complete_prefix(self.old, MAX_REPLACEMENT_BYTES),
                "new": source_view::complete_prefix(self.new, MAX_REPLACEMENT_BYTES),
            },
        })
    }

    pub(super) fn compact_projection(&self, facts: &mut Value) {
        if let Some(facts) = facts.as_object_mut() {
            facts.remove("historical_baseline_failures");
        }
        let checks = facts["failed_registered_checks"].as_array_mut();
        for check in checks
            .into_iter()
            .flatten()
            .filter(|check| check["criterion_id"] == self.after.criterion_id)
        {
            if let Some((observed, _)) = check["untrusted_diagnostic"]
                .as_str()
                .and_then(|log| log.split_once("\nstderr:\n"))
            {
                // Preserve stdout and artifact references. The exact assertion is in repair_progress.
                check["untrusted_diagnostic"] = json!(source_view::complete_prefix(observed, 768));
            }
        }
    }

    pub(super) fn source_window(&self) -> Option<SourceWindow> {
        let digest = self.change.before.as_deref()?;
        let anchor = replacement_anchor(self.prior_history, &self.change.path, digest, self.old)?;
        // A previous read gives a location hint. Only a fresh read establishes editable source.
        let start = anchor.saturating_sub(44).max(1);
        Some(SourceWindow {
            path: self.change.path.clone(),
            start,
            end: start.saturating_add(SOURCE_LINES - 1),
        })
    }
}

fn single_replacement<'a>(call: &'a ToolCall, path: &str) -> Option<(&'a str, &'a str)> {
    match call {
        ToolCall::EditFile {
            path: edited,
            edits,
            ..
        } if edited == path => match edits.as_slice() {
            [edit] => Some((&edit.old, &edit.new)),
            _ => None,
        },
        ToolCall::ApplyPatch { edits } => match edits.as_slice() {
            [edit] if edit.path == path => Some((&edit.old, &edit.new)),
            _ => None,
        },
        _ => None,
    }
}

fn failed_assertion<'a>(
    mut recent: impl Iterator<Item = &'a ToolExchange>,
    check: &AcceptanceCriterion,
    revision: u64,
) -> Option<(&'a VerificationEvidence, &'a str)> {
    let entry = recent.find(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
    })?;
    let proof = entry.failed_verification(check, revision)?;
    let assertion = entry.result.output.lines().last()?.trim();
    (assertion.starts_with("AssertionError: ") && assertion.len() <= MAX_ASSERTION_BYTES)
        .then_some((proof, assertion))
}

fn replacement_anchor(
    history: &[ToolExchange],
    path: &str,
    digest: &str,
    old: &str,
) -> Option<usize> {
    let first = old.lines().next()?;
    let lines: BTreeSet<_> = history
        .iter()
        .filter_map(source_view::observed_read)
        .filter(|(seen, revision, _)| *seen == path && *revision == digest)
        .flat_map(|(_, _, source)| source.lines())
        .filter_map(|row| {
            let (number, text) = row.split_once(" | ")?;
            (text == first)
                .then(|| number.parse::<usize>().ok())
                .flatten()
        })
        .collect();
    (lines.len() == 1).then(|| lines.first().copied()).flatten()
}
