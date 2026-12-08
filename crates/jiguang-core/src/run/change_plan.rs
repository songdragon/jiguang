//! Select one behavior and derive its progress from settled tool receipts.
use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use crate::{
    context::same_batch,
    event::Ledger,
    model::{ModelError, ModelErrorKind, ModelReply, ToolRequest},
    ports::{
        ChangePlan, FileChange, Snapshot, SourceGap, ToolCall, ToolExchange, ToolResult, ToolStatus,
    },
};

use super::{Run, behavior};

const EXPLORATION_BATCHES: usize = 2;
const GAP_LINES: usize = 120;

struct Active<'a> {
    plan: &'a ChangePlan,
    selection: &'a ToolExchange,
    progress: &'a [ToolExchange],
}

fn active(history: &[ToolExchange]) -> Option<Active<'_>> {
    let index = history
        .iter()
        .rposition(|entry| plan_record(entry).is_some())?;
    Some(Active {
        plan: plan_record(&history[index])?,
        selection: &history[index],
        progress: &history[index + 1..],
    })
}

fn plan_record(entry: &ToolExchange) -> Option<&ChangePlan> {
    match &entry.intent.call {
        ToolCall::PlanChange { plan, .. } if entry.result.status == ToolStatus::Ok => Some(plan),
        _ => None,
    }
}

pub(super) fn actual_changes(history: &[ToolExchange]) -> impl Iterator<Item = &FileChange> {
    history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .filter(|change| change.before.as_deref() != Some(change.after.as_str()))
}

fn check_receipt<'a>(history: &'a [ToolExchange], id: &str) -> Option<&'a ToolExchange> {
    history.iter().rfind(|entry| {
        entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if criterion_id == id)
    })
}

impl Active<'_> {
    fn complete(&self, workspace: &Snapshot) -> bool {
        let Some(last_write) = last_edit(self.progress) else {
            return false;
        };
        connected(self)
            && check_receipt(&self.progress[last_write + 1..], &self.plan.criterion_id).is_some_and(
                |receipt| {
                    receipt.result.status == ToolStatus::Ok
                        && receipt
                            .result
                            .verification_evidence
                            .as_deref()
                            .is_some_and(|proof| {
                                proof.before == *workspace
                                    && proof.after.as_ref() == Some(workspace)
                            })
                },
            )
    }

    fn gap(&self) -> Option<&SourceGap> {
        self.plan.gap.as_ref().filter(|gap| {
            last_edit(self.progress).is_none()
                && !self.progress.iter().any(|entry| gap_resolved(entry, gap))
        })
    }

    fn exhausted(&self) -> bool {
        self.gap().is_some() && exploration_batches(self.progress) >= EXPLORATION_BATCHES
    }

    fn needs_diagnostic(&self, workspace: &Snapshot) -> bool {
        self.workspace_changed_before_edit(workspace)
            || self.progress.last().is_some_and(|entry| {
                entry.result.status == ToolStatus::Error
                    && matches!(
                        entry.intent.call,
                        ToolCall::Verify { .. }
                            | ToolCall::ApplyPatch { .. }
                            | ToolCall::WriteFile { .. }
                    )
            })
    }

    fn workspace_changed_before_edit(&self, workspace: &Snapshot) -> bool {
        actual_changes(self.progress).next().is_none()
            && serde_json::from_str::<Snapshot>(&self.selection.result.output)
                .is_ok_and(|before| before != *workspace)
    }
}

fn discovery(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::ReadFile { .. } | ToolCall::Search { .. } | ToolCall::ListFiles { .. }
    )
}

pub(super) fn exploration_batches(history: &[ToolExchange]) -> usize {
    history
        .chunk_by(same_batch)
        .filter(|group| group.iter().any(|entry| discovery(&entry.intent.call)))
        .count()
}

fn needs_plan(history: &[ToolExchange]) -> bool {
    actual_changes(history).next().is_none() && exploration_batches(history) >= EXPLORATION_BATCHES
}

