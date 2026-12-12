//! Rebuild solution progress from settled tool receipts.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    completion,
    event::Ledger,
    ports::{ChangePlan, Snapshot, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus},
    solution::{Solution, Step, StepBinding},
    task::Task,
};

use super::change_plan;

#[derive(Serialize, Deserialize)]
pub(super) struct Acceptance {
    pub(super) solution_id: String,
    pub(super) version: u64,
    pub(super) task_revision: u64,
    snapshot: Snapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    completed_outcomes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    completed_checks: Vec<ToolCall>,
}

pub(super) struct Accepted<'a> {
    pub(super) solution: &'a Solution,
    pub(super) receipt: Acceptance,
    pub(super) history: &'a [ToolExchange],
}

pub(super) struct Selected<'a> {
    pub(super) plan: &'a ChangePlan,
    pub(super) snapshot: Snapshot,
    pub(super) progress: &'a [ToolExchange],
}

pub(super) struct State<'a> {
    pub(super) accepted: Accepted<'a>,
    pub(super) index: usize,
    pub(super) selected: Option<Selected<'a>>,
}

impl<'a> State<'a> {
    pub(super) fn restore(ledger: &'a Ledger, workspace: &Snapshot) -> Option<Self> {
        let accepted = Accepted::restore(ledger)?;
        let solution = accepted.solution;
        let prior = accepted
            .history
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, entry)| {
                let ToolCall::PlanChange {
                    plan,
                    solution_step: Some(binding),
                } = &entry.intent.call
                else {
                    return None;
                };
                if entry.result.status != ToolStatus::Ok {
                    return None;
                }
                let step = solution
                    .steps
                    .iter()
                    .position(|step| step.id == binding.step_id)?;
                if accepted.binding(&solution.steps[step]) != *binding {
                    return None;
                }
                Some((
                    step,
                    Selected {
                        plan,
                        snapshot: serde_json::from_str(&entry.result.output).ok()?,
                        progress: &accepted.history[index + 1..],
                    },
                ))
            });
        let Some((index, selected)) = prior else {
            return Some(Self {
                accepted,
                index: 0,
                selected: None,
            });
        };
        if selected.complete(&ledger.task, &solution.steps[index], workspace) {
            Some(Self {
                accepted,
                index: index + 1,
                selected: None,
            })
        } else {
            Some(Self {
                accepted,
                index,
                selected: Some(selected),
            })
        }
    }

    pub(super) fn step(&self) -> Option<&Step> {
        self.accepted.solution.steps.get(self.index)
    }

    pub(super) fn waits_for_required_edits(&self, step: &Step) -> bool {
        !step.required_edits.is_empty()
            && self
                .selected
                .as_ref()
                .is_none_or(|selected| !selected.pending_edits(step).is_empty())
    }

    pub(super) fn needs_closeout_check(
        &self,
        ledger: &Ledger,
        workspace: &Snapshot,
    ) -> Option<ToolCall> {
        self.accepted
            .receipt
            .completed_checks
            .iter()
            .cloned()
            .chain(
                self.accepted
                    .solution
                    .steps
                    .iter()
                    .filter_map(Step::behavior_call),
            )
            .find(|call| {
                !closeout_receipt(ledger, workspace, call)
                    .is_some_and(|entry| verified(&ledger.task, entry, workspace))
            })
    }

    pub(super) fn completed_outcomes(&self) -> impl Iterator<Item = &String> {
        self.accepted.receipt.completed_outcomes.iter().chain(
            self.accepted.solution.steps[..self.index]
                .iter()
                .flat_map(|step| &step.covers),
        )
    }

    fn completed_checks(&self) -> impl Iterator<Item = ToolCall> + '_ {
        self.accepted
            .receipt
            .completed_checks
            .iter()
            .cloned()
            .chain(
                self.accepted.solution.steps[..self.index]
                    .iter()
                    .filter_map(Step::behavior_call),
            )
    }
}

pub(super) fn closeout_receipt<'a>(
    ledger: &'a Ledger,
    workspace: &Snapshot,
    call: &ToolCall,
) -> Option<&'a ToolExchange> {
    let history = ledger.revision_history();
    let since = history
        .iter()
        .rposition(completion::invalidates_checks)
        .unwrap_or(0);
    history[since..].iter().rev().find(|entry| {
        entry.intent.call == *call
            && entry.result.status != ToolStatus::Skipped
            && entry
                .result
                .verification_evidence
                .as_deref()
                .is_none_or(|proof| {
                    &proof.before == workspace || proof.after.as_ref() == Some(workspace)
                })
    })
}

impl<'a> Accepted<'a> {
    pub(super) fn restore(ledger: &'a Ledger) -> Option<Self> {
        let history = ledger.revision_history();
        let (index, solution, receipt) =
            history
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, entry)| match &entry.intent.call {
                    ToolCall::SubmitSolution { solution }
                        if entry.result.status == ToolStatus::Ok =>
                    {
                        Some((
                            index,
                            solution.as_ref(),
                            serde_json::from_str::<Acceptance>(&entry.result.output).ok()?,
                        ))
                    }
                    _ => None,
                })?;
        (receipt.task_revision == ledger.task.revision).then(|| Self {
            solution,
            receipt,
            history: &history[index + 1..],
        })
    }

    pub(super) fn binding(&self, step: &Step) -> StepBinding {
        StepBinding {
            solution_id: self.receipt.solution_id.clone(),
            version: self.receipt.version,
            task_revision: self.receipt.task_revision,
            step_id: step.id.clone(),
        }
    }
}

