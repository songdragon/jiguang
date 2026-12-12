use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    completion::{self, MissingCheck},
    context::{
        checkpoint::{ContextCheckpoint, final_file_read_batch},
        same_batch,
    },
    memory::DocumentReference,
    model::{
        CachePrefixTrace, CacheUsage, InputSample, ModelError, ModelErrorKind, ReplayRef,
        TokenReservation, Usage,
    },
    ports::{PlannedTool, Snapshot, ToolCall, ToolExchange, ToolIntent, ToolResult, ToolStatus},
    profile::ProfileId,
    run::{
        Run, RunOutcome, RunReport, RunSettings,
        contract_review::{ReviewFinding, ReviewUsage},
        input_calibration::InputCalibration,
    },
    task::{AcceptanceCriterion, Task},
    tool_validation::{RecoveryProgress, RejectedToolBatch},
};

mod tool_projection;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    TaskCreated {
        task: Task,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_run_settings: Option<RunSettings>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        documents: Vec<DocumentReference>,
    },
    TaskRevised {
        task: Task,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        documents: Option<Vec<DocumentReference>>,
    },
    RunStarted {
        run: Run,
    },
    ContextCheckpointed {
        checkpoint: ContextCheckpoint,
    },
    ModelStarted {
        attempt: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        presented_source: Vec<crate::memory::PresentedSource>,
        input_bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_recovery_batch: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        completion_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_prefix: Option<CachePrefixTrace>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        contract_review: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_reservation: Option<TokenReservation>,
    },
    ModelFinished {
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_usage: Option<CacheUsage>,
        error: Option<ModelError>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_sample: Option<InputSample>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_rejection: Option<Box<ToolRejection>>,
    },
    ToolBatchAccepted {
        batch_id: String,
        calls: Vec<PlannedTool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant_replay: Option<ReplayRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grounded_on: Option<Snapshot>,
    },
    ToolBatchSkipped {
        batch_id: String,
        reason: BatchStop,
    },
    ToolStarted {
        intent: ToolIntent,
    },
    IsolatedVerificationObserved {
        execution_id: String,
        result: ToolResult,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unchanged_workspace_after_review_format: Option<Snapshot>,
    },
    CompletionEvaluated {
        snapshot: Snapshot,
        missing: Vec<String>,
        #[serde(default)]
        missing_checks: Vec<MissingCheck>,
        candidate: String,
    },
    ReviewRepairRequested {
        snapshot: Snapshot,
        criterion_id: String,
        message: String,
    },
    RunSettled {
        report: RunReport,
    },
}

/// Settlement of a decoded, non-executed model batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRejection {
    pub batch: RejectedToolBatch,
    pub assistant_replay: Option<ReplayRef>,
    pub replay_version: u32,
    pub replay_client: String,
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
    pub(crate) grounded_on: Option<Snapshot>,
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
    /// Metered work must stop on a missing receipt before executing any reply tools.
    fn requires_usage_receipt(&self) -> bool {
        false
    }

    /// A durable store can decline a model-start transaction without sending it.
    /// Other write failures must propagate as storage errors.
    fn request_denied(&self, _reason: &str) -> bool {
        false
    }

    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String>;
    /// Atomically append consecutive events. Production stores must commit all
    /// events or leave the task's version and history unchanged.
    fn append_batch(
        &mut self,
        _task_id: &str,
        _expected_version: u64,
        _run_id: Option<&str>,
        _events: &[Event],
    ) -> Result<Vec<Envelope>, String> {
        Err("This event store does not support atomic model tool batches.".into())
    }

    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String>;
}

pub(crate) struct BaselineFailure {
    pub history_index: usize,
    pub event_seq: u64,
    pub criterion: AcceptanceCriterion,
}

#[derive(Default)]
struct ResumeGuidance {
    text: String,
    latest_start: usize,
}

impl ResumeGuidance {
    // Older CLI histories store a copy of all accumulated input on every run.
    fn observe(&mut self, previous: &str, current: &str) {
        if previous == current {
            return;
        }
        let Some(added) = current
            .strip_prefix(previous)
            .and_then(|suffix| suffix.strip_prefix('\n'))
            .filter(|_| !previous.is_empty())
        else {
            self.text = current.to_owned();
            self.latest_start = 0;
            return;
        };
        if self.text[self.latest_start..] != *added {
            self.text.push('\n');
            self.latest_start = self.text.len();
            self.text.push_str(added);
        }
    }
}