pub(super) fn guidance(ledger: &Ledger, workspace: &Snapshot) -> Option<String> {
    let history = ledger.revision_history();
    if let Some(state) = active(history).filter(|state| !state.complete(workspace)) {
        let action = if state.workspace_changed_before_edit(workspace) {
            "The workspace changed since plan selection. Refresh the affected source and bind the plan to the current evidence before writing.".into()
        } else if state.exhausted() {
            "Two targeted batches left the same gap open. Select a smaller verifiable change, or explain the blocker. Do not broaden discovery.".into()
        } else if let Some(gap) = state.gap() {
            format!(
                "Read only {:?}, lines {}–{}, to resolve {:?}. Require the literal {:?} in the returned range.",
                gap.path, gap.start_line, gap.end_line, gap.question, gap.symbol
            )
        } else if check_receipt(state.progress, &state.plan.criterion_id)
            .is_some_and(|entry| entry.result.status == ToolStatus::Error)
        {
            "Repair this behavior from the check diagnostic. The runner will recheck the same criterion after a confirmed repair.".into()
        } else {
            "The source gap is resolved. Edit the declared paths together, including their connecting entry point when creating a file.".into()
        };
        let plan = serde_json::json!({
            "behavior": state.plan.behavior,
            "path": state.plan.entrypoint,
            "planned_paths": state.plan.paths,
            "criterion_id": state.plan.criterion_id,
        });
        Some(format!("Current change plan (data): {plan}\n{action}"))
    } else if !ledger.task.acceptance_criteria.is_empty() && needs_plan(history) {
        Some("Select one verifiable behavior with plan_change now. Cite the source already read, the connecting file and one registered criterion. If evidence is incomplete, declare one concrete gap.".into())
    } else {
        None
    }
}

pub(super) fn validate_reply(
    reply: &mut ModelReply,
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Result<(), ModelError> {
    let usage = reply.usage;
    let checked = if matches!(reply.turn, crate::model::ModelTurn::Finish { .. })
        && active(ledger.revision_history()).is_some_and(|state| !state.complete(workspace))
    {
        Err(
            "Finish the current change and obtain its registered verification on the final snapshot.",
        )
    } else if let Some(calls) = reply.turn.tool_requests_mut() {
        validate_batch(calls, ledger, run, workspace)
    } else {
        Ok(())
    };
    checked.map_err(|message| ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message: message.into(),
        usage,
        retry_after_ms: None,
    })
}

fn validate_batch(
    calls: &[ToolRequest],
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Result<(), &'static str> {
    let history = ledger.revision_history();
    let current = active(history).filter(|state| !state.complete(workspace));
    let (submitted, actions) = split_plan(calls)?;
    let selected = if let Some(plan) = submitted {
        validate_selection(plan, ledger, current.as_ref(), workspace)?;
        Some((plan, plan.gap.as_ref(), false))
    } else {
        current
            .as_ref()
            .map(|state| (state.plan, state.gap(), state.exhausted()))
    };
    let writes = planned_writes(actions);
    if writes.is_empty()
        && let Some(state) = current.as_ref()
    {
        reject_same_failed_check(actions, state, workspace)?;
    }
    if let Some((plan, gap, exhausted)) = selected {
        if submitted.is_none()
            && current
                .as_ref()
                .is_some_and(|state| state.workspace_changed_before_edit(workspace))
            && !writes.is_empty()
        {
            return Err(
                "The workspace changed after plan selection. Read current source and refresh the plan before editing.",
            );
        }
        let needs_diagnostic = current
            .as_ref()
            .is_some_and(|state| state.needs_diagnostic(workspace));
        validate_actions(actions, plan, gap, exhausted, needs_diagnostic)?;
    } else {
        validate_unplanned(ledger, actions, &writes)?;
    }
    let verification = selected
        .map(|(plan, ..)| plan.criterion_id.as_str())
        .or_else(|| single_check(ledger));
    if !writes.is_empty()
        && let Some(id) = verification
    {
        reserve_check(calls, run.budget.tools.saturating_sub(ledger.run_tools), id)?;
    }
    Ok(())
}

