//! Check a submitted plan against the task contract and authoritative receipts.
use std::collections::BTreeSet;

use crate::{
    event::Ledger,
    ports::{ToolCall, ToolStatus},
    solution::{BehaviorCheck, Solution, SourceEvidence, Step},
};

use super::{Run, behavior, change_plan, state::State};

fn known_source(ledger: &Ledger, evidence: &SourceEvidence) -> bool {
    let source = ledger.current_revision_source();
    let anchor = evidence.anchor();
    source.iter().any(|entry| {
        entry.intent.execution_id == evidence.read_execution_id
            && matches!(entry.intent.call, ToolCall::ReadFile { .. })
            && entry.file_version() == Some((evidence.path.as_str(), evidence.sha256.as_str()))
            && change_plan::numbered_lines(entry).any(|(_, code)| code.contains(&evidence.symbol))
    }) && change_plan::source_matches(source, &anchor)
}

/// Rebind older anchors after a planned edit, using a successful read of the current version.
fn required_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 4096
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    ids.into_iter()
        .all(|id| required_text(id) && seen.insert(id))
}

pub(super) fn validate_submission(
    solution: &Solution,
    ledger: &Ledger,
    run: &Run,
    state: Option<&State<'_>>,
) -> Result<(), String> {
    validate_revision(solution, state, ledger)?;
    let problem = &solution.problem;
    let approach = &solution.approach;
    if !required_text(&problem.current)
        || !(1..=16).contains(&problem.expected.len())
        || problem
            .expected
            .iter()
            .any(|item| !required_text(&item.observation))
        || !unique(problem.expected.iter().map(|item| item.id.as_str()))
        || problem.constraints.len() > 16
        || !problem.constraints.iter().all(|text| required_text(text))
    {
        return Err("Define the current problem and distinct observable expected results.".into());
    }
    if !required_text(&approach.flow)
        || !required_text(&approach.failure_handling)
        || !(1..=12).contains(&approach.invariants.len())
        || !approach.invariants.iter().all(|text| required_text(text))
        || approach
            .tradeoff
            .as_ref()
            .is_some_and(|text| !required_text(text))
    {
        return Err("Document the flow, invariants and handling of failure in approach.".into());
    }
    if !(1..=24).contains(&solution.evidence.len())
        || !unique(solution.evidence.iter().map(|source| source.id.as_str()))
    {
        return Err("Provide distinct source evidence IDs.".into());
    }
    if let Some(source) = solution
        .evidence
        .iter()
        .find(|source| !required_text(&source.finding) || !known_source(ledger, source))
    {
        return Err(format!(
            "Evidence {:?} needs a current successful read of {:?}, exact SHA-256, literal anchor and finding.",
            source.id, source.path
        ));
    }
    if !(1..=12).contains(&solution.steps.len())
        || !unique(solution.steps.iter().map(|step| step.id.as_str()))
    {
        return Err("Provide ordered steps with distinct IDs.".into());
    }
    for step in &solution.steps {
        validate_step(step, solution, ledger, run)?;
    }
    let wired = |id: &str| {
        solution
            .steps
            .iter()
            .any(|step| step.covers.iter().any(|covered| covered == id))
    };
    let already_implemented = |id: &str| {
        state.is_some_and(|state| state.completed_outcomes().any(|covered| covered == id))
    };
    if let Some(item) = problem
        .expected
        .iter()
        .find(|item| !wired(&item.id) && !already_implemented(&item.id))
    {
        return Err(format!(
            "Observable outcome {:?} does not have a remaining step.",
            item.id
        ));
    }
    Ok(())
}

fn validate_revision(
    solution: &Solution,
    state: Option<&State<'_>>,
    ledger: &Ledger,
) -> Result<(), String> {
    let (Some(revision), Some(state)) = (&solution.revision_of, state) else {
        return if solution.revision_of.is_none() && state.is_none() {
            Ok(())
        } else {
            Err("Revisions must name the current accepted solution ID and version.".into())
        };
    };
    if revision.solution_id != state.accepted.receipt.solution_id
        || revision.version != state.accepted.receipt.version
        || !required_text(&revision.reason)
        || !(1..=8).contains(&revision.receipt_ids.len())
        || !unique(revision.receipt_ids.iter().map(String::as_str))
    {
        return Err(
            "Provide the current solution binding, reason and distinct contradictory receipt IDs."
                .into(),
        );
    }
    if solution.problem.expected != state.accepted.solution.problem.expected
        || solution.problem.constraints != state.accepted.solution.problem.constraints
    {
        return Err("Keep the same expected outcomes and task constraints when revising the implementation.".into());
    }
    let prior_ids = state
        .accepted
        .solution
        .revision_of
        .as_ref()
        .map(|prior| prior.receipt_ids.as_slice())
        .unwrap_or_default();
    for id in &revision.receipt_ids {
        let Some(entry) = state
            .accepted
            .history
            .iter()
            .find(|entry| entry.intent.execution_id == *id)
        else {
            return Err(format!(
                "Revision evidence {id:?} must come from work after the current solution was accepted."
            ));
        };
        let failure = entry.result.status == ToolStatus::Error
            && matches!(
                entry.intent.call,
                ToolCall::Verify { .. } | ToolCall::VerifyCommand { .. }
            )
            && !behavior::environment_failure(entry);
        let source = solution
            .evidence
            .iter()
            .any(|source| &source.read_execution_id == id && known_source(ledger, source))
            && state
                .accepted
                .solution
                .evidence
                .iter()
                .all(|prior| prior.read_execution_id != *id);
        if prior_ids.contains(id) || (!failure && !source) {
            return Err(format!(
                "Revision evidence {id:?} must be a failed check or a new, cited source read."
            ));
        }
    }
    Ok(())
}

fn validate_step(
    step: &Step,
    solution: &Solution,
    ledger: &Ledger,
    run: &Run,
) -> Result<(), String> {
    if step.covers.is_empty()
        || !unique(step.covers.iter().map(String::as_str))
        || step
            .covers
            .iter()
            .any(|id| !solution.problem.expected.iter().any(|item| &item.id == id))
    {
        return Err(format!(
            "Step {:?} must cover a defined observable result.",
            step.id
        ));
    }
    let anchors = step
        .evidence_ids
        .iter()
        .map(|id| {
            solution
                .evidence
                .iter()
                .find(|source| &source.id == id)
                .map(SourceEvidence::anchor)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| format!("Step {:?} refers to unknown evidence.", step.id))?;
    let plan = step.change_plan(anchors);
    change_plan::validate_definition(&plan, ledger, ledger.current_revision_source())
        .map_err(|msg| format!("Step {:?}: {msg}", step.id))?;
    if let Some(check) = &step.behavior_check {
        let permitted = match check {
            BehaviorCheck::Registered { criterion_id, .. } => {
                ledger.task.criterion(criterion_id).is_some()
            }
            BehaviorCheck::AuthorizedCommand { argv, .. } => ledger
                .task
                .allowed_commands
                .iter()
                .chain(&run.granted_commands)
                .any(|allowed| allowed == argv),
        };
        if !permitted || !required_text(check.expected_signal()) {
            return Err(format!(
                "Step {:?} needs a registered criterion or exact authorized argv and an expected behavior signal.",
                step.id
            ));
        }
    }
    Ok(())
}