pub(crate) struct OutputLimitRecovery {
    pub(crate) reserved_output: Option<u64>,
}

pub(crate) enum ContextLimitRecovery {
    Retry {
        rejected_input_bytes: usize,
        rejected_input_tokens: Option<u64>,
    },
    InFlight,
    Blocked {
        message: String,
    },
}

pub struct Ledger {
    pub task: Task,
    pub version: u64,
    pub initial_run_settings: Option<RunSettings>,
    pub run: Option<Run>,
    pub report: Option<RunReport>,
    pub pending: Option<ToolIntent>,
    pub(crate) pending_isolated_verification: Option<ToolResult>,
    pub pending_observation: Option<ToolResult>,
    pub recovery_observation: Option<ToolResult>,
    pub pending_batch: Option<PendingBatch>,
    pub history: Vec<ToolExchange>,
    pub(crate) tool_recovery: RecoveryProgress,
    pub(crate) context_checkpoint: Option<ContextCheckpoint>,
    pub(crate) baseline_failures: HashMap<String, BaselineFailure>,
    initial_baseline_open: bool,
    pub(crate) assistant_replays: HashMap<String, ReplayRef>,
    pub(crate) recovery_start: Option<usize>,
    pub(crate) resumed_verified_closeout: bool,
    pub run_attempts: u64,
    pub run_tokens: u64,
    previous_accounted_tokens: u64,
    accounted_directions: Usage,
    run_estimated_tokens: u64,
    run_unmeasured_requests: u64,
    pending_reservation: Option<TokenReservation>,
    pending_input_bytes: Option<usize>,
    last_model_timed_out: bool,
    pub(crate) context_limit_recovery: Option<ContextLimitRecovery>,
    pub(crate) review_usage: ReviewUsage,
    pub(crate) input_calibration: InputCalibration,
    pub(crate) invalid_reply_feedback: String,
    pub(crate) output_limit_recovery: Option<OutputLimitRecovery>,
    resume_guidance: ResumeGuidance,
    in_contract_review: bool,
    pub(crate) last_review_edit: Option<usize>,
    pub(crate) unchanged_review_format: Option<(usize, Snapshot)>,
    pub(crate) review_finding: Option<ReviewFinding>,
    pub run_tools: u64,
    run_history_start: usize,
    pub(crate) source_history_start: usize,
    resumed_discovery_start: Option<usize>,
    revision_history_start: usize,
    documents: Vec<DocumentReference>,
}

impl Ledger {
    pub fn create(
        store: &mut impl EventStore,
        task: Task,
        initial_run_settings: Option<RunSettings>,
    ) -> Result<Self, String> {
        Self::create_with_documents(store, task, initial_run_settings, Vec::new())
    }

    pub fn create_with_documents(
        store: &mut impl EventStore,
        task: Task,
        initial_run_settings: Option<RunSettings>,
        documents: Vec<DocumentReference>,
    ) -> Result<Self, String> {
        task.validate()?;
        DocumentReference::validate_all(&documents)?;
        let id = task.id.clone();
        Self::replay(vec![store.append(
            &id,
            0,
            None,
            &Event::TaskCreated {
                task,
                initial_run_settings,
                documents,
            },
        )?])
    }