fn split_plan(
    calls: &[ToolRequest],
) -> Result<(Option<&ChangePlan>, &[ToolRequest]), &'static str> {
    let (submitted, actions) = match calls.split_first() {
        Some((
            ToolRequest {
                call:
                    ToolCall::PlanChange {
                        plan,
                        solution_step: None,
                    },
                ..
            },
            rest,
        )) => (Some(plan.as_ref()), rest),
        _ => (None, calls),
    };
    if actions
        .iter()
        .any(|request| matches!(request.call, ToolCall::PlanChange { .. }))
    {
        return Err("Submit a single plan_change as the first tool in a batch.");
    }
    Ok((submitted, actions))
}

pub(super) fn validate_unplanned(
    ledger: &Ledger,
    actions: &[ToolRequest],
    writes: &[(&str, bool)],
) -> Result<(), &'static str> {
    let history = ledger.revision_history();
    if !writes.is_empty() {
        if ledger.task.acceptance_criteria.is_empty() {
            return Err(
                "No acceptance check is registered. Ask the user for a check that can verify this change.",
            );
        }
        let simple = writes.len() == 1
            && !writes[0].1
            && ledger.task.acceptance_criteria.len() == 1
            && (!needs_plan(history) || recent_file_version(history, writes[0].0).is_some());
        if !simple {
            return Err(
                "Use plan_change before editing. Name the connected entry point, declared write paths and a registered check.",
            );
        }
    } else if !ledger.task.acceptance_criteria.is_empty()
        && needs_plan(history)
        && actions.iter().any(|request| discovery(&request.call))
    {
        return Err(
            "The opening exploration is complete. Select one behavior and a registered criterion with plan_change.",
        );
    }
    Ok(())
}

fn reject_same_failed_check(
    actions: &[ToolRequest],
    state: &Active<'_>,
    workspace: &Snapshot,
) -> Result<(), &'static str> {
    let repeated = actions.iter().any(|request| {
        matches!(&request.call, ToolCall::Verify { criterion_id } if criterion_id == &state.plan.criterion_id)
    });
    if repeated
        && let Some(prior) = check_receipt(state.progress, &state.plan.criterion_id)
        && prior.result.status == ToolStatus::Error
        && !behavior::environment_failure(prior)
        && prior
            .result
            .verification_evidence
            .as_deref()
            .is_some_and(|proof| {
                proof.before == *workspace && proof.after.as_ref() == Some(workspace)
            })
    {
        return Err(
            "The selected check already failed on this snapshot. Use its diagnostic and make a repair before rerunning.",
        );
    }
    Ok(())
}

pub(super) fn workspace_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\\')
        && Path::new(value).components().all(
            |part| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")),
        )
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
}

pub(super) fn recent_file_version<'a>(history: &'a [ToolExchange], path: &str) -> Option<&'a str> {
    history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions())
        .find_map(|entry| {
            entry
                .file_version()
                .filter(|(seen, _)| *seen == path)
                .map(|(_, digest)| digest)
                .or_else(|| {
                    entry
                        .confirmed_file_edits()
                        .iter()
                        .find(|change| {
                            change.path == path
                                && change.before.as_deref() != Some(change.after.as_str())
                        })
                        .map(|change| change.after.as_str())
                })
        })
}

pub(super) fn source_matches(
    history: &[ToolExchange],
    anchor: &crate::ports::SourceAnchor,
) -> bool {
    recent_file_version(history, &anchor.path) == Some(anchor.sha256.as_str())
        && history
            .iter()
            .rev()
            .take_while(|entry| !entry.invalidates_file_versions())
            .any(|entry| {
                matches!(entry.intent.call, ToolCall::ReadFile { .. })
                    && entry.file_version().is_some_and(|(path, digest)| {
                        path == anchor.path && digest == anchor.sha256
                    })
                    && numbered_lines(entry).any(|(_, code)| code.contains(&anchor.symbol))
            })
}

