//! Check a submitted plan against the task contract and authoritative receipts.
use std::collections::BTreeSet;

use crate::{
    event::Ledger,
    ports::{ChangePlan, SourceAnchor, ToolCall, ToolExchange, ToolStatus},
    solution::{BehaviorCheck, Expected, Revision, Solution, Step},
    tool_validation::{DiagnosticCode, ToolDiagnostic},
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
) -> Result<(), Vec<ToolDiagnostic>> {
    let mut contract_issues = revision_issues(solution, state, ledger);
    if let Err(message) = validate_contract(solution) {
        contract_issues.extend(issue("solution", message));
        return Err(contract_issues);
    }
    let (anchors, evidence_issues) = bind_evidence(solution, ledger);
    let expected = state.map_or(solution.problem.expected.as_slice(), |state| {
        &state.accepted.solution.problem.expected
    });
    let step_issues = solution
        .steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            step_errors(step, solution, expected, &anchors, ledger, run, index)
                .into_iter()
                .map(move |(field, message)| {
                    ToolDiagnostic::new(
                        DiagnosticCode::InvalidSolutionField,
                        format!("solution.steps[{index}].{field}"),
                        message,
                    )
                })
        })
        .collect::<Vec<_>>();
    if !contract_issues
        .iter()
        .any(|issue| issue.field == "solution.problem.expected")
        && let Err(message) = validate_outcomes(solution, state)
    {
        contract_issues.extend(issue("solution.problem.expected", message));
    }
    let issues = interleave(contract_issues, interleave(evidence_issues, step_issues));
    if !issues.is_empty() {
        return Err(issues);
    }
    for (source, anchor) in solution.evidence.iter_mut().zip(anchors) {
        let anchor = anchor.ok_or_else(|| {
            issue(
                "solution.evidence",
                "The solution contains an unbound read receipt.",
            )
        })?;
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

fn issue(field: &str, message: impl Into<String>) -> Vec<ToolDiagnostic> {
    vec![ToolDiagnostic::new(
        DiagnosticCode::InvalidSolutionField,
        field,
        message,
    )]
}

fn bind_evidence(
    solution: &Solution,
    ledger: &Ledger,
) -> (Vec<Option<SourceAnchor>>, Vec<ToolDiagnostic>) {
    let mut issues = Vec::new();
    let anchors = solution
        .evidence
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let anchor = evidence::bind_diagnostic(ledger, source, index)
                .map_err(|issue| issues.push(issue))
                .ok();
            if !required_text(&source.finding) {
                issues.push(ToolDiagnostic::new(
                    DiagnosticCode::InvalidSolutionField,
                    format!("solution.evidence[{index}].finding"),
                    "Describe what this source establishes in 1–4096 bytes.",
                ));
            }
            anchor
        })
        .collect();
    (anchors, issues)
}

fn interleave(first: Vec<ToolDiagnostic>, second: Vec<ToolDiagnostic>) -> Vec<ToolDiagnostic> {
    // Keep both kinds visible even if the result projection limits display.
    let mut first = first.into_iter();
    let mut second = second.into_iter();
    let mut issues = Vec::new();
    loop {
        let pair = [first.next(), second.next()];
        if pair.iter().all(Option::is_none) {
            return issues;
        }
        issues.extend(pair.into_iter().flatten());
    }
}

fn revision_issues(
    solution: &Solution,
    state: Option<&State<'_>>,
    ledger: &Ledger,
) -> Vec<ToolDiagnostic> {
    let Some(state) = state else {
        return solution.revision_of.as_ref().map_or_else(Vec::new, |_| {
            issue(
                "solution.revision_of",
                "No accepted solution exists for this task revision.",
            )
        });
    };
    let mut issues = Vec::new();
    let binding = &state.accepted.receipt;
    if solution.problem.expected != state.accepted.solution.problem.expected {
        issues.extend(issue(
            "solution.problem.expected",
            format!(
                "Copy the expected outcomes, in order, from accepted solution {} version {}.",
                binding.solution_id, binding.version,
            ),
        ));
    }
    if solution.problem.constraints != state.accepted.solution.problem.constraints {
        issues.extend(issue(
            "solution.problem.constraints",
            format!(
                "Copy the constraints, in order, from accepted solution {} version {}.",
                binding.solution_id, binding.version,
            ),
        ));
    }
    match &solution.revision_of {
        Some(revision) => issues.extend(revision_binding_issues(solution, revision, state, ledger)),
        None => issues.extend(issue("solution.revision_of", format!(
            "Name the accepted solution {} version {} and cite the new evidence for revising it.",
            binding.solution_id, binding.version,
        ))),
    }
    issues
}

