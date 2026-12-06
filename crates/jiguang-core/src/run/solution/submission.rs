//! Check a submitted plan against the task contract and authoritative receipts.
use std::collections::BTreeSet;

use crate::{
    event::Ledger,
    ports::{ChangePlan, SourceAnchor, ToolCall, ToolExchange, ToolStatus},
    solution::{BehaviorCheck, Solution, Step},
};

use super::{Run, behavior, change_plan, evidence, state::State};

fn required_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 4096
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    ids.into_iter()
        .all(|id| required_text(id) && seen.insert(id))
}

pub(super) fn validate_submission(
    solution: &mut Solution,
    ledger: &Ledger,
    run: &Run,
    state: Option<&State<'_>>,
) -> Result<(), String> {
    validate_contract(solution)?;
    let (anchors, evidence_issues) = bind_evidence(solution, ledger);
    let step_issues = solution
        .steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            step_errors(step, solution, &anchors, ledger, run)
                .into_iter()
                .map(move |(field, message)| format!("solution.steps[{index}].{field}: {message}"))
        })
        .collect::<Vec<_>>();
    if !evidence_issues.is_empty() || !step_issues.is_empty() {
        return Err(submission_feedback(&evidence_issues, &step_issues));
    }
    validate_revision(solution, state, ledger)?;
    validate_outcomes(solution, state)?;
    for (source, anchor) in solution.evidence.iter_mut().zip(anchors) {
        let anchor = anchor.ok_or("The solution contains an unbound read receipt.")?;
        source.path = Some(anchor.path);
        source.sha256 = Some(anchor.sha256);
    }
    Ok(())
}

fn validate_contract(solution: &Solution) -> Result<(), String> {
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
    if !(1..=12).contains(&solution.steps.len())
        || !unique(solution.steps.iter().map(|step| step.id.as_str()))
    {
        return Err("Provide ordered steps with distinct IDs.".into());
    }
    Ok(())
}

