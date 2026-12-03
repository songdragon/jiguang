use std::path::Path;

use crate::{
    event::Ledger,
    ports::{Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::AcceptanceCriterion,
};

use super::{
    Run,
    delivery::{DeliveryBudget, is_discovery},
    diagnostic_repair::current_failure,
};

pub(super) fn continue_baseline_discovery(ledger: &Ledger, run: &Run) -> bool {
    let Some(entry) = ledger.history.last() else {
        return false;
    };
    let ToolCall::Verify { criterion_id } = &entry.intent.call else {
        return false;
    };
    let Some(check) = ledger.task.criterion(criterion_id) else {
        return false;
    };
    check.after_write.is_none()
        && entry
            .failed_verification(check, run.task_revision)
            .is_some_and(|proof| proof.before == run.baseline)
        && ledger.pending_batch.as_ref().is_some_and(|batch| {
            batch.calls[batch.next..]
                .iter()
                .all(|planned| is_discovery(&planned.call))
        })
}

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
            | ProfileId::OpenAiResponsesV9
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

pub(super) fn after_first_source_edit(ledger: &Ledger, run: &Run) -> Option<ToolCall> {
    if !matches!(
        run.profile,
        ProfileId::DeepSeekFlashMessagesV18 | ProfileId::DeepSeekFlashMessagesV19
    ) || ledger.recovery_start.is_some()
        || run.budget.tools.saturating_sub(ledger.run_tools)
            <= ledger.task.acceptance_criteria.len() as u64 + 1
    {
        return None;
    }
    let compile = ledger
        .task
        .criterion("compile")
        .filter(|check| check.after_write.is_none())?;
    let history = ledger.revision_history();
    let first_edit = history.iter().position(|entry| {
        entry.confirmed_file_edits().iter().any(|change| {
            change.path.ends_with(".rs")
                && change.before.as_deref() != Some(change.after.as_str())
                && !ledger
                    .task
                    .acceptance_criteria
                    .iter()
                    .any(|check| check.after_write.as_deref() == Some(change.path.as_str()))
        })
    })?;
    let checked = history[first_edit + 1..].iter().any(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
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

pub(super) fn behavior_after_compile(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "behavior")
        || missing.iter().any(|id| id == "compile")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let behavior = ledger.task.criterion("behavior")?;
    ledger.task.criterion("compile")?;
    if behavior.after_write.is_some() {
        return None;
    }
    let history = ledger.revision_history();
    let last_edit = history
        .iter()
        .rposition(|entry| entry.confirmed_single_file_edit().is_some())?;
    let checked = history[last_edit + 1..].iter().any(|entry| {
        entry
            .result
            .verification_evidence
            .as_deref()
            .is_some_and(|proof| {
                proof.criterion_id == behavior.id
                    && proof.task_revision == run.task_revision
                    && proof.before == *workspace
                    && proof.after.as_ref() == Some(workspace)
            })
    });
    (!checked).then(|| ToolCall::Verify {
        criterion_id: behavior.id.clone(),
    })
}

pub(super) fn compile_after_failed_behavior(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "compile")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64
    {
        return None;
    }
    let compile = ledger
        .task
        .criterion("compile")
        .filter(|check| check.after_write.is_none())?;
    let (index, _) = current_failure(ledger, run, workspace, "behavior")?;
    let history = ledger.history.get(..index)?;
    let last_effect = history
        .iter()
        .rposition(ToolExchange::may_change_workspace)?;
    let change = history[last_effect].confirmed_single_file_edit()?;
    if !ledger.task.names_path(Path::new(&change.path)) {
        return None;
    }
    let attempted = ledger.history[last_effect + 1..].iter().any(|entry| {
        matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == compile.id)
            && entry.result.status != ToolStatus::Skipped
    });
    (!attempted).then(|| ToolCall::Verify {
        criterion_id: compile.id.clone(),
    })
}

pub(super) fn quality_after_test_failure(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    missing: &[String],
) -> Option<ToolCall> {
    if run.profile != ProfileId::DeepSeekFlashMessagesV19
        || ledger.recovery_start.is_some()
        || !missing.iter().any(|id| id == "quality")
        || run.budget.tools.saturating_sub(ledger.run_tools) <= missing.len() as u64 + 2
    {
        return None;
    }
    let quality = ledger
        .task
        .criterion("quality")
        .filter(|check| check.after_write.is_none())?;
    let has_executed_failure = ledger
        .task
        .acceptance_criteria
        .iter()
        .filter(|check| check.after_write.is_some())
        .filter_map(|check| current_failure(ledger, run, workspace, &check.id))
        .any(|(_, entry)| entry.result.output.contains("test result: FAILED."));
    if !has_executed_failure {
        return None;
    }
    let already_checked = ledger.revision_history().iter().rev()
        .take_while(|entry| !entry.may_change_workspace())
        .any(|entry| {
            matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == quality.id)
                && entry.result.status != ToolStatus::Skipped
        });
    (!already_checked).then(|| ToolCall::Verify {
        criterion_id: quality.id.clone(),
    })
}
