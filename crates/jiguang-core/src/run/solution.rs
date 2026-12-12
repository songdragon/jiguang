//! Plan a task from repo evidence, then dispatch one existing change plan at a time.
use std::{collections::BTreeSet, path::Path};

use serde_json::json;

use crate::{
    completion::{self, CloseoutCheck},
    context::{ObservedReadRange, SourceCoverage, checkpoint::CHECKPOINT_SOURCE_BYTES},
    event::Ledger,
    model::{ModelError, ModelErrorKind, ModelReply, ModelTurn, ToolRequest},
    ports::{
        ChangePlan, Effect, FileChange, Snapshot, SourceAnchor, ToolCall, ToolExchange,
        ToolExecutor, ToolResult, ToolStatus, WorkControl,
    },
    solution::{BehaviorCheck, SourceEvidence, Step},
    tool_validation::{DiagnosticCode, ToolDiagnostic},
};

use super::{Run, behavior, change_plan};

mod evidence;
mod handoff;
mod state;
mod submission;
#[cfg(test)]
mod tests;

pub(super) use state::record_submission;
use state::{Accepted, Selected, State, closeout_receipt};
use submission::validate_submission;

pub(crate) fn verified_solution_outcomes(ledger: &Ledger, workspace: &Snapshot) -> Vec<String> {
    State::restore(ledger, workspace)
        .map(|state| state.completed_outcomes().cloned().collect())
        .unwrap_or_default()
}

/// Indicates that the current task revision has an accepted engineering solution.
pub fn requires_solution_workflow(ledger: &Ledger) -> bool {
    Accepted::restore(ledger).is_some()
}

pub(super) fn delivery_pending(
    ledger: &Ledger,
    workspace: &Snapshot,
    profile: crate::profile::ProfileId,
) -> bool {
    State::restore(ledger, workspace).map_or_else(
        || {
            profile == crate::profile::ProfileId::BaselineV4
                && ledger.task.acceptance_criteria.len() > 1
        },
        |state| state.step().is_some() || state.needs_closeout_check(ledger, workspace).is_some(),
    )
}

/// Refresh missing sources before the model sees the first reduced window.
pub(super) fn recovery_reads(
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
    through_exchange: usize,
) -> Vec<ToolCall> {
    let Some(state) = State::restore(ledger, workspace) else {
        return Vec::new();
    };
    let (Some(step), Some(selected)) = (state.step(), state.selected.as_ref()) else {
        return Vec::new();
    };
    let pending = selected.pending_edits(step);
    let reserve = pending.len() + ledger.task.acceptance_criteria.len();
    let tool_room = run
        .budget
        .tools
        .saturating_sub(ledger.run_tools + reserve as u64);
    let first = ledger.history.len() - ledger.revision_history().len();
    let archived_end = through_exchange.min(ledger.source_history_start);
    let Some(archived) = ledger.history.get(first..archived_end) else {
        return Vec::new();
    };
    let current = ledger.current_revision_source();
    let current_start = ledger.history.len() - current.len();
    let retained = current
        .get(through_exchange.saturating_sub(current_start)..)
        .unwrap_or_default();
    let mut pages: Vec<_> = pending
        .into_iter()
        .flat_map(|path| {
            missing_recovery_pages(archived, current, retained, path)
                .into_iter()
                .enumerate()
        })
        .collect();
    // Give each pending target an opportunity before spending tools on a second page.
    pages.sort_by_key(|(rank, _)| *rank);
    let mut bytes = CHECKPOINT_SOURCE_BYTES;
    pages
        .into_iter()
        .filter_map(|(_, page)| {
            bytes = bytes.checked_sub(page.bytes)?;
            Some(page.read())
        })
        .take(tool_room as usize)
        .collect()
}

