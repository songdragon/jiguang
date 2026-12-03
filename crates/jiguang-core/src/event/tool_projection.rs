use crate::{
    model::{MAX_TOOL_BATCH, ReplayRef},
    ports::{
        Effect, PlannedTool, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus,
        VerificationEvidence,
    },
};

use super::{BaselineFailure, BatchStop, Ledger, PendingBatch};

// These transitions also run while replaying stored event streams.
impl Ledger {
    pub(super) fn accept_tool_batch(
        &mut self,
        batch_id: String,
        calls: Vec<PlannedTool>,
        assistant_replay: Option<ReplayRef>,
    ) -> Result<(), String> {
        if calls.is_empty()
            || calls.len() > MAX_TOOL_BATCH
            || self.pending_batch.is_some()
            || self.pending.is_some()
        {
            return Err("Cannot accept this tool batch while replaying events.".into());
        }
        if let Some(reference) = assistant_replay
            && (calls.iter().any(|call| call.replay.is_none())
                || self
                    .assistant_replays
                    .insert(batch_id.clone(), reference)
                    .is_some())
        {
            return Err("Invalid private replay reference for the tool batch.".into());
        }
        self.pending_batch = Some(PendingBatch {
            id: batch_id,
            calls,
            next: 0,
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
        if self.pending.is_some() {
            return Err("Another tool is already pending.".into());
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
                });
        }
    }

    pub(super) fn finish_tool(
        &mut self,
        execution_id: String,
        mut result: ToolResult,
        reconciled: bool,
    ) -> Result<(), String> {
        let intent = self
            .pending
            .take()
            .ok_or("Tool result has no recorded intent.")?;
        if intent.execution_id != execution_id {
            return Err("Tool result execution ID differs from the pending intent.".into());
        }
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
        self.pending_observation = None;
        self.recovery_observation = None;
        if result.verification_evidence.is_none()
            && result.status == ToolStatus::Ok
            && intent.effect == Effect::Command
            && let ToolCall::Verify { criterion_id } = &intent.call
            && let (Some(snapshot), Some(check), Some(run)) = (
                &result.verification,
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
                legacy: true,
            }));
        }
        self.history.push(ToolExchange { intent, result });
        Ok(())
    }
}
