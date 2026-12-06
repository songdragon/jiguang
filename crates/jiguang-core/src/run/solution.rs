//! Plan a task from repo evidence, then dispatch one existing change plan at a time.
use std::{collections::BTreeSet, path::Path};

use serde_json::json;

use crate::{
    event::Ledger,
    model::{ModelError, ModelErrorKind, ModelReply, ModelTurn, ToolRequest},
    ports::{
        ChangePlan, Snapshot, SourceAnchor, ToolCall, ToolExchange, ToolExecutor, ToolStatus,
        WorkControl,
    },
    solution::{BehaviorCheck, SourceEvidence, Step},
};

use super::{Run, behavior, change_plan};

mod evidence;
mod state;
mod submission;
#[cfg(test)]
mod tests;

pub(super) use state::record_submission;
use state::{Selected, State};
use submission::validate_submission;

fn live_anchor(source: &[ToolExchange], evidence: &SourceEvidence) -> Option<SourceAnchor> {
    let (path, _) = evidence.location()?;
    let latest = change_plan::recent_file(source, path)?;
    let anchor = SourceAnchor {
        path: path.into(),
        sha256: latest.file_version()?.1.into(),
        symbol: evidence.symbol.clone(),
    };
    change_plan::source_matches(source, &anchor).then_some(anchor)
}

fn step_plan(state: &State<'_>, ledger: &Ledger, step: &Step) -> Option<ChangePlan> {
    let plan = step.change_plan(
        step.evidence_ids
            .iter()
            .map(|id| {
                let reference = state
                    .accepted
                    .solution
                    .evidence
                    .iter()
                    .find(|evidence| &evidence.id == id)?;
                live_anchor(ledger.current_revision_source(), reference)
            })
            .collect::<Option<Vec<_>>>()?,
    );
    change_plan::validate_definition(&plan, ledger, ledger.current_revision_source()).ok()?;
    Some(plan)
}

pub(super) fn next_tool(ledger: &Ledger, run: &Run, workspace: &Snapshot) -> Option<ToolCall> {
    if ledger.pending.is_some()
        || ledger.pending_batch.is_some()
        || ledger.run_tools >= run.budget.tools
    {
        return None;
    }
    let Some(state) = State::restore(ledger, workspace) else {
        return change_plan::next_check(ledger, run);
    };
    let Some(step) = state.step() else {
        let call = state.needs_closeout_check(ledger, workspace)?;
        return (!ledger.revision_history().iter().any(|entry| {
            entry.intent.call == call
                && entry.result.status == ToolStatus::Error
                && entry
                    .result
                    .verification_evidence
                    .as_ref()
                    .is_none_or(|proof| &proof.before == workspace)
        }))
        .then_some(call);
    };
    if let Some(selected) = &state.selected {
        if !selected.changed_before_edit(workspace) {
            return selected.next_check(step, workspace);
        }
        let fresh_entry = selected.progress.iter().any(|entry| {
            matches!(entry.intent.call, ToolCall::ReadFile { .. })
                && entry
                    .file_version()
                    .is_some_and(|(path, _)| path == step.entrypoint)
        });
        if !fresh_entry {
            return None;
        }
    }
    let plan = step_plan(&state, ledger, step)?;
    let already_rejected = state
        .accepted
        .history
        .iter()
        .rev()
        .take_while(|entry| {
            !matches!(entry.intent.call, ToolCall::ReadFile { .. })
                || entry.result.status != ToolStatus::Ok
        })
        .any(|entry| {
            matches!(&entry.intent.call, ToolCall::PlanChange { solution_step: Some(binding), .. }
            if binding == &state.accepted.binding(step))
                && entry.result.status == ToolStatus::Error
        });
    if already_rejected {
        return None;
    }
    Some(ToolCall::PlanChange {
        plan: Box::new(plan),
        solution_step: Some(state.accepted.binding(step)),
    })
}

pub(super) fn validate_reply(
    reply: &mut ModelReply,
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Result<(), ModelError> {
    let state = State::restore(ledger, workspace);
    let checked = match &reply.turn {
        ModelTurn::Finish { .. } if state.as_ref().is_some_and(|state| state.step().is_some()
                || state.needs_closeout_check(ledger, workspace).is_some()) =>
            Err("The submitted solution still has a step or behavior check awaiting proof.".into()),
        ModelTurn::Finish { .. } if state.is_none() && ledger.task.acceptance_criteria.len() > 1 =>
            Err("Define the problem and submit the requested implementation solution before finishing.".into()),
        _ => reply.turn.tool_requests_mut().map_or(Ok(()), |calls| {
            validate_calls(calls, ledger, run, workspace, state.as_ref())
        }),
    };
    checked.map_err(|message| ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message,
        usage: reply.usage,
        retry_after_ms: None,
    })
}