pub(super) fn numbered_lines(entry: &ToolExchange) -> impl Iterator<Item = (usize, &str)> {
    entry.result.output.lines().filter_map(|line| {
        let (number, code) = line.split_once(" | ")?;
        Some((number.parse().ok()?, code))
    })
}

fn gap_resolved(entry: &ToolExchange, gap: &SourceGap) -> bool {
    entry
        .file_version()
        .is_some_and(|(path, _)| path == gap.path)
        && matches!(entry.intent.call, ToolCall::ReadFile { .. })
        && numbered_lines(entry).any(|(number, code)| {
            (gap.start_line..=gap.end_line).contains(&number) && code.contains(&gap.symbol)
        })
}

fn validate_selection(
    plan: &ChangePlan,
    ledger: &Ledger,
    previous: Option<&Active<'_>>,
    workspace: &Snapshot,
) -> Result<(), &'static str> {
    let history = ledger.revision_history();
    let source = previous
        .filter(|state| state.workspace_changed_before_edit(workspace))
        .map_or_else(|| ledger.current_revision_source(), |state| state.progress);
    validate_definition(plan, ledger, source)?;
    if let Some(state) = previous
        && !state.workspace_changed_before_edit(workspace)
    {
        if !state.exhausted() {
            return Err(
                "Continue the current change. Resolve its gap or edit its declared paths and obtain its check receipt.",
            );
        }
        if state.plan.gap == plan.gap || recent_plan_count(history) >= 2 {
            return Err(
                "The original gap did not converge. Use one smaller verifiable change, or name the blocker without restarting discovery.",
            );
        }
    }
    Ok(())
}

pub(super) fn validate_definition(
    plan: &ChangePlan,
    ledger: &Ledger,
    source: &[ToolExchange],
) -> Result<(), &'static str> {
    if let Some((_, message)) = definition_errors(plan, ledger).next() {
        return Err(message);
    }
    validate_evidence(plan, source)
}

pub(super) fn definition_errors(
    plan: &ChangePlan,
    ledger: &Ledger,
) -> impl Iterator<Item = (&'static str, &'static str)> {
    let invalid_paths = plan.paths.is_empty()
        || plan.paths.len() > 6
        || plan.paths.iter().any(|path| !workspace_path(path))
        || plan.paths.iter().collect::<BTreeSet<_>>().len() != plan.paths.len();
    [
        (plan.behavior.trim().is_empty() || plan.behavior.len() > 512, "behavior",
            "Describe one observable behavior in at most 512 bytes."),
        (!workspace_path(&plan.entrypoint) || !plan.paths.contains(&plan.entrypoint), "entrypoint",
            "Select an existing workspace-relative file path from this step's paths and cited source."),
        (invalid_paths, "paths", "Provide one to six unique workspace-relative paths."),
        (ledger.task.criterion(&plan.criterion_id).is_none(), "criterion_id",
            "Select a registered criterion ID from the current task."),
        (plan.gap.as_ref().is_some_and(invalid_gap), "gap",
            "Declare one source gap with a concrete question, a literal and a range of at most 120 inclusive lines."),
    ].into_iter().filter_map(|(invalid, field, message)| invalid.then_some((field, message)))
}

fn invalid_gap(gap: &SourceGap) -> bool {
    !workspace_path(&gap.path)
        || gap.start_line == 0
        || gap.end_line < gap.start_line
        || gap.end_line - gap.start_line >= GAP_LINES
        || gap.question.trim().is_empty()
        || gap.question.len() > 512
        || gap.symbol.trim().is_empty()
        || gap.symbol.len() > 160
}

pub(super) fn solution_gap(plan: &ChangePlan, progress: &[ToolExchange]) -> Option<SourceGap> {
    plan.gap
        .as_ref()
        .filter(|gap| {
            last_edit(progress).is_none() && !progress.iter().any(|entry| gap_resolved(entry, gap))
        })
        .cloned()
}

