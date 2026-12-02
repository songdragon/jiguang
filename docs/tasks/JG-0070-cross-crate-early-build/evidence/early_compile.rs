// Evaluation only. Both experiment arms use this build.
use crate::{
    completion,
    event::Ledger,
    ports::{Snapshot, ToolCall},
};

use super::Run;

const COMPILE: [&str; 5] = ["cargo", "check", "--workspace", "--all-targets", "--locked"];

/// None waits for behavior. Some consumes the experimental opportunity.
pub(super) fn after_behavior(ledger: &Ledger, run: &Run, snapshot: &Snapshot) -> Option<bool> {
    let check = ledger.task.criterion("compile")?;
    if check.argv != COMPILE
        || ledger.task.criterion("behavior").is_none()
        || snapshot == &run.baseline
        || !ledger.history.iter().any(|entry| {
            entry.confirmed_single_file_edit().is_some_and(|change| {
                change.before.as_deref() != Some(change.after.as_str())
            })
        })
    {
        return None;
    }
    let gaps = completion::gaps(&ledger.task, &ledger.history, snapshot);
    if gaps.iter().any(|gap| gap.criterion_id == "behavior") {
        return None;
    }
    let compile_already_observed = ledger.history.iter().rev().any(|entry| {
        matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if criterion_id == "compile")
            && entry.result.verification_evidence.as_ref().is_some_and(|proof| {
                proof.task_revision == run.task_revision
                    && proof.criterion_id == "compile"
                    && proof.argv == check.argv
                    && &proof.before == snapshot
                    && proof.after.as_ref() == Some(snapshot)
                    && proof.exit_code.is_some()
            })
    });
    Some(!compile_already_observed)
}
