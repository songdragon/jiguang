use crate::{
    model::{CallReplay, MAX_TOOL_BATCH, ReplayRef},
    ports::{
        Effect, PlannedTool, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus,
        VerificationEvidence,
    },
};

use super::{BaselineFailure, BatchStop, Ledger, PendingBatch, ToolRejection};

// These transitions also run while replaying stored event streams.
impl Ledger {
    pub(super) fn reject_tool_batch(
        &mut self,
        event_seq: u64,
        rejected: ToolRejection,
    ) -> Result<(), String> {
        let run = self.run.as_ref().ok_or("Rejected tool batch has no run.")?;
        let batch = rejected.batch;
        if !batch.has_errors()
            || batch.calls.len() > MAX_TOOL_BATCH
            || self.pending.is_some()
            || self.pending_batch.is_some()
        {
            return Err("Invalid rejected tool batch while replaying events.".into());
        }
        let id = format!("rejected:{event_seq}");
        let native =
            batch.native_replay && batch.calls.iter().all(|call| call.provider_call.is_some());
        if native && let Some(replay) = rejected.assistant_replay {
            self.assistant_replays.insert(id.clone(), replay);
        }
        self.tool_recovery.observe(&id, &batch);
        for (index, call) in batch.calls.into_iter().enumerate() {
            let status = if call.diagnostics.is_empty() {
                ToolStatus::Skipped
            } else {
                ToolStatus::Error
            };
            let output = if status == ToolStatus::Skipped {
                "Not executed because another tool in this batch was rejected.".into()
            } else {
                call.message()
            };
            let arguments = call.portable_arguments();
            let replay = call
                .provider_call
                .filter(|_| native)
                .map(|call| CallReplay {
                    binding: run.model.clone(),
                    version: rejected.replay_version,
                    profile: run.profile,
                    client: Some(rejected.replay_client.clone()),
                    call,
                });
            let mut result = ToolResult::new(status, output);
            result.diagnostics = call
                .diagnostics
                .into_iter()
                .take(crate::tool_validation::PROJECTED_ISSUES)
                .collect();
            // A no-tools closeout asks only for a verdict. Preserve unsolicited
            // calls in the transcript without treating them as failed work.
            if self.completion_only {
                result.status = ToolStatus::Skipped;
            }
            self.history.push(ToolExchange {
                intent: ToolIntent {
                    execution_id: format!("{id}:{index}"),
                    batch_id: Some(id.clone()),
                    call: ToolCall::RejectedCall {
                        name: call.name,
                        arguments,
                    },
                    effect: Effect::ReadOnly,
                    replay,
                },
                result,
            });
        }
        Ok(())
    }

    pub(super) fn validate_tool_batch(
        &self,
        batch_id: &str,
        calls: &[PlannedTool],
        assistant_replay: Option<&ReplayRef>,
    ) -> Result<(), String> {
        if calls.is_empty()
            || calls.len() > MAX_TOOL_BATCH
            || self.pending_batch.is_some()
            || self.pending.is_some()
        {
            return Err("Cannot accept this tool batch while replaying events.".into());
        }
        if assistant_replay.is_some()
            && (calls.iter().any(|call| call.replay.is_none())
                || self.assistant_replays.contains_key(batch_id))
        {
            return Err("Invalid private replay reference for the tool batch.".into());
        }
        Ok(())
    }

    pub(super) fn accept_tool_batch(
        &mut self,
        batch_id: String,
        calls: Vec<PlannedTool>,
        assistant_replay: Option<ReplayRef>,
        grounded_on: Option<crate::ports::Snapshot>,
    ) -> Result<(), String> {
        self.validate_tool_batch(&batch_id, &calls, assistant_replay.as_ref())?;
        if let Some(reference) = assistant_replay {
            self.assistant_replays.insert(batch_id.clone(), reference);
        }
        self.pending_batch = Some(PendingBatch {
            id: batch_id,
            calls,
            next: 0,
            grounded_on,
        });
        Ok(())
    }

    pub(super) fn skip_tool_batch(
        &mut self,
        batch_id: String,
        reason: BatchStop,
    ) -> Result<(), String> {
        if self.pending.is_some()
            || self
                .pending_batch
                .as_ref()
                .is_none_or(|batch| batch.id != batch_id)
        {
            return Err("Skipped calls do not match an idle pending batch.".into());
        }
        let batch = self.pending_batch.take().expect("batch checked above");
        if reason == BatchStop::Interrupted {
            self.recovery_start = Some(self.history.len() - batch.next);
        }
        self.history.extend(
            batch
                .calls
                .into_iter()
                .skip(batch.next)
                .map(|call| ToolExchange {
                    intent: call.into_intent(batch_id.clone(), Effect::ReadOnly),
                    result: ToolResult::new(ToolStatus::Skipped, reason.observation()),
                }),
        );
        Ok(())
    }

