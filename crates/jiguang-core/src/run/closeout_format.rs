use crate::{
    completion::{self, MissingReason},
    event::{Envelope, Event, EventStore, Ledger},
    ports::{Snapshot, ToolCall, ToolExchange, ToolExecutor, ToolStatus, WorkControl},
    profile::ProfileId,
};

use super::{
    Run, RunControl, RunLoop, RunOutcome, diagnostic_repair, execute_batch, model_budget_stop,
    queue_runtime_tool, solution,
};

pub(super) fn verify_after_batch(
    ledger: &Ledger,
    run: &Run,
    before_batch: usize,
    verify_focused_edit: bool,
) -> bool {
    let wrote_files = ledger.history[before_batch..]
        .iter()
        .any(|entry| !entry.confirmed_file_edits().is_empty());
    wrote_files
        && (verify_focused_edit
            || (authorized_formatter(ledger, run).is_some()
                && model_budget_stop(
                    &run.budget,
                    ledger.run_attempts,
                    run.budget.remaining(ledger),
                )
                .is_some()))
}

pub(super) async fn verify_edit(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
) -> Result<Option<(RunOutcome, String)>, String> {
    if run.profile.uses_solution() {
        let snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
        };
        if solution::defers_automatic_closeout(ledger, &snapshot) {
            return Ok(None);
        }
    }
    let mut checks = registered_checks(ledger);
    let regression_gate = prioritize_regression(ledger, run, &mut checks);
    let command = authorized_formatter(ledger, run);
    let available = run.budget.tools.saturating_sub(ledger.run_tools);
    let checks_per_pass = checks.len() as u64;
    let single_pass = checks_per_pass.saturating_add(1)..=checks_per_pass.saturating_mul(2);
    let mut next_formatter = command
        .as_ref()
        .filter(|_| single_pass.contains(&available))
        .map(|(_, argv)| argv);
    if let Some((position, argv)) =
        early_format_check(&checks, command.as_ref(), regression_gate, available)
    {
        queue_runtime_tool(
            ledger,
            store,
            checks[position].clone(),
            &mut control.on_event,
        )?;
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
        {
            return Ok(Some(outcome));
        }
        match format_check_result(ledger, run, &checks[position]) {
            Some(ToolStatus::Error) => next_formatter = Some(argv),
            Some(ToolStatus::Ok) => {
                checks.remove(position);
            }
            _ => {}
        }
    }
    let format_first = next_formatter.is_some();
    let mut attempted = false;
    let mut formatted = false;
    loop {
        if let Some(argv) = next_formatter.take() {
            queue_runtime_tool(
                ledger,
                store,
                ToolCall::RunCommand { argv: argv.clone() },
                &mut control.on_event,
            )?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(Some(outcome));
            }
            attempted = true;
            formatted = ledger
                .history
                .last()
                .is_some_and(|entry| entry.result.status == ToolStatus::Ok);
            if !formatted && !format_first {
                return Ok(None);
            }
        }
        // Independent batches ensure one failing check cannot skip the other checks.
        for (index, check) in checks.iter().enumerate() {
            queue_runtime_tool(ledger, store, check.clone(), &mut control.on_event)?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(Some(outcome));
            }
            if regression_stops_checks(ledger, index, regression_gate) {
                return Ok(None);
            }
        }
        let Some((criterion, argv)) = &command else {
            return Ok(None);
        };
        let snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
        };
        if !run.review_before_completion
            && (!run.profile.uses_solution()
                || !solution::delivery_pending(ledger, &snapshot, run.profile))
            && let Some(outcome) =
                verified_closeout(ledger, store, &snapshot, formatted, &mut control.on_event)?
        {
            return Ok(Some(outcome));
        }
        if attempted
            || run.budget.tools.saturating_sub(ledger.run_tools) <= checks_per_pass
            || !only_format_failed(ledger, run, &snapshot, criterion)
        {
            return Ok(None);
        }
        next_formatter = Some(argv);
    }
}

fn early_format_check<'a>(
    checks: &[ToolCall],
    formatter: Option<&'a (String, Vec<String>)>,
    regression_gate: bool,
    available: u64,
) -> Option<(usize, &'a Vec<String>)> {
    let (criterion, argv) = formatter?;
    // With only one pass affordable, the existing path already formats first.
    if !regression_gate || available <= 2 * checks.len() as u64 {
        return None;
    }
    let position = checks.iter().skip(1).position(
        |check| matches!(check, ToolCall::Verify { criterion_id } if criterion_id == criterion),
    )?;
    Some((position + 1, argv))
}

fn format_check_result(ledger: &Ledger, run: &Run, call: &ToolCall) -> Option<ToolStatus> {
    let ToolCall::Verify { criterion_id } = call else {
        return None;
    };
    let result = ledger.history.last()?;
    let criterion = ledger.task.criterion(criterion_id)?;
    if result
        .failed_verification(criterion, run.task_revision)
        .is_some()
    {
        return Some(ToolStatus::Error);
    }
    let proof = result.result.verification_evidence.as_deref()?;
    (result.result.status == ToolStatus::Ok
        && !completion::gaps(&ledger.task, &ledger.history, &proof.before)
            .iter()
            .any(|gap| gap.criterion_id == *criterion_id))
    .then_some(ToolStatus::Ok)
}

