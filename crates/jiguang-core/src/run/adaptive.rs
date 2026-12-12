//! Builds the compact, evidence-based steering appended to the stable coding prompt.

use crate::{
    context::PresentedReads,
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolStatus},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TurnPhase {
    Locate,
    Edit,
    Wire,
    Verify,
    Repair,
    Solution,
    Closeout,
}

impl TurnPhase {
    pub(super) fn from_workspace(
        ledger: &Ledger,
        workspace: &Snapshot,
        missing: &[String],
        solution_pending: bool,
        verified_resume: bool,
    ) -> Self {
        if !verified_resume && missing.is_empty() && ledger.unresolved_edit() {
            return Self::Edit;
        }
        if verified_resume || missing.is_empty() && !solution_pending {
            return Self::Closeout;
        }
        if solution_pending {
            return Self::Solution;
        }
        if crate::completion::assessments(&ledger.task, &ledger.history, workspace).any(
            |(_, assessment)| assessment.current_attempt.is_some() && assessment.result.is_err(),
        ) {
            return Self::Repair;
        }
        if ledger
            .run
            .as_ref()
            .is_some_and(|run| &run.baseline != workspace)
            && ledger
                .revision_history()
                .iter()
                .any(|entry| !entry.confirmed_file_edits().is_empty())
        {
            return if unconnected_creation(ledger) {
                Self::Wire
            } else {
                Self::Verify
            };
        }
        if ledger
            .current_revision_source()
            .iter()
            .any(|entry| entry.file_version().is_some())
        {
            return Self::Edit;
        }
        Self::Locate
    }

    pub(super) fn combine(self, prior: &str) -> String {
        let guidance = match self {
            Self::Locate => {
                "Identify the behavior to deliver and a concrete check. Locate the narrowest relevant entry point and read its current source before editing."
            }
            Self::Edit => {
                "Use the source already observed to choose one behavioral change with a concrete check. When the task specifies dependent deliverables, start with the first unmet prerequisite. Read another range only if it can answer an unresolved question about this change."
            }
            Self::Wire => {
                "A new file was written. For a feature that extends existing behavior, connect it to the normal caller or entry point and verify that the behavior runs through that entry. For a standalone deliverable, use the check for that file."
            }
            Self::Verify => {
                "Check the current changed snapshot against the behavior this edit delivers. Continue any unmet task obligations after the check."
            }
            Self::Repair => {
                "Use the current check failure to refine the diagnosis. Inspect the failing call site only if needed. Make a focused repair and rerun that check on the new snapshot."
            }
            Self::Solution => return prior.to_owned(),
            Self::Closeout => {
                "Review the task obligations against the current snapshot and report the evidence and any gaps."
            }
        };
        if prior.is_empty() {
            guidance.into()
        } else {
            format!("{guidance}\n{prior}")
        }
    }
}

/// Detect a create-only change with no subsequent integration edit or accepted
/// behavior evidence. This guides the model and leaves the tool policy intact.
fn unconnected_creation(ledger: &Ledger) -> bool {
    let history = ledger.revision_history();
    let Some(index) = super::change_plan::last_edit(history) else {
        return false;
    };
    let batch_id = &history[index].intent.batch_id;
    let batch = history[..=index].iter().rev().take_while(|entry| {
        batch_id.is_some() && &entry.intent.batch_id == batch_id
            || std::ptr::eq(*entry, &history[index])
    });
    batch.flat_map(|entry| entry.confirmed_file_edits())
        .all(|change| change.before.is_none())
        && !history[index + 1..].iter().any(|entry| {
            entry.result.status == ToolStatus::Ok
                && matches!(&entry.intent.call, ToolCall::Verify { criterion_id }
                    if ledger.task.criterion(criterion_id).is_some_and(crate::task::AcceptanceCriterion::is_behavior))
        })
}

/// Rows already read at the same SHA are restored visibility. They do not
/// establish new facts, even if the next model request omitted them.
pub(super) fn archived_reads(ledger: &Ledger) -> PresentedReads {
    let mut observed = PresentedReads::default();
    for entry in ledger
        .current_revision_source()
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
        .filter(|entry| {
            entry.result.status == ToolStatus::Ok
                && matches!(entry.intent.call, ToolCall::ReadFile { .. })
        })
    {
        observed.record_observation(entry);
    }
    observed
}
