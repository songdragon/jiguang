use std::path::Path;

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::AcceptanceCriterion,
};

use super::{Run, delivery::DeliveryBudget};

pub(super) fn near_delivery_budget(run: &Run, remaining_tokens: u64) -> bool {
    let output = run.budget.output_tokens;
    matches!(
        run.profile,
        ProfileId::OpenAiResponsesV3
            | ProfileId::OpenAiResponsesV4
            | ProfileId::OpenAiResponsesV5
            | ProfileId::OpenAiResponsesV6
            | ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
    ) && remaining_tokens <= output.saturating_mul(2).saturating_add(output / 2)
}

pub(super) fn delivery_recheck(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
    delivery: Option<&DeliveryBudget<'_>>,
) -> Option<ToolCall> {
    if workspace == &run.baseline
        || ledger.recovery_start.is_some()
        || missing.len() != ledger.task.acceptance_criteria.len()
        || !delivery.is_some_and(DeliveryBudget::can_recheck_before_write)
    {
        return None;
    }
    let history = ledger.run_history();
    let mut checks = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_none() && can_recheck(check, history, run));
    let single = checks.next()?;
    checks.next().is_none().then(|| ToolCall::Verify {
        criterion_id: single.id.clone(),
    })
}

fn can_recheck(check: &AcceptanceCriterion, history: &[ToolExchange], run: &Run) -> bool {
    let Some((index, entry)) = history.iter().enumerate().rfind(|(_, entry)| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
    }) else {
        return false;
    };
    let Some(proof) = entry.failed_verification(check, run.task_revision) else {
        return false;
    };
    proof.before == run.baseline
        && history[index + 1..]
            .iter()
            .flat_map(ToolExchange::confirmed_file_edits)
            .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
}

pub(super) fn next_check(ledger: &Ledger, tool_limit: u64) -> Option<ToolCall> {
    // Leave a slot for the model to act on the diagnostic.
    if tool_limit.saturating_sub(ledger.run_tools) <= 1 {
        return None;
    }
    let history = ledger.revision_history();
    ledger.task.acceptance_criteria.iter().find_map(|check| {
        let path = Path::new(check.after_write.as_deref()?);
        (wrote_path(history, path)
            && !history.iter().any(|entry| {
                entry.result.status != ToolStatus::Skipped
                    && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == check.id)
            }))
        .then(|| ToolCall::Verify {
            criterion_id: check.id.clone(),
        })
    })
}

pub(super) fn wrote_path(history: &[ToolExchange], path: &Path) -> bool {
    history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .any(|change| {
            Path::new(&change.path) == path
                && change.before.as_deref() != Some(change.after.as_str())
        })
}