fn regression_stops_checks(ledger: &Ledger, index: usize, regression_gate: bool) -> bool {
    index == 0
        && regression_gate
        && ledger
            .history
            .last()
            .is_none_or(|entry| entry.result.status != ToolStatus::Ok)
}

fn prioritize_regression(ledger: &Ledger, run: &Run, checks: &mut [ToolCall]) -> bool {
    let Some(edit) = ledger
        .history
        .last()
        .and_then(ToolExchange::confirmed_single_file_edit)
    else {
        return false;
    };
    if !matches!(
        run.profile,
        ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9
            | ProfileId::DeepSeekFlashMessagesV19
    ) {
        return false;
    }
    let mut regressions = ledger
        .task
        .acceptance_criteria
        .iter()
        .enumerate()
        .filter(|(_, criterion)| criterion.after_write.as_deref() == Some(&edit.path));
    let Some((index, _)) = regressions.next() else {
        return false;
    };
    if regressions.next().is_some() {
        return false;
    }
    checks[..=index].rotate_right(1);
    true
}

fn only_format_failed(ledger: &Ledger, run: &Run, snapshot: &Snapshot, criterion: &str) -> bool {
    let gaps = completion::gaps(&ledger.task, &ledger.history, snapshot);
    matches!(gaps.as_slice(), [gap] if gap.criterion_id == criterion && gap.reason == MissingReason::Failed)
        && diagnostic_repair::current_failure(ledger, run, snapshot, criterion).is_some()
}

fn registered_checks(ledger: &Ledger) -> Vec<ToolCall> {
    ledger
        .task
        .acceptance_criteria
        .iter()
        .map(|criterion| ToolCall::Verify {
            criterion_id: criterion.id.clone(),
        })
        .collect()
}

pub(super) async fn resume(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
) -> Result<Option<(RunOutcome, String)>, String> {
    let snapshot = match tools.snapshot(work).await {
        Ok(snapshot) => snapshot,
        Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
    };
    let available = run.budget.tools.saturating_sub(ledger.run_tools);
    let Some(commands) = resumed_formatters(ledger, run, &snapshot, available) else {
        return Ok(None);
    };
    for action in commands.into_iter().chain(registered_checks(ledger)) {
        let formatting = matches!(action, ToolCall::RunCommand { .. });
        queue_runtime_tool(ledger, store, action, &mut control.on_event)?;
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
        {
            return Ok(Some(outcome));
        }
        if formatting
            && !ledger
                .history
                .last()
                .is_some_and(|entry| entry.result.status == ToolStatus::Ok)
        {
            return Ok(None);
        }
    }
    if run.review_before_completion {
        return Ok(None);
    }
    match tools.snapshot(work).await {
        Ok(snapshot)
            if run.profile.uses_solution()
                && solution::delivery_pending(ledger, &snapshot, run.profile) =>
        {
            Ok(None)
        }
        Ok(snapshot) => verified_closeout(ledger, store, &snapshot, true, &mut control.on_event),
        Err(error) => Ok(Some((RunOutcome::Blocked, error))),
    }
}

pub(super) fn can_resume(ledger: &Ledger, run: &Run) -> bool {
    resumed_formatters(ledger, run, &run.baseline, run.budget.tools).is_some()
}

fn resumed_formatters(
    ledger: &Ledger,
    run: &Run,
    snapshot: &Snapshot,
    available: u64,
) -> Option<Vec<ToolCall>> {
    if run.resumed_from.is_none()
        || ledger.pending.is_some()
        || ledger.recovery_start.is_some()
        || ledger.pending_batch.is_some()
        || (run.profile.uses_solution() && solution::defers_automatic_closeout(ledger, snapshot))
    {
        return None;
    }
    let criterion = run.format_on_closeout.as_deref()?;
    if !only_format_failed(ledger, run, snapshot, criterion) {
        return None;
    }
    let (index, failure) = diagnostic_repair::current_failure(ledger, run, snapshot, criterion)?;
    let argv = &failure.result.verification_evidence.as_ref()?.argv;
    let formatters = match authorized_formatter(ledger, run) {
        Some((_, formatter))
            if matches!(argv.as_slice(), [program, check, args @ ..]
                if program == "rustfmt" && check == "--check" && args == &formatter[1..]) =>
        {
            vec![ToolCall::RunCommand { argv: formatter }]
        }
        _ => {
            let paths = diagnostic_repair::formatter_files(
                &failure.result.output,
                &ledger.history[..index],
            )?;
            registered_formatters(ledger, run, &paths)?
        }
    };
    let required = (ledger.task.acceptance_criteria.len() + formatters.len()) as u64;
    (available >= required).then_some(formatters)
}