    pub(super) fn start_tool(&mut self, intent: ToolIntent) -> Result<(), String> {
        if self.pending.is_some() || matches!(intent.call, ToolCall::RejectedCall { .. }) {
            return Err("Cannot start this tool intent.".into());
        }
        match (&self.pending_batch, &intent.batch_id) {
            (Some(batch), Some(id))
                if batch.id == *id && batch.calls[batch.next].matches(&intent) => {}
            (None, None) => {} // Legacy single call.
            _ => return Err("Tool intent is not the next accepted call.".into()),
        }
        self.pending = Some(intent);
        self.run_tools += 1;
        Ok(())
    }

    pub(crate) fn can_observe_isolated_verification(
        &self,
        execution_id: &str,
        result: &ToolResult,
    ) -> bool {
        let Some(intent) = &self.pending else {
            return false;
        };
        let ToolCall::Verify { criterion_id } = &intent.call else {
            return false;
        };
        let Some(check) = self.task.criterion(criterion_id) else {
            return false;
        };
        let Some(proof) = result.verification_evidence.as_deref() else {
            return false;
        };
        self.pending_isolated_verification.is_none()
            && self.pending_observation.is_none()
            && intent.execution_id == execution_id
            && intent.effect == Effect::Command
            && check.requires_isolation()
            && matches!(result.status, ToolStatus::Ok | ToolStatus::Error)
            && proof.has_isolated_input()
            && proof.matches_check(check, self.task.revision)
            && proof.exit_code.is_some()
            && proof.after.is_some()
    }

    pub(super) fn observe_isolated_verification(
        &mut self,
        execution_id: &str,
        result: ToolResult,
    ) -> Result<(), String> {
        if !self.can_observe_isolated_verification(execution_id, &result) {
            return Err("Isolated verification observation does not match a pending check.".into());
        }
        self.pending_isolated_verification = Some(result);
        Ok(())
    }

    /// Retain a locator for an observed failure on the first Run's baseline.
    pub(super) fn remember_baseline_failure(&mut self, event_seq: u64, event_run_id: Option<&str>) {
        let Some(run) = self.run.as_ref().filter(|_| self.initial_baseline_open) else {
            return;
        };
        let Some(entry) = self.history.last() else {
            return;
        };
        if event_run_id != Some(run.id.as_str()) || entry.may_change_workspace() {
            self.initial_baseline_open = false;
            return;
        }
        let ToolCall::Verify { criterion_id } = &entry.intent.call else {
            return;
        };
        let Some(criterion) = self.task.criterion(criterion_id) else {
            return;
        };
        if entry
            .failed_verification(criterion, run.task_revision)
            .is_some_and(|proof| proof.before == run.baseline)
        {
            self.baseline_failures
                .entry(criterion_id.clone())
                .or_insert(BaselineFailure {
                    history_index: self.history.len() - 1,
                    event_seq,
                    criterion: criterion.clone(),
                });
        }
    }

    pub(super) fn finish_tool(
        &mut self,
        execution_id: String,
        mut result: ToolResult,
        reconciled: bool,
    ) -> Result<(), String> {
        if self
            .pending_isolated_verification
            .as_ref()
            .is_some_and(|observed| observed != &result)
        {
            return Err("Tool result differs from the recorded isolated verification.".into());
        }
        let intent = self
            .pending
            .take()
            .ok_or("Tool result has no recorded intent.")?;
        if intent.execution_id != execution_id {
            return Err("Tool result execution ID differs from the pending intent.".into());
        }
        validate_recovered_file_edits(&intent, &result, reconciled)?;
        if reconciled {
            self.recovery_start = Some(
                self.history.len() - self.pending_batch.as_ref().map_or(0, |batch| batch.next),
            );
        }
        if let Some(batch) = &mut self.pending_batch {
            batch.next += 1;
            if batch.next == batch.calls.len() {
                self.pending_batch = None;
            }
        }
        self.pending_isolated_verification = None;
        self.pending_observation = None;
        self.recovery_observation = None;
        if result.verification_evidence.is_none()
            && result.status == ToolStatus::Ok
            && intent.effect == Effect::Command
            && let ToolCall::Verify { criterion_id } = &intent.call
            && let (Some(snapshot), Some(check), Some(run)) = (
                result.verification.as_deref(),
                self.task.criterion(criterion_id),
                &self.run,
            )
            && run.task_revision == self.task.revision
        {
            // Legacy verify recorded a snapshot only after checking the registered command and exit status.
            result.verification_evidence = Some(Box::new(VerificationEvidence {
                task_revision: run.task_revision,
                criterion_id: criterion_id.clone(),
                argv: check.argv.clone(),
                exit_code: Some(0),
                before: snapshot.clone(),
                after: Some(snapshot.clone()),
                no_tests_executed: false,
                cargo_test: None,
                isolated_input: None,
                legacy: true,
            }));
        }
        if result.status == ToolStatus::Ok {
            self.tool_recovery.succeeded(&intent.call);
        }
        self.history.push(ToolExchange { intent, result });
        self.record_verified_progress(reconciled);
        Ok(())
    }