fn revision_binding_issues(
    solution: &Solution,
    revision: &Revision,
    state: &State<'_>,
    ledger: &Ledger,
) -> Vec<ToolDiagnostic> {
    let mut issues = Vec::new();
    let binding = &state.accepted.receipt;
    if revision.solution_id != binding.solution_id {
        issues.extend(issue(
            "solution.revision_of.solution_id",
            format!("Use {:?}.", binding.solution_id),
        ));
    }
    if revision.version != binding.version {
        issues.extend(issue(
            "solution.revision_of.version",
            format!("Use {}.", binding.version),
        ));
    }
    if !required_text(&revision.reason) {
        issues.extend(issue(
            "solution.revision_of.reason",
            "Explain what contradicted the accepted solution.",
        ));
    }
    if !(1..=8).contains(&revision.receipt_ids.len())
        || !unique(revision.receipt_ids.iter().map(String::as_str))
    {
        issues.extend(issue(
            "solution.revision_of.receipt_ids",
            "Provide 1–8 distinct contradictory receipt IDs.",
        ));
    } else {
        issues.extend(revision_receipt_issues(solution, revision, state, ledger));
    }
    issues
}

fn revision_receipt_issues(
    solution: &Solution,
    revision: &Revision,
    state: &State<'_>,
    ledger: &Ledger,
) -> Vec<ToolDiagnostic> {
    let prior_ids = state
        .accepted
        .solution
        .revision_of
        .as_ref()
        .map(|prior| prior.receipt_ids.as_slice())
        .unwrap_or_default();
    revision.receipt_ids.iter().enumerate().filter_map(|(index, id)| {
        let entry = state
            .accepted
            .history
            .iter()
            .find(|entry| entry.intent.execution_id == *id);
        let failure = entry.is_some_and(|entry| entry.result.status == ToolStatus::Error
            && matches!(entry.intent.call, ToolCall::Verify { .. } | ToolCall::VerifyCommand { .. })
            && !behavior::environment_failure(entry));
        let source = solution.evidence.iter().any(|source| {
            &source.read_execution_id == id && evidence::bind(ledger, source).is_ok()
        }) && state
            .accepted
            .solution
            .evidence
            .iter()
            .all(|prior| prior.read_execution_id != *id);
        (entry.is_none() || prior_ids.contains(id) || (!failure && !source)).then(|| {
            ToolDiagnostic::new(
                DiagnosticCode::InvalidSolutionField,
                format!("solution.revision_of.receipt_ids[{index}]"),
                format!("{id:?} must be a failed check or a new, cited source read after the current solution was accepted."),
            )
        })
    }).collect()
}

fn step_errors(
    step: &Step,
    solution: &Solution,
    expected: &[Expected],
    anchors: &[Option<SourceAnchor>],
    ledger: &Ledger,
    run: &Run,
    step_index: usize,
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
    if !unique(step.required_edits.iter().map(String::as_str))
        || !step
            .required_edits
            .iter()
            .all(|path| step.paths.contains(path))
    {
        issues.push(("required_edits", "List distinct paths already in this step's paths. Include only the files that must actually change before verification.".into()));
    }
    if step.covers.is_empty()
        || !unique(step.covers.iter().map(String::as_str))
        || step
            .covers
            .iter()
            .any(|id| !expected.iter().any(|item| &item.id == id))
    {
        issues.push((
            "covers",
            format!(
                "Select distinct observable outcome IDs from {:?}.",
                expected
                    .iter()
                    .map(|outcome| outcome.id.as_str())
                    .collect::<Vec<_>>()
            ),
        ));
    }
    let deferred = run.profile == crate::profile::ProfileId::Adaptive
        && step_index > 0
        && step.evidence_ids.is_empty();
    if !deferred
        && let Some((field, message)) = step_evidence_error(
            step,
            &plan,
            cited.is_some(),
            invalid_entrypoint,
            ledger.current_revision_source(),
        )
    {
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