fn validate_outcomes(solution: &Solution, state: Option<&State<'_>>) -> Result<(), String> {
    let wired = |id: &str| {
        solution
            .steps
            .iter()
            .any(|step| step.covers.iter().any(|covered| covered == id))
    };
    let already_implemented = |id: &str| {
        state.is_some_and(|state| state.completed_outcomes().any(|covered| covered == id))
    };
    if let Some(item) = solution
        .problem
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

fn bind_evidence(solution: &Solution, ledger: &Ledger) -> (Vec<Option<SourceAnchor>>, Vec<String>) {
    let mut issues = Vec::new();
    let anchors = solution.evidence.iter().enumerate().map(|(index, source)| {
        let anchor = evidence::bind(ledger, source).map_err(|(field, message)| {
            issues.push(format!("solution.evidence[{index}].{field}: {message}"));
        }).ok();
        if !required_text(&source.finding) {
            issues.push(format!("solution.evidence[{index}].finding: Describe what this source establishes in 1–4096 bytes."));
        }
        anchor
    }).collect();
    (anchors, issues)
}

fn submission_feedback(evidence: &[String], steps: &[String]) -> String {
    // Reserve room for both kinds even when one evidence list has many bad citations.
    let mut lines = Vec::new();
    for index in 0..2 {
        lines.extend(evidence.get(index).map(String::as_str));
        lines.extend(steps.get(index).map(String::as_str));
    }
    let mut message = lines.join("\n");
    let remaining = evidence.len() + steps.len() - lines.len();
    if remaining > 0 {
        message.push_str(&format!("\n{remaining} more diagnostics remain."));
    }
    message.push_str("\nKeep the other fields and resubmit the complete solution.");
    message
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
        let source = solution.evidence.iter().any(|source| {
            &source.read_execution_id == id && evidence::bind(ledger, source).is_ok()
        }) && state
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

fn step_errors(
    step: &Step,
    solution: &Solution,
    anchors: &[Option<SourceAnchor>],
    ledger: &Ledger,
    run: &Run,
) -> Vec<(&'static str, String)> {
    let mut issues = Vec::new();
    let cited = step
        .evidence_ids
        .iter()
        .map(|id| solution.evidence.iter().position(|source| &source.id == id))
        .collect::<Option<Vec<_>>>();
    let plan = step.change_plan(
        cited
            .iter()
            .flatten()
            .filter_map(|index| anchors[*index].clone())
            .collect(),
    );
    let mut invalid_entrypoint = false;
    for (field, message) in change_plan::definition_errors(&plan, ledger) {
        invalid_entrypoint |= field == "entrypoint";
        issues.push((
            field,
            if field == "entrypoint" {
                entrypoint_feedback(&plan, message)
            } else {
                message.into()
            },
        ));
    }
    if step.covers.is_empty()
        || !unique(step.covers.iter().map(String::as_str))
        || step
            .covers
            .iter()
            .any(|id| !solution.problem.expected.iter().any(|item| &item.id == id))
    {
        issues.push((
            "covers",
            "Select distinct IDs of defined observable results.".into(),
        ));
    }
    if let Some((field, message)) = step_evidence_error(
        step,
        &plan,
        cited.is_some(),
        invalid_entrypoint,
        ledger.current_revision_source(),
    ) {
        issues.push((field, message));
    }
    issues.extend(behavior_check_errors(step, ledger, run));
    issues
}

fn step_evidence_error(
    step: &Step,
    plan: &ChangePlan,
    all_ids_known: bool,
    invalid_entrypoint: bool,
    source: &[ToolExchange],
) -> Option<(&'static str, String)> {
    if !all_ids_known || !(1..=6).contains(&step.evidence_ids.len()) {
        return Some((
            "evidence_ids",
            "Cite one to six IDs from solution.evidence.".into(),
        ));
    }
    if plan.evidence.len() != step.evidence_ids.len() || invalid_entrypoint {
        // Existing errors already explain why the source path cannot be checked.
        return None;
    }
    if !plan
        .evidence
        .iter()
        .any(|anchor| anchor.path == plan.entrypoint)
    {
        return Some((
            "entrypoint",
            entrypoint_feedback(
                plan,
                "The entry-point file needs a current citation in this step.",
            ),
        ));
    }
    change_plan::validate_evidence(plan, source)
        .err()
        .map(|message| ("evidence_ids", message.into()))
}

fn entrypoint_feedback(plan: &ChangePlan, message: &str) -> String {
    let paths = plan
        .evidence
        .iter()
        .map(|anchor| &anchor.path)
        .filter(|path| plan.paths.contains(path) && change_plan::workspace_path(path))
        .collect::<BTreeSet<_>>();
    let candidates = serde_json::json!(paths).to_string();
    if paths.is_empty() || candidates.len() > 180 {
        return message.into();
    }
    format!("{message} Entry-point candidates: {candidates}")
}

fn behavior_check_errors(step: &Step, ledger: &Ledger, run: &Run) -> Vec<(&'static str, String)> {
    let Some(check) = &step.behavior_check else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    match check {
        BehaviorCheck::Registered { criterion_id, .. }
            if ledger.task.criterion(criterion_id).is_none() =>
        {
            issues.push((
                "behavior_check.criterion_id",
                "Select a registered criterion ID.".into(),
            ));
        }
        BehaviorCheck::AuthorizedCommand { argv, .. }
            if !ledger
                .task
                .allowed_commands
                .iter()
                .chain(&run.granted_commands)
                .any(|allowed| allowed == argv) =>
        {
            issues.push(("behavior_check.argv", "Use exact authorized argv.".into()));
        }
        _ => {}
    }
    if !required_text(check.expected_signal()) {
        issues.push((
            "behavior_check.expected_signal",
            "Describe an observable expected signal.".into(),
        ));
    }
    issues
}