    fn record_verified_progress(&mut self, reconciled: bool) {
        if reconciled {
            return;
        }
        let Some(entry) = self.history.last() else {
            return;
        };
        let Some(proof) = entry.result.verification_evidence.as_deref() else {
            return;
        };
        if crate::completion::assess_solution_receipt(&self.task, entry, &proof.before).is_err() {
            return;
        }
        let criterion = match &entry.intent.call {
            ToolCall::Verify { criterion_id } => Some(criterion_id.as_str()),
            ToolCall::VerifyCommand { .. } => None,
            _ => return,
        };
        let outcomes = self
            .run
            .as_ref()
            .filter(|run| run.profile.uses_solution())
            .map_or_else(Vec::new, |_| {
                crate::run::verified_solution_outcomes(self, &proof.before)
            });
        self.tool_recovery.verified(criterion, outcomes);
    }
}

fn validate_recovered_file_edits(
    intent: &ToolIntent,
    result: &ToolResult,
    reconciled: bool,
) -> Result<(), String> {
    let Some(applied) = result.recovered_file_edits() else {
        return Ok(());
    };
    let Effect::Files(expected) = &intent.effect else {
        return Err("Recovered file edits require a recorded file intent.".into());
    };
    let mut planned = expected.iter();
    if reconciled
        && result.status == ToolStatus::Error
        && !applied.is_empty()
        && applied.len() < expected.len()
        && applied
            .iter()
            .all(|change| planned.any(|item| item == change))
    {
        return Ok(());
    }
    Err("Recovered file edits must be a confirmed subset of the interrupted intent.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::FileChange;

    #[test]
    fn partial_recovery_requires_exact_changes_from_the_pending_intent() {
        let planned: Vec<_> = ["a.rs", "b.rs", "c.rs"]
            .map(|path| FileChange {
                path: path.into(),
                before: Some("before".into()),
                after: "after".into(),
                preserve_displaced: true,
            })
            .into();
        let intent = ToolIntent {
            execution_id: "write".into(),
            batch_id: None,
            call: ToolCall::ApplyPatch { edits: vec![] },
            effect: Effect::Files(planned.clone()),
            replay: None,
        };
        let mut result = ToolResult::new(ToolStatus::Error, "Part of the edit was recovered.");
        let old_result = serde_json::to_value(&result).unwrap();
        assert!(old_result.get("recovered_file_edits").is_none());
        let old_result: ToolResult = serde_json::from_value(old_result).unwrap();
        assert!(validate_recovered_file_edits(&intent, &old_result, true).is_ok());

        let recovered = [planned[0].clone(), planned[2].clone()];
        result.record_recovered_file_edits(recovered.clone());
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["recovered_file_edits"], serde_json::json!(recovered));
        let decoded = serde_json::from_value::<ToolResult>(json).unwrap();
        assert_eq!(decoded, result);
        assert!(validate_recovered_file_edits(&intent, &decoded, true).is_ok());
        assert!(validate_recovered_file_edits(&intent, &decoded, false).is_err());
        assert_eq!(
            ToolExchange {
                intent: intent.clone(),
                result: decoded
            }
            .confirmed_file_edits(),
            [planned[0].clone(), planned[2].clone()]
        );

        let wrong_sha = FileChange {
            after: "unobserved".into(),
            ..planned[0].clone()
        };
        for invalid in [
            vec![wrong_sha],
            vec![planned[0].clone(), planned[0].clone()],
            planned,
            vec![],
        ] {
            result.record_recovered_file_edits(invalid);
            assert!(validate_recovered_file_edits(&intent, &result, true).is_err());
        }
    }
}