pub(super) fn check_writes(
    plan: &ChangePlan,
    actions: &[ToolRequest],
    gap: Option<&SourceGap>,
    exhausted: bool,
    needs_diagnostic: bool,
    remaining: u64,
) -> Result<(), &'static str> {
    validate_actions(actions, plan, gap, exhausted, needs_diagnostic)?;
    reserve_check(actions, remaining, &plan.criterion_id)
}

pub(super) fn scoped_write(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::ApplyPatch { .. } | ToolCall::WriteFile { .. }
    )
}

pub(super) fn validate_evidence(
    plan: &ChangePlan,
    source: &[ToolExchange],
) -> Result<(), &'static str> {
    if plan.evidence.is_empty()
        || plan.evidence.len() > 6
        || !plan
            .evidence
            .iter()
            .any(|anchor| anchor.path == plan.entrypoint)
        || plan.evidence.iter().any(|anchor| {
            !workspace_path(&anchor.path)
                || anchor.symbol.trim().is_empty()
                || anchor.symbol.len() > 160
                || !source_matches(source, anchor)
        })
    {
        return Err(
            "Cite current read_file evidence. Include the entry-point path, SHA-256 and a literal shown in its numbered source.",
        );
    }
    Ok(())
}

fn recent_plan_count(history: &[ToolExchange]) -> usize {
    history
        .iter()
        .rev()
        .take_while(|entry| actual_changes(std::slice::from_ref(entry)).next().is_none())
        .filter(|entry| plan_record(entry).is_some())
        .count()
}

pub(super) fn planned_writes(calls: &[ToolRequest]) -> Vec<(&str, bool)> {
    calls
        .iter()
        .flat_map(|request| match &request.call {
            ToolCall::ApplyPatch { edits } => edits
                .iter()
                .map(|edit| (edit.path.as_str(), false))
                .collect(),
            ToolCall::WriteFile {
                path,
                expected_sha256,
                ..
            } => vec![(path.as_str(), expected_sha256.is_none())],
            _ => Vec::new(),
        })
        .collect()
}

pub(super) fn validate_actions(
    actions: &[ToolRequest],
    plan: &ChangePlan,
    gap: Option<&SourceGap>,
    exhausted: bool,
    needs_diagnostic: bool,
) -> Result<(), &'static str> {
    if exhausted {
        return Err(
            "The declared source gap remained open after two batches. Select a smaller plan or explain the blocker.",
        );
    }
    if let Some(gap) = gap {
        let valid = actions.len() <= 2 && actions.iter().all(|request| {
            matches!(&request.call, ToolCall::ReadFile { path, start_line: Some(start), end_line: Some(end) }
                if path == &gap.path && *start >= gap.start_line && *end <= gap.end_line && start <= end)
        });
        return valid
            .then_some(())
            .ok_or("Read only the declared missing source range before editing.");
    }
    let writes = planned_writes(actions);
    if writes
        .iter()
        .any(|(path, _)| !plan.paths.iter().any(|target| target == path))
    {
        return Err("A write falls outside the current change plan. Edit only the declared paths.");
    }
    if writes.iter().any(|(_, creates)| *creates)
        && !writes
            .iter()
            .any(|(path, creates)| *path == plan.entrypoint && !creates)
    {
        return Err(
            "Connect new files in the same batch by editing the declared existing entry point.",
        );
    }
    if actions.iter().any(|request| match &request.call {
        ToolCall::Search { .. } | ToolCall::ListFiles { .. } | ToolCall::RunCommand { .. } => true,
        ToolCall::ReadFile { path, start_line, end_line } => !needs_diagnostic || !plan.paths.contains(path)
            || !matches!((start_line, end_line), (Some(start), Some(end)) if start <= end && end - start < GAP_LINES),
        ToolCall::Verify { criterion_id } => !writes.is_empty() && criterion_id != &plan.criterion_id,
        _ => false,
    }) {
        return Err("Use the plan's scoped source, edit and check. Broad discovery or unrelated commands cannot advance this change.");
    }
    Ok(())
}

