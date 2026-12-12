use std::{collections::HashMap, fmt, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    ports::{
        Artifact, Effect, Snapshot, ToolCall, ToolExchange, ToolResult, ToolStatus,
        VerificationEvidence,
    },
    task::{AcceptanceCriterion, Task},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedCheck {
    pub criterion_id: String,
    pub argv: Vec<String>,
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub evidence: Option<Box<VerificationEvidence>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    NotRun,
    Failed,
    TaskRevised,
    CommandMismatch,
    WorkspaceChanged,
    EvidenceUnavailable,
}

impl fmt::Display for MissingReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotRun => "the registered check has not run",
            Self::Failed => "the last attempt did not pass",
            Self::TaskRevised => "the evidence was recorded for an earlier task revision",
            Self::CommandMismatch => "the executed command does not match the registered check",
            Self::WorkspaceChanged => "the evidence no longer applies to the workspace",
            Self::EvidenceUnavailable => {
                "the run has no complete evidence for the current workspace"
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingCheck {
    pub criterion_id: String,
    pub reason: MissingReason,
}

#[derive(Default)]
pub(crate) struct CloseoutRetries {
    fewest_missing: Option<usize>,
    feedback_sent: u8,
}

impl CloseoutRetries {
    /// Give a new allowance only when the assessed workspace has fewer missing checks
    /// than any previous proposal in this run. Alternating failures cannot reset it.
    pub(crate) fn allow_feedback(&mut self, missing_checks: usize) -> bool {
        if self.fewest_missing.is_none_or(|best| missing_checks < best) {
            self.fewest_missing = Some(missing_checks);
            self.feedback_sent = 0;
        }
        if self.feedback_sent == 2 {
            return false;
        }
        self.feedback_sent += 1;
        true
    }
}

pub fn missing(task: &Task, history: &[ToolExchange], snapshot: &Snapshot) -> Vec<String> {
    gaps(task, history, snapshot)
        .into_iter()
        .map(|check| check.criterion_id)
        .collect()
}

pub fn gaps(task: &Task, history: &[ToolExchange], snapshot: &Snapshot) -> Vec<MissingCheck> {
    assessments(task, history, snapshot)
        .filter_map(|(check, assessment)| {
            assessment.result.err().map(|reason| MissingCheck {
                criterion_id: check.id.clone(),
                reason,
            })
        })
        .collect()
}

pub(crate) fn verified(
    task: &Task,
    history: &[ToolExchange],
    snapshot: &Snapshot,
) -> Vec<VerifiedCheck> {
    assessments(task, history, snapshot)
        .filter_map(|(check, assessment)| {
            assessment.result.ok().map(|result| VerifiedCheck {
                criterion_id: check.id.clone(),
                argv: check.argv.clone(),
                artifacts: result.artifacts.clone(),
                evidence: result.verification_evidence.clone(),
            })
        })
        .collect()
}

pub(crate) enum CloseoutCheck<'a> {
    Verify(&'a str),
    Inspect(&'a ToolExchange),
}

pub(crate) fn closeout_checks<'a>(
    task: &'a Task,
    history: &'a [ToolExchange],
    snapshot: &'a Snapshot,
) -> impl Iterator<Item = CloseoutCheck<'a>> {
    assessments(task, history, snapshot).filter_map(|(check, assessment)| {
        assessment.result.err()?;
        match assessment.current_attempt {
            Some(attempt) => Some(CloseoutCheck::Inspect(attempt)),
            None if check
                .after_write
                .as_deref()
                .is_none_or(|path| wrote_path(history, Path::new(path))) =>
            {
                Some(CloseoutCheck::Verify(&check.id))
            }
            None => None,
        }
    })
}

/// Passing checks cannot establish that a refused edit ran. Resolve it only
/// with later effective writes, including ones recovered after an interruption.
pub(crate) fn unresolved_edit(history: &[ToolExchange]) -> bool {
    let mut changed = std::collections::HashSet::new();
    let observed: std::collections::HashSet<_> = history
        .iter()
        .filter_map(|x| x.file_version().map(|(path, _)| path))
        .collect();
    for entry in history.iter().rev() {
        changed.extend(
            entry
                .confirmed_file_edits()
                .iter()
                .filter(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
                .map(|edit| edit.path.as_str()),
        );
        if !matches!(
            entry.result.status,
            ToolStatus::Error | ToolStatus::Conflict
        ) {
            continue;
        }
        let call = &entry.intent.call;
        let name = match call {
            ToolCall::RejectedCall { name, .. } => name.as_str(),
            _ => call.wire_name(),
        };
        if crate::tool_validation::source_write(name)
            && (changed.is_empty()
                || missing_target(call, |p| observed.contains(p) && !changed.contains(p)))
        {
            return true;
        }
    }
    false
}

// A successful change in a caller cannot initialize a missing implementation.
// Only bind paths we actually observed, so a corrected typo can still converge.
fn missing_target(call: &ToolCall, missing: impl Fn(&str) -> bool) -> bool {
    match call {
        ToolCall::RejectedCall { arguments, .. } => {
            let Ok(args) = serde_json::from_str::<serde_json::Value>(arguments) else {
                return false;
            };
            std::iter::once(&args)
                .chain(args["edits"].as_array().into_iter().flatten())
                .filter_map(|arg| arg["path"].as_str())
                .any(missing)
        }
        ToolCall::WriteFile { path, .. } | ToolCall::EditFile { path, .. } => missing(path),
        ToolCall::ApplyPatch { edits } => edits.iter().any(|e| missing(&e.path)),
        _ => false,
    }
}

pub(crate) fn wrote_path(history: &[ToolExchange], path: &Path) -> bool {
    history
        .iter()
        .flat_map(ToolExchange::confirmed_file_edits)
        .any(|change| {
            Path::new(&change.path) == path
                && change.before.as_deref() != Some(change.after.as_str())
        })
}

pub(crate) struct Assessment<'a> {
    pub(crate) result: Result<&'a ToolResult, MissingReason>,
    pub(crate) latest_attempt: Option<&'a ToolExchange>,
    pub(crate) current_attempt: Option<&'a ToolExchange>,
}

pub(crate) fn assessments<'a, 's>(
    task: &'a Task,
    history: &'a [ToolExchange],
    snapshot: &'s Snapshot,
) -> impl Iterator<Item = (&'a AcceptanceCriterion, Assessment<'a>)> + use<'a, 's> {
    let mut latest = HashMap::new();
    let mut invalidated_after = 0;
    for (index, exchange) in history.iter().enumerate() {
        if exchange.result.status == ToolStatus::Skipped {
            continue;
        }
        if invalidates_checks(exchange) {
            invalidated_after = index;
        }
        if let ToolCall::Verify { criterion_id } = &exchange.intent.call {
            latest.insert(criterion_id.as_str(), (index, exchange));
        }
    }
    task.acceptance_criteria.iter().map(move |check| {
        let assessment = latest.get(check.id.as_str()).map_or(
            Assessment {
                result: Err(MissingReason::NotRun),
                latest_attempt: None,
                current_attempt: None,
            },
            |&(index, exchange)| {
                assess(
                    check,
                    task.revision,
                    exchange,
                    snapshot,
                    index < invalidated_after,
                )
            },
        );
        (check, assessment)
    })
}

pub(crate) fn invalidates_checks(exchange: &ToolExchange) -> bool {
    exchange.result.status != ToolStatus::Skipped
        && (exchange.result.status == ToolStatus::Uncertain
            || matches!(exchange.intent.effect, Effect::Files(_))
            || matches!(
                (&exchange.intent.call, &exchange.intent.effect),
                (ToolCall::RunCommand { .. }, Effect::Command)
            )
            || exchange
                .result
                .verification_evidence
                .as_ref()
                .is_some_and(|proof| proof.after.as_ref() != Some(&proof.before)))
}

fn assess<'a>(
    check: &AcceptanceCriterion,
    revision: u64,
    exchange: &'a ToolExchange,
    snapshot: &Snapshot,
    invalidated: bool,
) -> Assessment<'a> {
    let proof = exchange.result.verification_evidence.as_deref();
    // A failure without proof can still need attention, but a later write or command
    // retires it. A check that changed this snapshot cannot be blindly repeated.
    let current_attempt = (!invalidated
        && proof.is_none_or(|proof| {
            proof.task_revision == revision
                && proof.criterion_id == check.id
                && proof.argv == check.argv
                && (proof.before == *snapshot || proof.after.as_ref() == Some(snapshot))
        }))
    .then_some(exchange);
    Assessment {
        result: assess_receipt(check, revision, exchange, snapshot, invalidated),
        latest_attempt: Some(exchange),
        current_attempt,
    }
}

