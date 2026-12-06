use std::{collections::HashMap, fmt};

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

pub fn missing(task: &Task, history: &[ToolExchange], snapshot: &Snapshot) -> Vec<String> {
    gaps(task, history, snapshot)
        .into_iter()
        .map(|check| check.criterion_id)
        .collect()
}

pub fn gaps(task: &Task, history: &[ToolExchange], snapshot: &Snapshot) -> Vec<MissingCheck> {
    assessments(task, history, snapshot)
        .filter_map(|(check, result)| {
            result.err().map(|reason| MissingCheck {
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
        .filter_map(|(check, result)| {
            result.ok().map(|result| VerifiedCheck {
                criterion_id: check.id.clone(),
                argv: check.argv.clone(),
                artifacts: result.artifacts.clone(),
                evidence: result.verification_evidence.clone(),
            })
        })
        .collect()
}

fn assessments<'a>(
    task: &'a Task,
    history: &'a [ToolExchange],
    snapshot: &'a Snapshot,
) -> impl Iterator<
    Item = (
        &'a AcceptanceCriterion,
        Result<&'a ToolResult, MissingReason>,
    ),
> {
    let mut latest = HashMap::new();
    let mut invalidated_after = 0;
    for (index, exchange) in history.iter().enumerate() {
        if exchange.result.status == ToolStatus::Skipped {
            continue;
        }
        let verify_changed_workspace = exchange
            .result
            .verification_evidence
            .as_ref()
            .is_some_and(|proof| proof.after.as_ref() != Some(&proof.before));
        if exchange.result.status == ToolStatus::Uncertain
            || matches!(exchange.intent.effect, Effect::Files(_))
            || matches!(
                (&exchange.intent.call, &exchange.intent.effect),
                (ToolCall::RunCommand { .. }, Effect::Command)
            )
            || verify_changed_workspace
        {
            invalidated_after = index;
        }
        if let ToolCall::Verify { criterion_id } = &exchange.intent.call {
            latest.insert(criterion_id.as_str(), (index, exchange));
        }
    }
    task.acceptance_criteria.iter().map(move |check| {
        let result = latest.get(check.id.as_str()).map_or(
            Err(MissingReason::NotRun),
            |(index, exchange)| {
                let result = &exchange.result;
                let proof = result.verification_evidence.as_ref().ok_or({
                    if result.status == ToolStatus::Error {
                        MissingReason::Failed
                    } else {
                        MissingReason::EvidenceUnavailable
                    }
                })?;
                if proof.task_revision != task.revision {
                    return Err(MissingReason::TaskRevised);
                }
                if proof.criterion_id != check.id
                    || proof.argv != check.argv
                    || exchange.intent.effect != Effect::Command
                {
                    return Err(MissingReason::CommandMismatch);
                }
                if proof.after.is_none() {
                    return Err(MissingReason::EvidenceUnavailable);
                }
                if *index < invalidated_after
                    || proof.before != *snapshot
                    || proof.after.as_ref() != Some(snapshot)
                {
                    return Err(MissingReason::WorkspaceChanged);
                }
                if result.status != ToolStatus::Ok
                    || proof.exit_code != Some(0)
                    || proof.no_tests_executed
                {
                    return Err(MissingReason::Failed);
                }
                Ok(result)
            },
        );
        (check, result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::ToolIntent;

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
            gaps(&task, &[exchange], &snapshot)[0].reason,
            MissingReason::CommandMismatch
        );
    }
}
