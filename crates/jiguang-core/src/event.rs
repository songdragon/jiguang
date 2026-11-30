use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    completion::MissingCheck,
    model::{MAX_TOOL_BATCH, ModelError, ReplayRef, TokenReservation, Usage},
    ports::{
        Effect, PlannedTool, Snapshot, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus,
        VerificationEvidence,
    },
    run::{Run, RunOutcome, RunReport},
    task::Task,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    TaskCreated {
        task: Task,
    },
    TaskRevised {
        task: Task,
    },
    RunStarted {
        run: Run,
    },
    ModelStarted {
        attempt: u64,
        input_bytes: usize,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        completion_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_reservation: Option<TokenReservation>,
    },
    ModelFinished {
        usage: Option<Usage>,
        error: Option<ModelError>,
    },
    ToolBatchAccepted {
        batch_id: String,
        calls: Vec<PlannedTool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant_replay: Option<ReplayRef>,
    },
    ToolBatchSkipped {
        batch_id: String,
        reason: BatchStop,
    },
    ToolStarted {
        intent: ToolIntent,
    },
    ToolUncertain {
        execution_id: String,
        result: ToolResult,
    },
    RecoveryBlocked {
        execution_id: String,
        result: ToolResult,
    },
    ToolFinished {
        execution_id: String,
        result: ToolResult,
        reconciled: bool,
    },
    CompletionEvaluated {
        snapshot: Snapshot,
        missing: Vec<String>,
        #[serde(default)]
        missing_checks: Vec<MissingCheck>,
        candidate: String,
    },
    RunSettled {
        report: RunReport,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStop {
    Interrupted,
    Cancelled,
    BudgetExhausted,
    ApprovalRequired,
    Conflict,
    ToolFailed,
    NoProgress,
}

impl BatchStop {
    pub(crate) fn observation(self) -> &'static str {
        match self {
            Self::Interrupted => "Not executed because the previous run was interrupted.",
            Self::Cancelled => "Not executed because the run was cancelled.",
            Self::BudgetExhausted => "Not executed because the run budget was exhausted.",
            Self::ApprovalRequired => "Not executed after an earlier call required approval.",
            Self::Conflict => "Not executed after an earlier tool reported a conflict.",
            Self::ToolFailed => {
                "Not executed after an earlier tool failed. Reassess before retrying."
            }
            Self::NoProgress => "Not executed because the run stopped making progress.",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct PendingBatch {
    pub id: String,
    pub calls: Vec<PlannedTool>,
    pub next: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub schema_version: u32,
    pub task_id: String,
    pub seq: u64,
    pub at_ms: u64,
    pub run_id: Option<String>,
    #[serde(flatten)]
    pub event: Event,
}

pub trait EventStore {
    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String>;
    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String>;
}

pub struct Ledger {
    pub task: Task,
    pub version: u64,
    pub run: Option<Run>,
    pub report: Option<RunReport>,
    pub pending: Option<ToolIntent>,
    pub pending_observation: Option<ToolResult>,
    pub recovery_observation: Option<ToolResult>,
    pub pending_batch: Option<PendingBatch>,
    pub history: Vec<ToolExchange>,
    pub(crate) assistant_replays: HashMap<String, ReplayRef>,
    pub(crate) recovery_start: Option<usize>,
    pub run_attempts: u64,
    pub run_tokens: u64,
    run_estimated_tokens: u64,
    run_unmeasured_requests: u64,
    pending_reservation: Option<TokenReservation>,
    pub run_tools: u64,
    run_history_start: usize,
}

impl Ledger {
    pub fn create(store: &mut impl EventStore, task: Task) -> Result<Self, String> {
        task.validate()?;
        let id = task.id.clone();
        Self::replay(vec![store.append(
            &id,
            0,
            None,
            &Event::TaskCreated { task },
        )?])
    }

    pub fn replay(events: Vec<Envelope>) -> Result<Self, String> {
        let mut events = events.into_iter();
        let first = events.next().ok_or("Task has no events.")?;
        if first.seq != 1 || first.schema_version != 1 {
            return Err("Unsupported task history.".into());
        }
        let Event::TaskCreated { task } = first.event else {
            return Err("Task history does not start with task_created.".into());
        };
        if first.task_id != task.id {
            return Err("Task ID differs from its event stream.".into());
        }
        let mut ledger = Self {
            task,
            version: 1,
            run: None,
            report: None,
            pending: None,
            pending_observation: None,
            recovery_observation: None,
            pending_batch: None,
            history: Vec::new(),
            assistant_replays: HashMap::new(),
            recovery_start: None,
            run_attempts: 0,
            run_tokens: 0,
            run_estimated_tokens: 0,
            run_unmeasured_requests: 0,
            pending_reservation: None,
            run_tools: 0,
            run_history_start: 0,
        };
        for event in events {
            ledger.apply(event)?;
        }
        Ok(ledger)
    }

    pub(crate) fn estimated_tokens(&self) -> u64 {
        self.run_estimated_tokens
            .saturating_add(self.pending_reservation.map_or(0, TokenReservation::total))
    }

    pub(crate) fn unmeasured_requests(&self) -> u64 {
        self.run_unmeasured_requests + u64::from(self.pending_reservation.is_some())
    }

    pub(crate) fn accounted_tokens(&self) -> u64 {
        self.run_tokens.saturating_add(self.estimated_tokens())
    }

    pub fn record(
        &mut self,
        store: &mut impl EventStore,
        event: Event,
        on_event: &mut impl FnMut(&Envelope),
    ) -> Result<(), String> {
        let run_id = match &event {
            Event::TaskRevised { task } => {
                self.validate_revision(task)?;
                None
            }
            Event::RunStarted { run } => Some(run.id.as_str()),
            _ => self.run.as_ref().map(|run| run.id.as_str()),
        };
        let envelope = store.append(&self.task.id, self.version, run_id, &event)?;
        on_event(&envelope);
        self.apply(envelope)
    }

    pub(crate) fn apply(&mut self, envelope: Envelope) -> Result<(), String> {
        if envelope.schema_version != 1
            || envelope.seq != self.version + 1
            || envelope.task_id != self.task.id
        {
            return Err("Unsupported or non-contiguous task history.".into());
        }
        match envelope.event {
            Event::TaskCreated { .. } => return Err("Duplicate task creation.".into()),
            Event::TaskRevised { task } => {
                self.validate_revision(&task)?;
                self.task = task;
            }
            Event::RunStarted { run } => {
                if run.task_revision != self.task.revision {
                    return Err("Run is bound to the wrong task revision.".into());
                }
                self.run = Some(run);
                self.report = None;
                self.run_attempts = 0;
                self.run_tokens = 0;
                self.run_estimated_tokens = 0;
                self.run_unmeasured_requests = 0;
                self.pending_reservation = None;
                self.run_tools = 0;
                self.run_history_start = self.history.len();
            }
            Event::ModelStarted {
                attempt,
                token_reservation,
                ..
            } => {
                self.run_attempts = attempt;
                self.pending_reservation = token_reservation;
            }
            Event::ModelFinished { usage, error } => {
                let reservation = self.pending_reservation.take();
                if let Some(usage) = usage {
                    self.run_tokens = self.run_tokens.saturating_add(usage.total());
                } else {
                    self.run_unmeasured_requests += 1;
                    self.run_estimated_tokens = self
                        .run_estimated_tokens
                        .saturating_add(reservation.map_or(0, TokenReservation::total));
                }
                if error.is_none() {
                    self.recovery_start = None;
                }
            }
            Event::ToolBatchAccepted {
                batch_id,
                calls,
                assistant_replay,
            } => {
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
            }
            Event::ToolBatchSkipped { batch_id, reason } => {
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
                self.history
                    .extend(
                        batch
                            .calls
                            .into_iter()
                            .skip(batch.next)
                            .map(|call| ToolExchange {
                                intent: call.into_intent(batch_id.clone(), Effect::ReadOnly),
                                result: ToolResult::new(ToolStatus::Skipped, reason.observation()),
                            }),
                    );
            }
            Event::ToolStarted { intent } => {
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
            }
            Event::ToolUncertain {
                execution_id,
                result,
            } => {
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|intent| intent.execution_id != execution_id)
                {
                    return Err(
                        "Uncertain tool observation does not match a pending intent.".into(),
                    );
                }
                self.pending_observation = Some(result);
            }
            Event::RecoveryBlocked {
                execution_id,
                result,
            } => {
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|intent| intent.execution_id != execution_id)
                    || result.status != ToolStatus::Uncertain
                {
                    return Err(
                        "Recovery diagnostic does not match an uncertain pending tool.".into(),
                    );
                }
                self.recovery_observation = Some(result);
            }
            Event::ToolFinished {
                execution_id,
                mut result,
                reconciled,
            } => {
                let intent = self
                    .pending
                    .take()
                    .ok_or("Tool result has no recorded intent.")?;
                if intent.execution_id != execution_id {
                    return Err("Tool result execution ID differs from the pending intent.".into());
                }
                if reconciled {
                    self.recovery_start = Some(
                        self.history.len()
                            - self.pending_batch.as_ref().map_or(0, |batch| batch.next),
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
                        legacy: true,
                    }));
                }
                self.history.push(ToolExchange { intent, result });
            }
            Event::RunSettled { report } => self.report = Some(report),
            Event::CompletionEvaluated { .. } => {}
        }
        self.version = envelope.seq;
        Ok(())
    }

    fn validate_revision(&self, task: &Task) -> Result<(), String> {
        if self.run.is_some() && self.report.is_none()
            || self.pending.is_some()
            || self.pending_batch.is_some()
        {
            return Err("Resolve the unfinished run and pending tools with resume before revising the task.".into());
        }
        if task.id != self.task.id || self.task.revision.checked_add(1) != Some(task.revision) {
            return Err(
                "A task revision must increase the revision by one and keep the task ID.".into(),
            );
        }
        task.validate()
    }

    pub fn current_report(&self) -> Option<&RunReport> {
        self.run
            .as_ref()
            .filter(|run| run.task_revision == self.task.revision)?;
        self.report.as_ref()
    }

    pub fn outcome(&self, active: bool) -> Option<RunOutcome> {
        self.current_report()
            .map(|report| report.outcome)
            .or_else(|| {
                (self
                    .run
                    .as_ref()
                    .is_some_and(|run| run.task_revision == self.task.revision)
                    && !active)
                    .then_some(RunOutcome::Interrupted)
            })
    }

    pub fn pending_approval(&self) -> Option<&ToolExchange> {
        self.history[self.run_history_start..]
            .iter()
            .rev()
            .find(|entry| entry.result.status != ToolStatus::Skipped)
            .filter(|entry| entry.result.status == ToolStatus::NeedsApproval)
    }
}