fn registered_formatters(ledger: &Ledger, run: &Run, paths: &[&str]) -> Option<Vec<ToolCall>> {
    paths
        .iter()
        .map(|path| {
            Some(ToolCall::RunCommand {
                argv: formatter_for_path(ledger, run, path)?.to_vec(),
            })
        })
        .collect()
}

fn authorized_formatter(ledger: &Ledger, run: &Run) -> Option<(String, Vec<String>)> {
    let criterion = run.format_on_closeout.as_ref()?;
    let edit = ledger
        .history
        .iter()
        .rev()
        .find(|exchange| exchange.may_change_workspace())?
        .confirmed_single_file_edit()?;
    let argv = formatter_for_path(ledger, run, &edit.path)?;
    Some((criterion.clone(), argv.to_vec()))
}

pub(super) fn tracks_review_formatter(
    ledger: &Ledger,
    run: &Run,
    intent: &crate::ports::ToolIntent,
) -> bool {
    let Some(index) = ledger
        .last_review_edit
        .filter(|_| run.review_before_completion)
    else {
        return false;
    };
    let ToolCall::RunCommand { argv } = &intent.call else {
        return false;
    };
    ledger
        .history
        .get(index)
        .and_then(crate::ports::ToolExchange::confirmed_single_file_edit)
        .is_some_and(|edit| is_single_file_rustfmt(argv, &edit.path))
        && authorized_formatter(ledger, run).is_some_and(|(_, allowed)| allowed == *argv)
}

fn formatter_for_path<'a>(ledger: &'a Ledger, run: &'a Run, path: &str) -> Option<&'a [String]> {
    run.granted_commands
        .iter()
        .chain(&ledger.task.allowed_commands)
        .find(|argv| is_single_file_rustfmt(argv, path))
        .map(Vec::as_slice)
}

pub(super) fn formatter_only_for_model(ledger: &Ledger, run: &Run) -> bool {
    if !matches!(
        run.profile,
        ProfileId::DeepSeekFlashMessagesV12
            | ProfileId::DeepSeekFlashMessagesV13
            | ProfileId::DeepSeekFlashMessagesV14
            | ProfileId::DeepSeekFlashMessagesV15
            | ProfileId::DeepSeekFlashMessagesV16
            | ProfileId::DeepSeekFlashMessagesV17
            | ProfileId::DeepSeekFlashMessagesV18
            | ProfileId::DeepSeekFlashMessagesV19
    ) || run.format_on_closeout.is_none()
    {
        return false;
    }
    let mut commands = run
        .granted_commands
        .iter()
        .chain(&ledger.task.allowed_commands)
        .peekable();
    commands.peek().is_some()
        && commands.all(|argv| {
            ledger
                .task
                .acceptance_criteria
                .iter()
                .filter_map(|check| check.after_write.as_deref())
                .any(|path| is_single_file_rustfmt(argv, path))
        })
}

fn is_single_file_rustfmt(argv: &[String], path: &str) -> bool {
    let [program, edition_flag, edition, config_flag, config, target] = argv else {
        return false;
    };
    program == "rustfmt"
        && edition_flag == "--edition"
        && matches!(edition.as_str(), "2015" | "2018" | "2021" | "2024")
        && config_flag == "--config"
        && config == "skip_children=true"
        && target == path
        && target.ends_with(".rs")
}

fn verified_closeout(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    snapshot: &Snapshot,
    formatted: bool,
    observe: &mut impl FnMut(&Envelope),
) -> Result<Option<(RunOutcome, String)>, String> {
    if ledger.unresolved_edit()
        || !completion::missing(&ledger.task, &ledger.history, snapshot).is_empty()
    {
        return Ok(None);
    }
    let candidate = if formatted {
        "Authorized formatting finished and all registered checks passed on the resulting workspace."
    } else {
        "All registered checks passed on the edited workspace."
    }.to_owned();
    ledger.record(
        store,
        Event::CompletionEvaluated {
            snapshot: snapshot.clone(),
            missing: Vec::new(),
            missing_checks: Vec::new(),
            candidate: candidate.clone(),
        },
        observe,
    )?;
    Ok(Some((RunOutcome::Completed, candidate)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_a_distinct_registered_format_check_before_a_gated_regression() {
        let checks = ["regression", "behavior", "format"].map(|id| ToolCall::Verify {
            criterion_id: id.into(),
        });
        let formatter = ("format".into(), vec!["authorized command".into()]);
        let (position, command) = early_format_check(&checks, Some(&formatter), true, 7).unwrap();
        assert_eq!(position, 2);
        assert_eq!(command, &formatter.1);

        let regression_as_format = ("regression".into(), formatter.1.clone());
        assert!(early_format_check(&checks, Some(&regression_as_format), true, 7).is_none());
        assert!(early_format_check(&checks, Some(&formatter), true, 6).is_none());
        assert!(early_format_check(&checks, Some(&formatter), false, 7).is_none());
        assert!(early_format_check(&checks, None, true, 7).is_none());
    }
}