pub(crate) fn assess_receipt<'a>(
    check: &AcceptanceCriterion,
    revision: u64,
    exchange: &'a ToolExchange,
    snapshot: &Snapshot,
    invalidated: bool,
) -> Result<&'a ToolResult, MissingReason> {
    let result = &exchange.result;
    let proof = result.verification_evidence.as_ref().ok_or({
        if result.status == ToolStatus::Error {
            MissingReason::Failed
        } else {
            MissingReason::EvidenceUnavailable
        }
    })?;
    if proof.task_revision != revision {
        return Err(MissingReason::TaskRevised);
    }
    if proof.criterion_id != check.id
        || proof.argv != check.argv
        || exchange.intent.effect != Effect::Command
    {
        return Err(MissingReason::CommandMismatch);
    }
    assess_current_result(result, proof, snapshot, invalidated)?;
    if !proof.proves_named_test(check) || !isolation_satisfied(check, proof) {
        return Err(MissingReason::EvidenceUnavailable);
    }
    Ok(result)
}

fn assess_current_result(
    result: &ToolResult,
    proof: &VerificationEvidence,
    snapshot: &Snapshot,
    invalidated: bool,
) -> Result<(), MissingReason> {
    if proof.after.is_none() {
        return Err(MissingReason::EvidenceUnavailable);
    }
    if invalidated || proof.before != *snapshot || proof.after.as_ref() != Some(snapshot) {
        return Err(MissingReason::WorkspaceChanged);
    }
    if result.status != ToolStatus::Ok || proof.exit_code != Some(0) || proof.no_tests_executed {
        return Err(MissingReason::Failed);
    }
    Ok(())
}