fn validate_calls(
    calls: &mut [ToolRequest],
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    state: Option<&State<'_>>,
) -> Result<(), String> {
    if let [
        ToolRequest {
            call: ToolCall::SubmitSolution { solution },
            ..
        },
    ] = calls
    {
        return validate_submission(solution, ledger, run, state);
    }
    if calls.iter().any(|request| {
        matches!(
            request.call,
            ToolCall::SubmitSolution { .. }
                | ToolCall::PlanChange { .. }
                | ToolCall::VerifyCommand { .. }
        )
    }) {
        return Err("Submit a solution in a single tool call. The runner dispatches changes and authorized behavior checks.".into());
    }
    if let Some(state) = state {
        match (state.step(), &state.selected) {
            (Some(step), Some(selected)) if !selected.changed_before_edit(workspace) => {
                return validate_selected(step, selected, calls, run, ledger, workspace);
            }
            (Some(step), _) => {
                if !calls.iter().all(|request| {
                    focused_read(&request.call, |path| {
                        step.paths.iter().any(|target| target == path)
                            || state.accepted.solution.evidence.iter().any(|source| {
                                source.path.as_deref() == Some(path)
                                    && step.evidence_ids.contains(&source.id)
                            })
                    })
                }) {
                    return Err(
                        "Refresh the current step's source with a focused read before editing."
                            .into(),
                    );
                }
                return Ok(());
            }
            _ => {
                if calls
                    .iter()
                    .any(|request| change_plan::scoped_write(&request.call))
                {
                    return Err("Revise the solution using current verification evidence before making another source change.".into());
                }
                return Ok(());
            }
        }
    }
    validate_opening(
        calls,
        ledger,
        run.budget.tools.saturating_sub(ledger.run_tools),
    )
}

fn validate_opening(calls: &[ToolRequest], ledger: &Ledger, remaining: u64) -> Result<(), String> {
    let writes = change_plan::planned_writes(calls);
    if !writes.is_empty() {
        change_plan::validate_unplanned(ledger, calls, &writes).map_err(|_| {
            "Submit a source-grounded solution before a multi-file or multi-check change."
                .to_string()
        })?;
        let id = change_plan::single_check(ledger).expect("simple edit uses one check");
        return change_plan::reserve_check(calls, remaining, id).map_err(str::to_owned);
    }
    Ok(())
}

fn focused_read(call: &ToolCall, permitted: impl FnOnce(&str) -> bool) -> bool {
    matches!(call, ToolCall::ReadFile { path, start_line: Some(start), end_line: Some(end) }
        if start > &0 && start <= end && end - start < 120 && permitted(path))
}

fn validate_selected(
    step: &Step,
    selected: &Selected<'_>,
    calls: &[ToolRequest],
    run: &Run,
    ledger: &Ledger,
    workspace: &Snapshot,
) -> Result<(), String> {
    let gap = change_plan::solution_gap(selected.plan, selected.progress);
    let exhausted = gap.is_some() && change_plan::exploration_batches(selected.progress) >= 2;
    let failure = selected.last_failure(workspace);
    if let Some(receipt) = failure
        && accepts_repair_reads(selected, receipt, calls)
    {
        return Ok(());
    }
    let remaining = run.budget.tools.saturating_sub(ledger.run_tools);
    if let Some(failure) = failure
        && calls
            .iter()
            .any(|request| request.call == failure.intent.call)
        && !calls
            .iter()
            .any(|request| change_plan::scoped_write(&request.call))
        && !behavior::environment_failure(failure)
    {
        return Err("This check failed on the current snapshot. Repair it or cite its receipt in a solution revision.".into());
    }
    if calls
        .iter()
        .any(|request| change_plan::scoped_write(&request.call))
        && failure.is_some_and(|entry| repeated_failure(selected.progress, entry))
    {
        return Err("The same diagnostic survived repairs on distinct snapshots. Read decisive source or revise the solution using the failure receipts.".into());
    }
    let behavior_slot = u64::from(
        step.behavior_call().is_some()
            && calls
                .iter()
                .any(|request| change_plan::scoped_write(&request.call)),
    );
    change_plan::check_writes(
        selected.plan,
        calls,
        gap.as_ref(),
        exhausted,
        true,
        remaining.saturating_sub(behavior_slot),
    )
    .map_err(str::to_owned)
}

/// Failed checks may expose an incorrect module boundary. Let the model collect
/// a small read-only batch of counterevidence before it proposes a revision.
fn accepts_repair_reads(
    selected: &Selected<'_>,
    failure: &ToolExchange,
    calls: &[ToolRequest],
) -> bool {
    if failure.result.verification_evidence.is_none()
        || !(1..=4).contains(&calls.len())
        || !calls
            .iter()
            .all(|request| focused_read(&request.call, |_| true))
    {
        return false;
    }
    let since_failure = selected
        .progress
        .iter()
        .rposition(|entry| std::ptr::eq(entry, failure))
        .map_or(&[][..], |index| &selected.progress[index + 1..]);
    change_plan::exploration_batches(since_failure) < 2
}