fn missing_recovery_pages<'a>(
    archived: &'a [ToolExchange],
    current: &[ToolExchange],
    retained: &[ToolExchange],
    path: &str,
) -> Vec<ObservedReadRange<'a>> {
    let latest_read = current.iter().rev().find(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::ReadFile { path: read_path, .. } if read_path == path)
    });
    // Leave an unsuccessful refresh to the model's normal recovery path.
    if latest_read.is_some_and(|entry| ObservedReadRange::for_path(entry, path).is_none()) {
        return Vec::new();
    }

    let version = change_plan::recent_file_version(current, path);
    let mut coverage = SourceCoverage::default();
    for entry in retained {
        if entry
            .file_version()
            .is_some_and(|(read_path, digest)| read_path == path && Some(digest) == version)
        {
            coverage.record_observation(entry);
        }
    }
    archived_read_pages(archived, path)
        .into_iter()
        .filter(|page| !page.covered_by(&coverage))
        .collect()
}

fn archived_read_pages<'a>(history: &'a [ToolExchange], path: &str) -> Vec<ObservedReadRange<'a>> {
    let mut pages = history
        .iter()
        .rev()
        .filter_map(|entry| ObservedReadRange::for_path(entry, path));
    let Some(latest) = pages.next() else {
        return Vec::new();
    };
    let digest = latest.digest;
    let mut candidates = vec![latest];
    for page in pages.take_while(|page| page.digest == digest) {
        if !candidates.iter().any(|retained| retained.covers(&page)) {
            candidates.push(page);
        }
    }
    candidates
}

fn live_anchor(source: &[ToolExchange], evidence: &SourceEvidence) -> Option<SourceAnchor> {
    let (path, _) = evidence.location()?;
    let anchor = SourceAnchor {
        path: path.into(),
        sha256: change_plan::recent_file_version(source, path)?.into(),
        symbol: evidence.symbol.clone(),
    };
    change_plan::source_matches(source, &anchor).then_some(anchor)
}

fn step_plan(state: &State<'_>, ledger: &Ledger, step: &Step) -> Option<ChangePlan> {
    let source = ledger.current_revision_source();
    let evidence = if step.evidence_ids.is_empty() {
        vec![deferred_anchor(source, &step.entrypoint)?]
    } else {
        step.evidence_ids
            .iter()
            .map(|id| {
                let reference = state
                    .accepted
                    .solution
                    .evidence
                    .iter()
                    .find(|evidence| &evidence.id == id)?;
                live_anchor(source, reference)
            })
            .collect::<Option<Vec<_>>>()?
    };
    let plan = step.change_plan(evidence);
    change_plan::validate_definition(&plan, ledger, source).ok()?;
    Some(plan)
}

fn deferred_anchor(source: &[ToolExchange], entrypoint: &str) -> Option<SourceAnchor> {
    let version = change_plan::recent_file_version(source, entrypoint)?;
    source
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
        .filter(|entry| {
            matches!(entry.intent.call, ToolCall::ReadFile { .. })
                && entry.file_version() == Some((entrypoint, version))
        })
        .flat_map(change_plan::numbered_lines)
        .map(|(_, code)| code.trim())
        .find(|line| !line.is_empty() && line.len() <= 160)
        .map(|symbol| SourceAnchor {
            path: entrypoint.into(),
            sha256: version.into(),
            symbol: symbol.into(),
        })
}