pub(crate) fn assess_solution_receipt(
    task: &Task,
    exchange: &ToolExchange,
    snapshot: &Snapshot,
) -> Result<(), MissingReason> {
    let proof = exchange
        .result
        .verification_evidence
        .as_deref()
        .filter(|proof| !proof.legacy)
        .ok_or(MissingReason::EvidenceUnavailable)?;
    match &exchange.intent.call {
        ToolCall::Verify { criterion_id } => {
            let check = task
                .criterion(criterion_id)
                .ok_or(MissingReason::CommandMismatch)?;
            assess_receipt(check, task.revision, exchange, snapshot, false).map(|_| ())
        }
        ToolCall::VerifyCommand { argv } => {
            if proof.task_revision != task.revision {
                return Err(MissingReason::TaskRevised);
            }
            if proof.argv != *argv || exchange.intent.effect != Effect::Command {
                return Err(MissingReason::CommandMismatch);
            }
            assess_current_result(&exchange.result, proof, snapshot, false)
        }
        _ => Err(MissingReason::CommandMismatch),
    }
}

fn isolation_satisfied(check: &AcceptanceCriterion, proof: &VerificationEvidence) -> bool {
    !check.requires_isolation() || proof.has_isolated_input()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::ToolIntent;

    #[test]
    fn a_conflicted_edit_requires_a_later_effective_write() {
        let attempt = |status, after: &str| ToolExchange {
            intent: ToolIntent {
                execution_id: "attempt".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::WriteFile {
                    path: "entry".into(),
                    contents: "new".into(),
                    expected_sha256: Some("old".into()),
                },
                effect: Effect::Files(vec![crate::ports::FileChange {
                    path: "entry".into(),
                    before: Some("old".into()),
                    after: after.into(),
                    preserve_displaced: false,
                }]),
            },
            result: ToolResult::new(status, "receipt"),
        };
        let mut history = vec![
            attempt(ToolStatus::Ok, "first"),
            attempt(ToolStatus::Conflict, "second"),
        ];
        assert!(unresolved_edit(&history));
        history.push(attempt(ToolStatus::Ok, "old"));
        assert!(unresolved_edit(&history));
        history.push(attempt(ToolStatus::Ok, "second"));
        assert!(!unresolved_edit(&history));
    }

    #[test]
    fn a_named_check_requires_a_matching_receipt_at_the_current_snapshot() {
        use crate::ports::{CargoTestEvidence, CargoTestStatus};
        use serde_json::json;

        let check: AcceptanceCriterion = serde_json::from_value(json!({
            "id": "check",
            "requirement": "Preserve escaping",
            "argv": ["cargo", "test", "--lib"],
            "kind": {"cargo_test":{"name":"escaping::required"}}
        }))
        .unwrap();
        let snapshot = Snapshot {
            fingerprint: "before".into(),
            head: None,
        };
        let mut exchange = ToolExchange {
            intent: ToolIntent {
                execution_id: "old".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::Verify {
                    criterion_id: "check".into(),
                },
                effect: Effect::Command,
            },
            result: ToolResult::new(ToolStatus::Ok, "Command exited with 0."),
        };
        let prior: VerificationEvidence = serde_json::from_value(json!({
            "task_revision": 1, "criterion_id": "check", "argv": check.argv,
            "exit_code": 0, "before": snapshot, "after": snapshot,
        }))
        .unwrap();
        assert!(prior.cargo_test.is_none());
        for expected in [
            None,
            Some(("escaping::other", CargoTestStatus::Passed)),
            Some(("escaping::required", CargoTestStatus::Unknown)),
            Some(("escaping::required", CargoTestStatus::NotPassed)),
            Some(("escaping::required", CargoTestStatus::Passed)),
        ] {
            let mut proof = prior.clone();
            proof.cargo_test = expected.map(|(name, status)| CargoTestEvidence {
                name: name.into(),
                status,
            });
            let reloaded: VerificationEvidence =
                serde_json::from_value(serde_json::to_value(&proof).unwrap()).unwrap();
            assert_eq!(reloaded, proof);
            exchange.result.verification_evidence = Some(Box::new(reloaded));
            let decision = assess_receipt(&check, 1, &exchange, &snapshot, false);
            if matches!(
                expected,
                Some(("escaping::required", CargoTestStatus::Passed))
            ) {
                assert!(decision.is_ok());
                let changed = Snapshot {
                    fingerprint: "after edit".into(),
                    head: None,
                };
                assert_eq!(
                    assess_receipt(&check, 1, &exchange, &changed, false),
                    Err(MissingReason::WorkspaceChanged)
                );
            } else {
                assert_eq!(decision, Err(MissingReason::EvidenceUnavailable));
            }
        }
    }

    #[test]
    fn an_isolated_check_requires_the_exact_input_receipt() {
        use serde_json::json;

        let check: AcceptanceCriterion = serde_json::from_value(json!({
            "id": "check", "requirement": "Preserve behavior",
            "argv": ["true"], "kind": "isolated_behavior"
        }))
        .unwrap();
        let snapshot = Snapshot {
            fingerprint: "observed".into(),
            head: None,
        };
        let different = Snapshot {
            fingerprint: "different".into(),
            head: None,
        };
        let mut exchange = ToolExchange {
            intent: ToolIntent {
                execution_id: "verification".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::Verify {
                    criterion_id: "check".into(),
                },
                effect: Effect::Command,
            },
            result: ToolResult::new(ToolStatus::Ok, "Command exited with 0."),
        };
        for (isolated_input, legacy, expected) in [
            (None, false, false),
            (Some(different), false, false),
            (Some(snapshot.clone()), true, false),
            (Some(snapshot.clone()), false, true),
        ] {
            let proof = VerificationEvidence {
                task_revision: 1,
                criterion_id: check.id.clone(),
                argv: check.argv.clone(),
                exit_code: Some(0),
                before: snapshot.clone(),
                after: Some(snapshot.clone()),
                isolated_input,
                no_tests_executed: false,
                cargo_test: None,
                legacy,
            };
            let reloaded: VerificationEvidence =
                serde_json::from_value(serde_json::to_value(&proof).unwrap()).unwrap();
            assert_eq!(proof, reloaded);
            exchange.result.verification_evidence = Some(Box::new(reloaded));
            let decision = assess_receipt(&check, 1, &exchange, &snapshot, false);
            if expected {
                assert!(decision.is_ok());
            } else {
                assert_eq!(decision, Err(MissingReason::EvidenceUnavailable));
            }
        }
    }

    #[test]
    fn a_zero_exit_from_a_different_command_cannot_satisfy_the_check() {
        let task = Task {
            id: "task".into(),
            revision: 2,
            goal: "Preserve behavior".into(),
            constraints: vec![],
            allowed_commands: vec![],
            acceptance_criteria: vec![AcceptanceCriterion {
                id: "behavior".into(),
                requirement: "Check behavior".into(),
                argv: vec!["cargo".into(), "test".into()],
                kind: None,
                after_write: None,
            }],
        };
        let snapshot = Snapshot {
            fingerprint: "same".into(),
            head: None,
        };
        let mut result = ToolResult::new(ToolStatus::Ok, "Successful but different command");
        result.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 2,
            criterion_id: "behavior".into(),
            argv: vec!["true".into()],
            exit_code: Some(0),
            before: snapshot.clone(),
            after: Some(snapshot.clone()),
            no_tests_executed: false,
            cargo_test: None,
            isolated_input: None,
            legacy: false,
        }));
        let exchange = ToolExchange {
            intent: ToolIntent {
                execution_id: "exec".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::Verify {
                    criterion_id: "behavior".into(),
                },
                effect: Effect::Command,
            },
            result,
        };
        assert_eq!(
            gaps(&task, std::slice::from_ref(&exchange), &snapshot)[0].reason,
            MissingReason::CommandMismatch
        );
        assert!(matches!(
            closeout_checks(&task, std::slice::from_ref(&exchange), &snapshot).next(),
            Some(CloseoutCheck::Verify("behavior"))
        ));
        let mut failed = exchange;
        failed.result = ToolResult::new(ToolStatus::Error, "Check failed without a proof.");
        assert!(matches!(
            closeout_checks(&task, std::slice::from_ref(&failed), &snapshot).next(),
            Some(CloseoutCheck::Inspect(attempt)) if attempt.intent.execution_id == "exec"
        ));
        let command = ToolExchange {
            intent: ToolIntent {
                execution_id: "command".into(),
                batch_id: None,
                replay: None,
                call: ToolCall::RunCommand {
                    argv: vec!["formatter".into()],
                },
                effect: Effect::Command,
            },
            result: ToolResult::new(ToolStatus::Ok, "Invalidates the prior check."),
        };
        assert!(matches!(
            closeout_checks(&task, &[failed, command], &snapshot).next(),
            Some(CloseoutCheck::Verify("behavior"))
        ));
    }
}