impl Selected<'_> {
    pub(super) fn changed_before_edit(&self, workspace: &Snapshot) -> bool {
        change_plan::last_edit(self.progress).is_none() && &self.snapshot != workspace
    }

    fn checked(&self, step: &Step, workspace: &Snapshot) -> Option<&ToolExchange> {
        let id = &step.criterion_id;
        receipt(
            self.progress,
            &ToolCall::Verify {
                criterion_id: id.clone(),
            },
            workspace,
        )
    }

    fn connected(&self) -> bool {
        let edits = || change_plan::actual_changes(self.progress);
        edits().next().is_some()
            && (!edits().any(|file| file.before.is_none())
                || edits().any(|file| file.before.is_some() && file.path == self.plan.entrypoint))
    }

    pub(super) fn pending_edits<'step>(&self, step: &'step Step) -> Vec<&'step str> {
        step.required_edits
            .iter()
            .filter(|path| !self.has_net_edit(path))
            .map(String::as_str)
            .collect()
    }

    fn has_net_edit(&self, path: &str) -> bool {
        let mut edits = change_plan::actual_changes(self.progress).filter(|edit| edit.path == path);
        let Some(first) = edits.next() else {
            return false;
        };
        first.before.as_deref() != Some(edits.last().unwrap_or(first).after.as_str())
    }

    fn ready_to_check(&self, step: &Step) -> bool {
        self.connected() && self.pending_edits(step).is_empty()
    }

    pub(super) fn complete(&self, task: &Task, step: &Step, workspace: &Snapshot) -> bool {
        self.ready_to_check(step)
            && self
                .checked(step, workspace)
                .is_some_and(|entry| verified(task, entry, workspace))
            && step.behavior_call().is_none_or(|call| {
                receipt(self.progress, &call, workspace)
                    .is_some_and(|entry| verified(task, entry, workspace))
            })
    }

    pub(super) fn next_check(
        &self,
        task: &Task,
        step: &Step,
        workspace: &Snapshot,
    ) -> Option<ToolCall> {
        if !self.ready_to_check(step) {
            return None;
        }
        match self.checked(step, workspace) {
            None => Some(ToolCall::Verify {
                criterion_id: step.criterion_id.clone(),
            }),
            Some(entry) if verified(task, entry, workspace) => step
                .behavior_call()
                .filter(|call| receipt(self.progress, call, workspace).is_none()),
            _ => None,
        }
    }

    pub(super) fn invalid_success(
        &self,
        task: &Task,
        step: &Step,
        workspace: &Snapshot,
    ) -> Option<(&ToolExchange, completion::MissingReason)> {
        let primary = self.checked(step, workspace)?;
        let behavior = step
            .behavior_call()
            .and_then(|call| receipt(self.progress, &call, workspace));
        std::iter::once(primary)
            .chain(behavior)
            .filter(|entry| entry.result.status == ToolStatus::Ok)
            .find_map(|entry| {
                completion::assess_solution_receipt(task, entry, workspace)
                    .err()
                    .map(|reason| (entry, reason))
            })
    }

    pub(super) fn last_failure(&self, step: &Step, workspace: &Snapshot) -> Option<&ToolExchange> {
        let can_repair_check = self.pending_edits(step).is_empty();
        self.progress
            .iter()
            .rev()
            .take_while(|entry| entry.confirmed_file_edits().is_empty())
            .find(|entry| {
                entry.result.status == ToolStatus::Error
                    && (matches!(
                        entry.intent.call,
                        ToolCall::ApplyPatch { .. } | ToolCall::WriteFile { .. }
                    ) || (can_repair_check
                        && matches!(
                            entry.intent.call,
                            ToolCall::Verify { .. } | ToolCall::VerifyCommand { .. }
                        )
                        && entry
                            .result
                            .verification_evidence
                            .as_ref()
                            .is_none_or(|proof| &proof.before == workspace)))
            })
    }
}

fn receipt<'a>(
    history: &'a [ToolExchange],
    call: &ToolCall,
    workspace: &Snapshot,
) -> Option<&'a ToolExchange> {
    history
        .iter()
        .rev()
        .take_while(|entry| entry.confirmed_file_edits().is_empty())
        .find(|entry| {
            &entry.intent.call == call
                && entry.result.status != ToolStatus::Skipped
                && entry
                    .result
                    .verification_evidence
                    .as_ref()
                    .is_none_or(|proof| &proof.before == workspace)
        })
}

fn verified(task: &Task, entry: &ToolExchange, workspace: &Snapshot) -> bool {
    completion::assess_solution_receipt(task, entry, workspace).is_ok()
}

pub(in crate::run) fn record_submission(
    intent: &ToolIntent,
    solution: &Solution,
    ledger: &Ledger,
    workspace: Result<Snapshot, String>,
) -> ToolResult {
    let snapshot = match workspace {
        Ok(snapshot) => snapshot,
        Err(error) => return ToolResult::new(ToolStatus::Error, error),
    };
    let mut acceptance = Acceptance {
        solution_id: intent.execution_id.clone(),
        version: 1,
        task_revision: ledger.task.revision,
        completed_outcomes: Vec::new(),
        completed_checks: Vec::new(),
        snapshot,
    };
    if let Some(previous) = &solution.revision_of {
        let Some(state) = State::restore(ledger, &acceptance.snapshot) else {
            return ToolResult::new(
                ToolStatus::Error,
                "The solution changed before this revision settled.",
            );
        };
        acceptance.solution_id.clone_from(&previous.solution_id);
        acceptance.version = previous.version.saturating_add(1);
        acceptance.completed_outcomes = state
            .completed_outcomes()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for call in state.completed_checks() {
            if !acceptance.completed_checks.contains(&call) {
                acceptance.completed_checks.push(call);
            }
        }
    }
    ToolResult::new(ToolStatus::Ok, json!(acceptance).to_string())
}