pub(super) fn next_tool(ledger: &Ledger, run: &Run, workspace: &Snapshot) -> Option<ToolCall> {
    if ledger.pending.is_some()
        || ledger.pending_batch.is_some()
        || ledger.recovery_start.is_some()
        || ledger.run_tools >= run.budget.tools
    {
        return None;
    }
    let Some(state) = State::restore(ledger, workspace) else {
        return change_plan::next_check(ledger, run);
    };
    let Some(step) = state.step() else {
        return next_closeout_check(&state, ledger, workspace);
    };
    let adaptive = run.profile == crate::profile::ProfileId::Adaptive;
    if let Some(selected) = &state.selected {
        if !selected.changed_before_edit(workspace) {
            return selected
                .next_check(&ledger.task, step, workspace)
                .or_else(|| {
                    adaptive
                        .then(|| handoff::next_read(&state, ledger))
                        .flatten()
                });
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
    let Some(plan) = step_plan(&state, ledger, step) else {
        return adaptive
            .then(|| handoff::next_read(&state, ledger))
            .flatten();
    };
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

fn next_closeout_check(
    state: &State<'_>,
    ledger: &Ledger,
    workspace: &Snapshot,
) -> Option<ToolCall> {
    if let Some(call) = state.needs_closeout_check(ledger, workspace)
        && closeout_receipt(ledger, workspace, &call).is_none()
    {
        return Some(call);
    }
    completion::closeout_checks(&ledger.task, ledger.revision_history(), workspace).find_map(
        |check| match check {
            CloseoutCheck::Verify(id) => Some(ToolCall::Verify {
                criterion_id: id.into(),
            }),
            CloseoutCheck::Inspect(_) => None,
        },
    )
}

pub(super) fn defers_triggered_check(ledger: &Ledger, workspace: &Snapshot, id: &str) -> bool {
    let verifies = |step: &Step| {
        step.criterion_id == id
            || matches!(&step.behavior_check, Some(BehaviorCheck::Registered { criterion_id, .. }) if criterion_id == id)
    };
    let Some(state) = State::restore(ledger, workspace) else {
        return false;
    };
    let mut remaining = state.accepted.solution.steps[state.index..].iter();
    match remaining.next() {
        Some(step) if verifies(step) => state.waits_for_required_edits(step),
        _ => remaining.any(|step| !step.required_edits.is_empty() && verifies(step)),
    }
}

pub(super) fn defers_automatic_closeout(ledger: &Ledger, workspace: &Snapshot) -> bool {
    let Some(state) = State::restore(ledger, workspace) else {
        return false;
    };
    let mut remaining = state.accepted.solution.steps[state.index..].iter();
    remaining
        .next()
        .is_some_and(|step| state.waits_for_required_edits(step))
        || remaining.any(|step| !step.required_edits.is_empty())
}

pub(super) fn validate_reply(
    reply: &mut ModelReply,
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Result<(), ModelError> {
    let state = State::restore(ledger, workspace);
    if let Some(
        calls @ [
            ToolRequest {
                call: ToolCall::SubmitSolution { .. },
                ..
            },
        ],
    ) = reply.turn.tool_requests_mut()
    {
        let original = crate::tool_validation::RejectedCall::from(&calls[0]);
        let ToolCall::SubmitSolution { solution } = &mut calls[0].call else {
            unreachable!()
        };
        if let Err(diagnostics) = validate_submission(solution, ledger, run, state.as_ref()) {
            reply.turn = ModelTurn::RejectedTools {
                batch: crate::tool_validation::RejectedToolBatch {
                    calls: vec![crate::tool_validation::RejectedCall {
                        diagnostics,
                        ..original
                    }],
                    native_replay: true,
                },
            };
        }
        return Ok(());
    }
    let checked = match &reply.turn {
        ModelTurn::Finish { .. } if state.as_ref().is_some_and(|state| state.step().is_some()
                || state.needs_closeout_check(ledger, workspace).is_some()) =>
            Err("The submitted solution still has a step or behavior check awaiting proof.".into()),
        ModelTurn::Finish { .. } if state.is_none() && run.profile == crate::profile::ProfileId::BaselineV4 && ledger.task.acceptance_criteria.len() > 1 =>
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
    let adaptive = run.profile == crate::profile::ProfileId::Adaptive;
    if adaptive && calls.iter().all(|request| evidence_read(&request.call)) {
        return Ok(());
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
    if adaptive {
        return Ok(());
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

fn evidence_read(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::ReadFile { .. }
            | ToolCall::Search { .. }
            | ToolCall::ListFiles { .. }
            | ToolCall::ReadArtifact { .. }
    )
}

/// The plan selects work. The executor still authorizes each call and supplies
/// the canonical effect before any mutation. Check that effect against the plan.
pub(super) fn write_scope_error(ledger: &Ledger, effect: &Effect) -> Option<ToolResult> {
    let Effect::Files(files) = effect else {
        return None;
    };
    let accepted = state::Accepted::restore(ledger)?;
    let plan = accepted
        .history
        .iter()
        .rev()
        .find_map(|entry| match &entry.intent.call {
            ToolCall::PlanChange {
                plan,
                solution_step: Some(binding),
            } if entry.result.status == ToolStatus::Ok
                && accepted
                    .solution
                    .steps
                    .iter()
                    .any(|step| accepted.binding(step) == *binding) =>
            {
                Some(plan)
            }
            _ => None,
        })?;
    check_effect_paths(plan, files)
}

fn check_effect_paths(plan: &ChangePlan, files: &[FileChange]) -> Option<ToolResult> {
    let file = files.iter().find(|file| !plan.paths.contains(&file.path))?;
    let diagnostic = ToolDiagnostic::new(
        DiagnosticCode::ReceiptScopeMismatch,
        "",
        format!(
            "The prepared write resolves to {:?}, outside this step's write paths {:?}. Reads are independent of the write paths. Use a declared destination or revise the solution.",
            file.path, plan.paths
        ),
    );
    let mut result = ToolResult::new(ToolStatus::Error, diagnostic.message.clone());
    result.diagnostics.push(diagnostic);
    Some(result)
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
    let exhausted = run.profile != crate::profile::ProfileId::Adaptive
        && gap.is_some()
        && change_plan::exploration_batches(selected.progress) >= 2;
    let failure = selected.last_failure(step, workspace);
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
    if run.profile == crate::profile::ProfileId::Adaptive && gap.is_none() {
        let actions: Vec<_> = calls
            .iter()
            .filter(|request| !evidence_read(&request.call))
            .cloned()
            .collect();
        change_plan::validate_actions(&actions, selected.plan, None, false, true)?;
        return change_plan::reserve_check(
            calls,
            remaining.saturating_sub(behavior_slot),
            &selected.plan.criterion_id,
        )
        .map_err(str::to_owned);
    }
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

type CurrentSource<'a> = &'a dyn Fn(&str, &str) -> bool;

pub(super) fn memory_progress(
    ledger: &Ledger,
    workspace: &Snapshot,
) -> (Option<(String, String)>, Vec<String>) {
    let Some(state) = State::restore(ledger, workspace) else {
        return (None, Vec::new());
    };
    (
        state
            .step()
            .map(|step| (step.id.clone(), step.behavior.clone())),
        state.accepted.solution.steps[..state.index]
            .iter()
            .map(|step| step.id.clone())
            .collect(),
    )
}

pub(super) fn guidance(
    ledger: &Ledger,
    workspace: &Snapshot,
    compact_failure: bool,
    current_source: Option<CurrentSource<'_>>,
) -> String {
    let mut reads = evidence::recent_evidence(ledger);
    if let Some(current) = current_source {
        reads.retain(|receipt| current(&receipt.path, &receipt.sha256));
    }
    let phase = if let Some(state) = State::restore(ledger, workspace) {
        let guidance = step_guidance(&state, ledger, workspace, compact_failure);
        current_source.map_or_else(
            || guidance.clone(),
            |current| {
                format!(
                    "{guidance}\nStep handoff (check receipts for other snapshots are historical; resolve missing source under the original read policy): {}",
                    handoff::projection(&state, ledger, workspace, current)
                )
            },
        )
    } else if reads.is_empty() {
        "Define observable behavior and obtain the first successful source read. Use paths returned by the workspace tools.".into()
    } else {
        "Use the known source to decide how to implement the behavior. Submit the solution when grounded; otherwise read a specific source range that resolves a remaining decision.".into()
    };
    format!("{phase}\nRecent source receipts: {}", json!(reads))
}

fn step_guidance(
    state: &State<'_>,
    ledger: &Ledger,
    workspace: &Snapshot,
    compact_failure: bool,
) -> String {
    let solution = &state.accepted.receipt;
    let Some(step) = state.step() else {
        return closeout_guidance(state, ledger, workspace);
    };
    let action = step_action(
        state.selected.as_ref(),
        step,
        ledger,
        workspace,
        compact_failure,
    );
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

fn step_action(
    selected: Option<&Selected<'_>>,
    step: &Step,
    ledger: &Ledger,
    workspace: &Snapshot,
    compact_failure: bool,
) -> String {
    let Some(selected) = selected else {
        if step.evidence_ids.is_empty() {
            return format!(
                "Read a focused source range at {:?} to bind this step before editing.",
                step.entrypoint
            );
        }
        return format!(
            "Refresh the stale source for this step. References: {:?}",
            step.evidence_ids
        );
    };
    if let Some((entry, reason)) = selected.invalid_success(&ledger.task, step, workspace) {
        return invalid_check_guidance(entry, reason);
    }
    if let Some(entry) = selected.last_failure(step, workspace) {
        let output = &entry.result.output;
        let diagnostic = if compact_failure && matches!(entry.intent.call, ToolCall::Verify { .. })
        {
            crate::context::verification_diagnostic(output)
        } else {
            output
        };
        let detail = diagnostic.lines().take(60).collect::<Vec<_>>().join("\n");
        return format!(
            "Check or edit failed on {}. Receipt {}. Repair within the step or read a bounded range to substantiate a design revision.\n{}\nArtifacts: {:?}",
            workspace.fingerprint, entry.intent.execution_id, detail, entry.result.artifacts
        );
    }
    if selected.changed_before_edit(workspace) {
        return "Workspace changed before the edit. Read the active entry point again.".into();
    }
    change_plan::solution_gap(selected.plan, selected.progress).map_or_else(
        || editing_guidance(step, selected),
        |gap| {
            format!(
                "Read {:?} lines {}-{} to resolve {:?}.",
                gap.path, gap.start_line, gap.end_line, gap.question
            )
        },
    )
}

fn invalid_check_guidance(entry: &ToolExchange, reason: completion::MissingReason) -> String {
    format!(
        "Verification receipt {} for {:?} reports success, but cannot prove the check: {reason}. Obtain a valid receipt before treating the step as verified.",
        entry.intent.execution_id, entry.intent.call,
    )
}

fn editing_guidance(step: &Step, selected: &Selected<'_>) -> String {
    let pending = selected.pending_edits(step);
    if pending.is_empty() {
        "Edit the active paths and connect any new file in the same batch. Checks are scheduled automatically.".into()
    } else {
        format!(
            "Complete the required edits in {pending:?} before the automatic step checks. Connect any new file in the same batch."
        )
    }
}

fn closeout_guidance(state: &State<'_>, ledger: &Ledger, workspace: &Snapshot) -> String {
    let binding = &state.accepted.receipt;
    let failed_behavior = state
        .needs_closeout_check(ledger, workspace)
        .and_then(|call| closeout_receipt(ledger, workspace, &call));
    let failed_registered =
        completion::closeout_checks(&ledger.task, ledger.revision_history(), workspace).find_map(
            |check| match check {
                CloseoutCheck::Inspect(attempt) => Some(attempt),
                CloseoutCheck::Verify(_) => None,
            },
        );
    let action = failed_behavior.or(failed_registered).map_or_else(
        || "Verify any remaining registered checks and report.".into(),
        |entry| match completion::assess_solution_receipt(&ledger.task, entry, workspace) {
            Err(reason) if entry.result.status == ToolStatus::Ok => invalid_check_guidance(entry, reason),
            _ => format!(
            "Closeout check {:?} has no passing proof on {}. Inspect receipt {}. If a source change is needed, cite eligible counterevidence and submit only the remaining steps. Preserve the current expected outcomes and constraints.\n{}",
            entry.intent.call, workspace.fingerprint, entry.intent.execution_id,
            entry.result.output.chars().take(2400).collect::<String>(),
            ),
        },
    );
    format!(
        "Solution {} version {}: all steps verified.\nProblem contract: {}\nCompleted outcomes: {}\n{action}",
        binding.solution_id,
        binding.version,
        json!(state.accepted.solution.problem),
        json!(state.completed_outcomes().collect::<BTreeSet<_>>()),
    )
}