fn repeated_failure(history: &[ToolExchange], latest: &ToolExchange) -> bool {
    fn signature(entry: &ToolExchange) -> Option<(&str, &str)> {
        let proof = entry.result.verification_evidence.as_ref()?;
        let line = entry.result.output.lines().map(str::trim).find(|line| {
            line.starts_with("error[")
                || line.contains("assertion `")
                || line.contains("panicked at ")
        })?;
        Some((&proof.before.fingerprint, line))
    }
    let Some((snapshot, diagnosis)) = signature(latest) else {
        return false;
    };
    history.iter().any(|entry| {
        entry.result.status == ToolStatus::Error
            && entry.intent.call == latest.intent.call
            && signature(entry)
                .is_some_and(|(earlier, line)| earlier != snapshot && line == diagnosis)
    })
}

pub(super) fn confirm_sources<'a>(
    anchors: impl Iterator<Item = (&'a str, &'a str)>,
    tools: &impl ToolExecutor,
    work: &WorkControl,
) -> Result<(), String> {
    let mut checked = BTreeSet::new();
    for (path, digest) in anchors {
        if checked.insert((path, digest)) && !tools.source_matches(Path::new(path), digest, work)? {
            return Err(format!(
                "Source at {path:?} changed. Read its current version before continuing."
            ));
        }
    }
    Ok(())
}

pub(super) async fn submission_snapshot(
    proposal: &crate::solution::Solution,
    tools: &mut impl ToolExecutor,
    work: &WorkControl,
) -> Result<Snapshot, String> {
    let locations = proposal
        .evidence
        .iter()
        .map(SourceEvidence::location)
        .collect::<Option<Vec<_>>>()
        .ok_or("The solution contains an unbound read receipt.")?;
    confirm_sources(locations.into_iter(), tools, work)?;
    tools.snapshot(work).await
}

pub(super) fn guidance(ledger: &Ledger, workspace: &Snapshot) -> String {
    let reads = ledger
        .current_revision_source()
        .iter()
        .rev()
        .filter_map(|entry| {
            let ToolCall::ReadFile {
                path,
                start_line,
                end_line,
            } = &entry.intent.call
            else {
                return None;
            };
            let (_, digest) = entry.file_version()?;
            Some(
                json!({"read_execution_id":entry.intent.execution_id,"path":path,"sha256":digest,
            "start_line":start_line,"end_line":end_line}),
            )
        })
        .take(16)
        .collect::<Vec<_>>();
    let phase = if let Some(state) = State::restore(ledger, workspace) {
        step_guidance(&state, ledger, workspace)
    } else if reads.is_empty() {
        "Define observable behavior and obtain the first successful source read. Use paths returned by the workspace tools.".into()
    } else {
        "Use the known source to decide how to implement the behavior. Submit the solution when grounded; otherwise read a specific source range that resolves a remaining decision.".into()
    };
    format!("{phase}\nRecent source receipts: {}", json!(reads))
}

fn step_guidance(state: &State<'_>, ledger: &Ledger, workspace: &Snapshot) -> String {
    let solution = &state.accepted.receipt;
    let Some(step) = state.step() else {
        let failed = state
            .needs_closeout_check(ledger, workspace)
            .and_then(|call| {
                ledger.revision_history().iter().rev().find(|entry| {
                    entry.intent.call == call && entry.result.status == ToolStatus::Error
                })
            });
        return failed.map_or_else(
            || format!("Solution {} version {}: all steps verified. Verify any remaining registered checks and report.", solution.solution_id, solution.version),
            |entry| format!("Final behavior check failed. Revise the solution with receipt {}. {}", entry.intent.execution_id, entry.result.output),
        );
    };
    let diagnostic = state
        .selected
        .as_ref()
        .and_then(|selected| selected.last_failure(workspace));
    let action = diagnostic.map_or_else(|| {
        match &state.selected {
            Some(selected) if selected.changed_before_edit(workspace) => "Workspace changed before the edit. Read the active entry point again.".into(),
            Some(selected) => change_plan::solution_gap(selected.plan, selected.progress).map_or_else(
                || "Edit the active paths and connect any new file in the same batch. Checks are scheduled automatically.".into(),
                |gap| format!("Read {:?} lines {}-{} to resolve {:?}.", gap.path, gap.start_line, gap.end_line, gap.question)),
            None => format!("Refresh the stale source for this step. References: {:?}", step.evidence_ids),
        }
    }, |entry| {
        let detail = entry.result.output.lines().take(60).collect::<Vec<_>>().join("\n");
        format!("Check or edit failed on {}. Receipt {}. Repair within the step or read a bounded range to substantiate a design revision.\n{}\nArtifacts: {:?}",
            workspace.fingerprint, entry.intent.execution_id, detail, entry.result.artifacts)
    });
    format!(
        "Accepted solution {} version {}. Current step {}: {}. Entry point: {}. Paths: {:?}. Check: {}. Flow: {}. Invariants: {:?}. Behavior signal: {:?}.\nProblem contract: {}\n{action}",
        solution.solution_id,
        solution.version,
        step.id,
        step.behavior,
        step.entrypoint,
        step.paths,
        step.criterion_id,
        state.accepted.solution.approach.flow,
        state.accepted.solution.approach.invariants,
        step.behavior_check
            .as_ref()
            .map(BehaviorCheck::expected_signal),
        json!(state.accepted.solution.problem)
    )
}