pub(super) fn reserve_check(
    calls: &[ToolRequest],
    remaining: u64,
    id: &str,
) -> Result<(), &'static str> {
    let Some(last_write) = calls.iter().rposition(|request| {
        matches!(
            request.call,
            ToolCall::ApplyPatch { .. } | ToolCall::WriteFile { .. }
        )
    }) else {
        return Ok(());
    };
    if calls[..last_write]
        .iter()
        .any(|request| matches!(request.call, ToolCall::Verify { .. }))
    {
        return Err(
            "Place the chosen check after the edits so it verifies their resulting snapshot.",
        );
    }
    let inline = calls[last_write + 1..].iter().any(
        |request| matches!(&request.call, ToolCall::Verify { criterion_id } if criterion_id == id),
    );
    (calls.len() as u64 + u64::from(!inline) <= remaining)
        .then_some(())
        .ok_or("The edit batch must leave one local tool slot for its registered check.")
}

pub(super) fn single_check(ledger: &Ledger) -> Option<&str> {
    match ledger.task.acceptance_criteria.as_slice() {
        [check] => Some(check.id.as_str()),
        _ => None,
    }
}

pub(super) fn record_selection(workspace: Result<Snapshot, String>) -> ToolResult {
    match workspace {
        Ok(snapshot) => ToolResult::new(ToolStatus::Ok, serde_json::json!(snapshot).to_string()),
        Err(error) => ToolResult::new(ToolStatus::Error, error),
    }
}

pub(super) fn last_edit(history: &[ToolExchange]) -> Option<usize> {
    history
        .iter()
        .rposition(|entry| actual_changes(std::slice::from_ref(entry)).next().is_some())
}

fn connected(state: &Active<'_>) -> bool {
    let created = actual_changes(state.progress).any(|edit| edit.before.is_none());
    !created
        || actual_changes(state.progress)
            .any(|edit| edit.path == state.plan.entrypoint && edit.before.is_some())
}

/// Run before the model-budget stop so the last model turn can still be verified.
pub(super) fn next_check(ledger: &Ledger, run: &Run) -> Option<ToolCall> {
    if !run.profile.uses_change_plan()
        || ledger.pending.is_some()
        || ledger.pending_batch.is_some()
        || ledger.run_tools >= run.budget.tools
    {
        return None;
    }
    let history = ledger.revision_history();
    let planned = active(history);
    let (history, id) = planned.as_ref().map_or_else(
        || single_check(ledger).map(|id| (history, id)),
        |state| Some((state.progress, state.plan.criterion_id.as_str())),
    )?;
    let last_write = last_edit(history)?;
    let unsettled_write = history[last_write + 1..].iter().any(|entry| {
        matches!(
            entry.result.status,
            ToolStatus::Uncertain | ToolStatus::Conflict
        )
    });
    if unsettled_write || planned.is_some_and(|state| !connected(&state)) {
        return None;
    }
    if let Some(prior) = check_receipt(history, id)
        && (history[last_write + 1..]
            .iter()
            .any(|entry| std::ptr::eq(entry, prior))
            || behavior::environment_failure(prior))
    {
        return None;
    }
    Some(ToolCall::Verify {
        criterion_id: id.into(),
    })
}

pub(super) fn failure_feedback(ledger: &Ledger, workspace: &Snapshot) -> Option<String> {
    let history = ledger.revision_history();
    let state = active(history);
    let id = state
        .as_ref()
        .map(|plan| plan.plan.criterion_id.as_str())
        .or_else(|| single_check(ledger))?;
    let check = ledger.task.criterion(id)?;
    let relevant = state.as_ref().map_or(history, |plan| plan.progress);
    let receipt = check_receipt(relevant, id)?;
    behavior::feedback_for(ledger, relevant, check, receipt, workspace)
}