    pub fn replay(events: Vec<Envelope>) -> Result<Self, String> {
        let mut events = events.into_iter();
        let first = events.next().ok_or("Task has no events.")?;
        if first.seq != 1 || first.schema_version != 1 {
            return Err("Unsupported task history.".into());
        }
        let Event::TaskCreated {
            task,
            initial_run_settings,
            documents,
        } = first.event
        else {
            return Err("Task history does not start with task_created.".into());
        };
        if first.task_id != task.id {
            return Err("Task ID differs from its event stream.".into());
        }
        DocumentReference::validate_all(&documents)?;
        let mut ledger = Self {
            task,
            documents,
            version: 1,
            initial_run_settings,
            run: None,
            report: None,
            pending: None,
            pending_isolated_verification: None,
            pending_observation: None,
            recovery_observation: None,
            pending_batch: None,
            history: Vec::new(),
            tool_recovery: RecoveryProgress::default(),
            context_checkpoint: None,
            baseline_failures: HashMap::new(),
            initial_baseline_open: false,
            assistant_replays: HashMap::new(),
            recovery_start: None,
            resumed_verified_closeout: false,
            run_attempts: 0,
            run_tokens: 0,
            previous_accounted_tokens: 0,
            accounted_directions: Usage::default(),
            run_estimated_tokens: 0,
            run_unmeasured_requests: 0,
            pending_reservation: None,
            pending_input_bytes: None,
            last_model_timed_out: false,
            context_limit_recovery: None,
            review_usage: ReviewUsage::default(),
            input_calibration: InputCalibration::new(true),
            invalid_reply_feedback: String::new(),
            output_limit_recovery: None,
            resume_guidance: ResumeGuidance::default(),
            in_contract_review: false,
            last_review_edit: None,
            unchanged_review_format: None,
            review_finding: None,
            run_tools: 0,
            run_history_start: 0,
            source_history_start: 0,
            resumed_discovery_start: None,
            revision_history_start: 0,
        };
        for event in events {
            ledger.apply(event)?;
        }
        Ok(ledger)
    }

    pub(crate) fn prompt_user_input(&self) -> &str {
        &self.resume_guidance.text
    }

    /// Prefer the last actual run. A task interrupted during setup can use its original settings.
    pub fn documents(&self) -> &[DocumentReference] {
        &self.documents
    }

