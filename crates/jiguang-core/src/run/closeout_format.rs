use crate::{
    completion::{self, MissingReason},
    event::{Envelope, Event, EventStore, Ledger},
    ports::{Snapshot, ToolCall, ToolExchange, ToolExecutor, ToolStatus, WorkControl},
    profile::ProfileId,
};

use super::{
    Run, RunControl, RunOutcome, ToolProgress, diagnostic_repair, execute_batch, queue_runtime_tool,
};

pub(super) async fn verify_edit(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    progress: &mut ToolProgress,
) -> Result<Option<(RunOutcome, String)>, String> {
    let mut checks = diagnostic_repair::assertion::checks_after_edit(ledger);
    if checks.is_empty() {
        return Ok(None);
    }
    let regression_gate = prioritize_regression(ledger, run, &mut checks);
    let command = authorized_formatter(ledger, run);
    let mut formatted = false;
    loop {
        // Independent batches ensure one failing check cannot skip the other checks.
        for (index, check) in checks.iter().enumerate() {
            queue_runtime_tool(ledger, store, check.clone(), &mut control.on_event)?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, progress).await?
            {
                return Ok(Some(outcome));
            }
            if index == 0
                && regression_gate
                && !ledger
                    .history
                    .last()
                    .is_some_and(|entry| entry.result.status == ToolStatus::Ok)
            {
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
            && let Some(outcome) =
                verified_closeout(ledger, store, &snapshot, formatted, &mut control.on_event)?
        {
            return Ok(Some(outcome));
        }
        if formatted || !only_format_failed(ledger, run, &snapshot, criterion) {
            return Ok(None);
        }
        queue_runtime_tool(
            ledger,
            store,
            ToolCall::RunCommand { argv: argv.clone() },
            &mut control.on_event,
        )?;
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, progress).await?
        {
            return Ok(Some(outcome));
        }
        if !ledger
            .history
            .last()
            .is_some_and(|entry| entry.result.status == ToolStatus::Ok)
        {
            return Ok(None);
        }
        formatted = true;
    }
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
        && run.budget.tools.saturating_sub(ledger.run_tools)
            > ledger.task.acceptance_criteria.len() as u64
}

fn authorized_formatter(ledger: &Ledger, run: &Run) -> Option<(String, Vec<String>)> {
    let criterion = run.format_on_closeout.as_ref()?;
    let edit = ledger
        .history
        .last()
        .and_then(ToolExchange::confirmed_single_file_edit)?;
    let argv = run
        .granted_commands
        .iter()
        .chain(&ledger.task.allowed_commands)
        .find(|argv| is_single_file_rustfmt(argv, &edit.path))?;
    Some((criterion.clone(), argv.clone()))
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
    if !completion::missing(&ledger.task, &ledger.history, snapshot).is_empty() {
        return Ok(None);
    }
    let candidate = if formatted {
        "Authorized single-file formatting finished and all registered checks passed on the resulting workspace."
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