    pub fn resume_settings(&self) -> Option<RunSettings> {
        self.run
            .as_ref()
            .map(|run| RunSettings {
                model: run.model.clone(),
                profile: run.profile,
                budget: run.budget.clone(),
            })
            .or_else(|| self.initial_run_settings.clone())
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

    pub(crate) fn task_accounted_tokens(&self) -> u64 {
        self.previous_accounted_tokens
            .saturating_add(self.accounted_tokens())
    }

    pub(crate) fn pending_token_reservation(&self) -> Option<TokenReservation> {
        self.pending_reservation
    }

    pub(crate) fn settled_directional_usage(&self) -> Usage {
        self.accounted_directions
    }

    pub(crate) fn task_directional_usage(&self) -> Usage {
        let held = self
            .pending_reservation
            .map_or(Usage::default(), Self::reserved_directions);
        Usage {
            input_tokens: self
                .accounted_directions
                .input_tokens
                .saturating_add(held.input_tokens),
            output_tokens: self
                .accounted_directions
                .output_tokens
                .saturating_add(held.output_tokens),
        }
    }

    fn reserved_directions(reservation: TokenReservation) -> Usage {
        Usage {
            input_tokens: reservation.input.tokens,
            output_tokens: reservation.output_tokens,
        }
    }

    fn account_directions(&mut self, usage: Option<Usage>, reservation: Option<TokenReservation>) {
        let measured = usage
            .or_else(|| reservation.map(Self::reserved_directions))
            .unwrap_or_default();
        self.accounted_directions.input_tokens = self
            .accounted_directions
            .input_tokens
            .saturating_add(measured.input_tokens);
        self.accounted_directions.output_tokens = self
            .accounted_directions
            .output_tokens
            .saturating_add(measured.output_tokens);
    }

    fn validate_context_checkpoint(&self, checkpoint: &ContextCheckpoint) -> Result<(), String> {
        if checkpoint.event_cursor != self.version
            || checkpoint.task_revision != self.task.revision
            || self.run.is_none()
            || self.pending.is_some()
            || self.pending_batch.is_some()
            || self.pending_reservation.is_some()
            || self.recovery_start.is_some()
            || !self.advances_context_checkpoint(checkpoint)
        {
            return Err("Context checkpoint must advance to a settled tool batch boundary.".into());
        }
        Ok(())
    }

    fn advances_context_checkpoint(&self, checkpoint: &ContextCheckpoint) -> bool {
        let through = checkpoint.through_exchange;
        let native_from = checkpoint.native_history_start;
        let (previous, previous_native) = self.context_checkpoint.as_ref().map_or((0, 0), |item| {
            (item.through_exchange, item.native_history_start)
        });
        if native_from > self.history.len()
            || native_from < previous_native
            || through > native_from
            || through < previous
            || (through == previous && native_from <= previous_native)
        {
            return false;
        }
        if through == self.history.len() {
            return through > previous
                && final_file_read_batch(&self.history[previous..]).is_some();
        }
        let boundary = |index| {
            index == 0
                || index == self.history.len()
                || !same_batch(&self.history[index - 1], &self.history[index])
        };
        boundary(through) && boundary(native_from)
    }

    pub fn record(
        &mut self,
        store: &mut impl EventStore,
        event: Event,
        on_event: &mut impl FnMut(&Envelope),
    ) -> Result<(), String> {
        let run_id = match &event {
            Event::TaskRevised { task, documents } => {
                self.validate_revision(task)?;
                if let Some(documents) = documents {
                    DocumentReference::validate_all(documents)?;
                }
                None
            }
            Event::RunStarted { run } => Some(run.id.as_str()),
            Event::ContextCheckpointed { checkpoint } => {
                self.validate_context_checkpoint(checkpoint)?;
                self.run.as_ref().map(|run| run.id.as_str())
            }
            _ => self.run.as_ref().map(|run| run.id.as_str()),
        };
        let envelope = store.append(&self.task.id, self.version, run_id, &event)?;
        on_event(&envelope);
        self.apply(envelope)
    }

    pub(crate) fn record_model_batch(
        &mut self,
        store: &mut impl EventStore,
        settlement: Event,
        batch: Event,
        on_event: &mut impl FnMut(&Envelope),
    ) -> Result<(), String> {
        let Event::ToolBatchAccepted {
            batch_id,
            calls,
            assistant_replay,
            ..
        } = &batch
        else {
            return Err("Expected a model tool batch.".into());
        };
        self.validate_tool_batch(batch_id, calls, assistant_replay.as_ref())?;
        let run_id = self.run.as_ref().map(|run| run.id.as_str());
        let envelopes =
            store.append_batch(&self.task.id, self.version, run_id, &[settlement, batch])?;
        for envelope in envelopes {
            on_event(&envelope);
            self.apply(envelope)?;
        }
        Ok(())
    }

    fn settle_output_limit(
        &mut self,
        error: Option<&ModelError>,
        reservation: Option<TokenReservation>,
    ) -> bool {
        let truncated = error.is_some_and(ModelError::hit_output_limit);
        if truncated {
            let previous = self
                .output_limit_recovery
                .as_ref()
                .and_then(|recovery| recovery.reserved_output);
            let current = reservation.map(|reservation| reservation.output_tokens);
            self.output_limit_recovery = Some(OutputLimitRecovery {
                reserved_output: previous.max(current),
            });
        } else if error.is_none() {
            // A usable reply closes the outstanding model turn.
            self.output_limit_recovery = None;
        }
        truncated
    }

    fn settle_context_limit(
        &mut self,
        error: Option<&ModelError>,
        reservation: Option<TokenReservation>,
    ) {
        let input = self.pending_input_bytes.take();
        match (self.context_limit_recovery.as_ref(), error, input) {
            (_, None, _) => self.context_limit_recovery = None,
            (Some(ContextLimitRecovery::InFlight), Some(error), _) => {
                self.context_limit_recovery = Some(ContextLimitRecovery::Blocked {
                    message: format!("context_limit: {}", error.message),
                });
            }
            (None, Some(error), Some(rejected_input_bytes))
                if error.kind == ModelErrorKind::ContextLimit && rejected_input_bytes > 0 =>
            {
                let rejected_input_tokens = reservation
                    .filter(|item| {
                        !matches!(
                            item.input.method,
                            crate::model::InputEstimateMethod::EncodedBytes
                        )
                    })
                    .map(|item| item.input.tokens);
                self.context_limit_recovery = Some(ContextLimitRecovery::Retry {
                    rejected_input_bytes,
                    rejected_input_tokens,
                });
            }
            _ => {}
        }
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
            Event::TaskRevised { task, documents } => {
                self.validate_revision(&task)?;
                if let Some(documents) = documents {
                    DocumentReference::validate_all(&documents)?;
                    self.documents = documents;
                }
                self.task = task;
                self.revision_history_start = self.history.len();
                self.tool_recovery = RecoveryProgress::default();
                self.context_checkpoint = None;
                self.context_limit_recovery = None;
                self.output_limit_recovery = None;
                self.last_review_edit = None;
                self.unchanged_review_format = None;
                self.review_finding = None;
            }
            Event::RunStarted { run } => {
                if run.task_revision != self.task.revision {
                    return Err("Run is bound to the wrong task revision.".into());
                }
                self.resumed_discovery_start = self.reusable_discovery_start(&run);
                self.resumed_verified_closeout = self.resumes_verified_closeout(&run);
                if self.run.is_some()
                    && !self.resumed_verified_closeout
                    && !self.source_matches_baseline(&run)
                {
                    self.source_history_start = self.history.len();
                }
                self.initial_baseline_open = self.run.is_none();
                let same_model_context = self.run.as_ref().is_some_and(|previous| {
                    previous.task_revision == run.task_revision
                        && previous.model == run.model
                        && previous.profile == run.profile
                        && previous.client == run.client
                });
                self.review_usage.begin_run(same_model_context);
                self.input_calibration
                    .begin_run(same_model_context && self.pending_reservation.is_none());
                if self.context_limit_recovery.is_some()
                    && !(same_model_context && self.continues_context_limit_recovery(&run))
                {
                    self.context_limit_recovery = None;
                }
                if !same_model_context || !self.resumes_same_snapshot(&run) {
                    self.invalid_reply_feedback.clear();
                    self.output_limit_recovery = None;
                }
                let previous_input = self.run.as_ref().map(|run| run.user_input.as_str());
                self.resume_guidance
                    .observe(previous_input.unwrap_or_default(), &run.user_input);
                if let Some(request) = &run.repair_regression {
                    self.review_finding = Some(ReviewFinding {
                        snapshot: run.baseline.clone(),
                        criterion_id: request.criterion_id.clone(),
                        message: request.reason.clone(),
                        history_start: self.history.len(),
                        edited: false,
                        externally_reported: true,
                    });
                }
                self.previous_accounted_tokens = self
                    .previous_accounted_tokens
                    .saturating_add(self.accounted_tokens());
                if let Some(batch) = &mut self.pending_batch
                    && !self.run.as_ref().is_some_and(|previous| {
                        run.resumed_from.as_deref() == Some(previous.id.as_str())
                            && previous.task_revision == run.task_revision
                            && previous.profile == run.profile
                            && previous.model == run.model
                            && previous.client == run.client
                            && previous.granted_commands == run.granted_commands
                            && previous.user_input == run.user_input
                            && previous.format_on_closeout == run.format_on_closeout
                            && previous.review_before_completion == run.review_before_completion
                    })
                {
                    batch.grounded_on = None;
                }
                self.account_directions(None, self.pending_reservation);
                self.run = Some(run);
                self.report = None;
                self.run_attempts = 0;
                self.run_tokens = 0;
                self.run_estimated_tokens = 0;
                self.run_unmeasured_requests = 0;
                self.pending_reservation = None;
                self.pending_input_bytes = None;
                self.last_model_timed_out = false;
                self.tool_recovery.request_started(None);
                self.in_contract_review = false;
                self.run_tools = 0;
                self.run_history_start = self.history.len();
            }
            Event::ContextCheckpointed { checkpoint } => {
                self.validate_context_checkpoint(&checkpoint)?;
                self.context_checkpoint = Some(checkpoint);
            }
            Event::ModelStarted {
                attempt,
                input_bytes,
                contract_review,
                completion_only,
                token_reservation,
                tool_recovery_batch,
                ..
            } => {
                self.run_attempts = attempt;
                self.pending_reservation = token_reservation;
                self.pending_input_bytes = Some(input_bytes);
                self.last_model_timed_out = false;
                if matches!(
                    self.context_limit_recovery,
                    Some(ContextLimitRecovery::Retry { .. })
                ) {
                    self.context_limit_recovery = Some(ContextLimitRecovery::InFlight);
                }
                self.tool_recovery.request_started(tool_recovery_batch);
                self.in_contract_review = contract_review;
                self.review_usage
                    .begin_request(input_bytes, contract_review, completion_only);
            }
            Event::ModelFinished {
                usage,
                error,
                input_sample,
                tool_rejection,
                ..
            } => {
                let reservation = self.pending_reservation.take();
                self.account_directions(usage, reservation);
                self.input_calibration.record(
                    input_sample,
                    usage,
                    reservation.map(|reservation| reservation.input),
                    input_sample.is_some(),
                );
                self.in_contract_review &= error.is_none();
                self.last_model_timed_out = error
                    .as_ref()
                    .is_some_and(|error| error.kind == ModelErrorKind::Timeout);
                let truncated = self.settle_output_limit(error.as_ref(), reservation);
                self.settle_context_limit(error.as_ref(), reservation);
                self.invalid_reply_feedback.clear();
                if let Some(error) = &error
                    && (error.kind == crate::model::ModelErrorKind::InvalidOutput || truncated)
                {
                    self.invalid_reply_feedback
                        .push_str("Previous model attempt failed: ");
                    self.invalid_reply_feedback
                        .extend(error.message.chars().take(512));
                }
                self.review_usage
                    .settle(usage, reservation, error.is_none(), truncated);
                if let Some(usage) = usage {
                    self.run_tokens = self.run_tokens.saturating_add(usage.total());
                } else {
                    self.run_unmeasured_requests += 1;
                    self.run_estimated_tokens = self
                        .run_estimated_tokens
                        .saturating_add(reservation.map_or(0, TokenReservation::total));
                }
                if let Some(rejection) = tool_rejection {
                    if error.is_some() {
                        return Err(
                            "A model settlement cannot be both a model error and a tool rejection."
                                .into(),
                        );
                    }
                    self.reject_tool_batch(envelope.seq, *rejection)?;
                } else if error.is_some() {
                    self.tool_recovery.request_started(None);
                }
                if error.is_none() {
                    self.recovery_start = None;
                }
            }
            Event::ToolBatchAccepted {
                batch_id,
                calls,
                assistant_replay,
                grounded_on,
            } => self.accept_tool_batch(batch_id, calls, assistant_replay, grounded_on)?,
            Event::ToolBatchSkipped { batch_id, reason } => {
                self.skip_tool_batch(batch_id, reason)?
            }
            Event::ToolStarted { intent } => self.start_tool(intent)?,
            Event::IsolatedVerificationObserved {
                execution_id,
                result,
            } => {
                self.observe_isolated_verification(&execution_id, result)?;
            }
            Event::ToolUncertain {
                execution_id,
                result,
            } => {
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|intent| intent.execution_id != execution_id)
                    || self.pending_isolated_verification.is_some()
                {
                    return Err(
                        "Uncertain tool observation does not match a pending intent.".into(),
                    );
                }
                self.initial_baseline_open = false;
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
                    || self.pending_isolated_verification.is_some()
                {
                    return Err(
                        "Recovery diagnostic does not match an uncertain pending tool.".into(),
                    );
                }
                self.recovery_observation = Some(result);
            }
            Event::ToolFinished {
                execution_id,
                result,
                reconciled,
                unchanged_workspace_after_review_format,
            } => {
                self.finish_tool(execution_id, result, reconciled)?;
                self.record_review_edit(reconciled);
                if let Some(snapshot) = unchanged_workspace_after_review_format {
                    let Some(last) = self.history.last() else {
                        return Err(
                            "An unchanged formatter snapshot requires a finished tool.".into()
                        );
                    };
                    if reconciled
                        || last.result.status != ToolStatus::Ok
                        || !matches!(&last.intent.call, ToolCall::RunCommand { argv }
                            if argv.first().is_some_and(|program| program == "rustfmt"))
                    {
                        return Err(
                            "An unchanged formatter snapshot requires a successful rustfmt run."
                                .into(),
                        );
                    }
                    self.unchanged_review_format = Some((self.history.len() - 1, snapshot));
                }
                self.remember_baseline_failure(envelope.seq, envelope.run_id.as_deref());
            }
            Event::RunSettled { report } => {
                self.initial_baseline_open = false;
                self.report = Some(report);
            }
            Event::CompletionEvaluated { .. } => {}
            Event::ReviewRepairRequested {
                snapshot,
                criterion_id,
                message,
            } => {
                if !self.in_contract_review
                    || self
                        .task
                        .criterion(&criterion_id)
                        .and_then(|check| check.after_write.as_ref())
                        .is_none()
                {
                    return Err(
                        "A review repair requires a registered regression and an active review."
                            .into(),
                    );
                }
                self.review_finding = Some(ReviewFinding {
                    snapshot,
                    criterion_id,
                    message,
                    history_start: self.history.len(),
                    edited: false,
                    externally_reported: false,
                });
            }
        }
        self.version = envelope.seq;
        Ok(())
    }

    fn record_review_edit(&mut self, reconciled: bool) {
        let Some(edit) = self
            .history
            .last()
            .and_then(ToolExchange::confirmed_single_file_edit)
        else {
            return;
        };
        let repair = self.review_finding.as_mut().filter(|finding| {
            !finding.edited && finding.path(&self.task) == Some(edit.path.as_str())
        });
        let repairs_finding = repair.is_some();
        if let Some(finding) = repair {
            finding.edited = true;
        }
        if repairs_finding || (self.in_contract_review && !reconciled) {
            self.last_review_edit = self.history.len().checked_sub(1);
        }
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

    /// A generic command can succeed even if an attempted edit was refused.
    pub(crate) fn unresolved_edit(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.profile == crate::profile::ProfileId::Adaptive)
            && !self
                .task
                .acceptance_criteria
                .iter()
                .any(|c| c.is_behavior())
            && completion::unresolved_edit(self.revision_history())
    }

    /// A lost owner leaves the verification receipts durable even if the run
    /// could not save a final workspace snapshot.
    pub fn has_interrupted_verified_snapshot(&self, snapshot: &Snapshot) -> bool {
        let interrupted = match self.current_report().map(|report| report.outcome) {
            None => self.pending_input_bytes.is_some(),
            Some(RunOutcome::Interrupted | RunOutcome::BudgetExhausted) => true,
            Some(RunOutcome::Failed) => self.last_model_timed_out,
            _ => false,
        };
        interrupted
            && !self.unresolved_edit()
            && self
                .run
                .as_ref()
                .is_some_and(|run| run.task_revision == self.task.revision)
            && self.pending.is_none()
            && self.pending_batch.is_none()
            && self
                .review_finding
                .as_ref()
                .is_none_or(|finding| finding.edited)
            && !self.task.acceptance_criteria.is_empty()
            && self.revision_history().iter().any(|exchange| {
                exchange
                    .confirmed_file_edits()
                    .iter()
                    .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
            })
            && completion::missing(&self.task, self.revision_history(), snapshot).is_empty()
    }

    fn resumes_verified_closeout(&self, run: &Run) -> bool {
        self.run.as_ref().is_some_and(|previous| {
            run.resumed_from.as_deref() == Some(previous.id.as_str())
                && run.model == previous.model
                && run.profile == previous.profile
                && run.client == previous.client
                && run.user_input == previous.user_input
                && run.review_before_completion == previous.review_before_completion
                && run.repair_regression.is_none()
                && run
                    .format_on_closeout
                    .as_ref()
                    .is_none_or(|criterion| previous.format_on_closeout.as_ref() == Some(criterion))
                && run
                    .granted_commands
                    .iter()
                    .all(|command| previous.granted_commands.contains(command))
        }) && self.has_interrupted_verified_snapshot(&run.baseline)
    }

    pub fn pending_approval(&self) -> Option<&ToolExchange> {
        self.run_history()
            .iter()
            .rev()
            .find(|entry| entry.result.status != ToolStatus::Skipped)
            .filter(|entry| entry.result.status == ToolStatus::NeedsApproval)
    }

    pub(crate) fn run_history(&self) -> &[ToolExchange] {
        &self.history[self.run_history_start..]
    }

    fn source_matches_baseline(&self, run: &Run) -> bool {
        let Some(report) = self.current_report() else {
            return false;
        };
        if let Some(snapshot) = &report.workspace_snapshot {
            return snapshot == &run.baseline;
        }
        let Some(previous) = self.run.as_ref().filter(|previous| {
            previous.task_revision == run.task_revision
                && run.resumed_from.as_deref() == Some(previous.id.as_str())
        }) else {
            return false;
        };
        if report.outcome != RunOutcome::Interrupted
            || self.pending.is_some()
            || self.pending_batch.is_some()
        {
            return false;
        }
        // A lost owner cannot settle the workspace. Use its baseline if no
        // tool could change it, or the most recent durable failed check.
        let Some(entry) = self.run_history().iter().rev().find(|entry| {
            entry.may_change_workspace() || entry.result.verification_evidence.is_some()
        }) else {
            return previous.baseline == run.baseline;
        };
        let ToolCall::Verify { criterion_id } = &entry.intent.call else {
            return false;
        };
        self.task
            .criterion(criterion_id)
            .and_then(|check| entry.failed_verification(check, run.task_revision))
            .is_some_and(|proof| proof.before == run.baseline)
    }

    fn continues_context_limit_recovery(&self, run: &Run) -> bool {
        let interrupted = self.current_report().is_some_and(|report| {
            matches!(
                report.outcome,
                RunOutcome::Interrupted
                    | RunOutcome::Cancelled
                    | RunOutcome::BudgetExhausted
                    | RunOutcome::Blocked
            )
        });
        if !interrupted || self.pending.is_some() || self.pending_batch.is_some() {
            return false;
        }
        let same_request_settings = self.run.as_ref().is_some_and(|previous| {
            run.resumed_from.as_deref() == Some(previous.id.as_str())
                && run.user_input == previous.user_input
                && run.granted_commands == previous.granted_commands
                && run.format_on_closeout == previous.format_on_closeout
                && run.review_before_completion == previous.review_before_completion
                && run.repair_regression.is_none()
                && run.budget.input_bytes == previous.budget.input_bytes
                && run.budget.output_tokens == previous.budget.output_tokens
                && run.budget.model_policy == previous.budget.model_policy
        });
        same_request_settings && self.source_matches_baseline(run)
    }

    fn resumes_same_snapshot(&self, run: &Run) -> bool {
        self.run
            .as_ref()
            .is_some_and(|previous| run.resumed_from.as_deref() == Some(previous.id.as_str()))
            && self.current_report().is_some_and(|report| {
                report.outcome != RunOutcome::Completed
                    && report.workspace_snapshot.as_ref() == Some(&run.baseline)
            })
    }

    fn reusable_discovery_start(&self, run: &Run) -> Option<usize> {
        if !matches!(
            run.profile,
            ProfileId::DeepSeekFlashMessagesV14
                | ProfileId::DeepSeekFlashMessagesV15
                | ProfileId::DeepSeekFlashMessagesV16
                | ProfileId::DeepSeekFlashMessagesV17
                | ProfileId::DeepSeekFlashMessagesV18
                | ProfileId::DeepSeekFlashMessagesV19
        ) || self.pending.is_some()
            || self.pending_batch.is_some()
            || self.recovery_start.is_some()
        {
            return None;
        }
        self.resumes_same_snapshot(run)
            .then_some(match run.profile {
                ProfileId::DeepSeekFlashMessagesV15
                | ProfileId::DeepSeekFlashMessagesV16
                | ProfileId::DeepSeekFlashMessagesV17
                | ProfileId::DeepSeekFlashMessagesV18
                | ProfileId::DeepSeekFlashMessagesV19 => self
                    .resumed_discovery_start
                    .unwrap_or(self.run_history_start),
                _ => self.run_history_start,
            })
    }

    pub(crate) fn resumed_discovery(&self, workspace: &Snapshot) -> Option<&[ToolExchange]> {
        let start = self.resumed_discovery_start?;
        self.run
            .as_ref()
            .filter(|run| &run.baseline == workspace && self.recovery_start.is_none())
            .map(|_| &self.history[start..])
    }

    pub(crate) fn revision_history(&self) -> &[ToolExchange] {
        &self.history[self.revision_history_start..]
    }

    pub(crate) fn current_revision_source(&self) -> &[ToolExchange] {
        &self.history[self.source_history_start.max(self.revision_history_start)..]
    }
}

#[cfg(test)]
mod tests {
    use super::ResumeGuidance;

    #[test]
    fn resume_guidance_compacts_only_consecutive_repeated_inputs() {
        let mut guidance = ResumeGuidance::default();
        let first = "Line one\nLine two";
        let repeated = format!("{first}\n{first}");
        let newer = format!("{repeated}\nA correction");
        let restored = format!("{newer}\n{first}");

        guidance.observe("", first);
        guidance.observe(first, &repeated);
        guidance.observe(&repeated, &repeated);
        assert_eq!(guidance.text, first);
        guidance.observe(&repeated, &newer);
        guidance.observe(&newer, &restored);
        assert_eq!(guidance.text, format!("{first}\nA correction\n{first}"));
        guidance.observe(&restored, "Replacement text");
        assert_eq!(guidance.text, "Replacement text");
    }
}
