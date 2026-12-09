use std::{cell::Cell, collections::HashSet, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep, timeout};

use crate::{
    completion,
    context::{
        Context, SourceCoverage, VerificationActions, checkpoint::ContextCheckpoint,
        successful_discovery,
    },
    event::{BatchStop, ContextLimitRecovery, Envelope, Event, EventStore, Ledger},
    model::ModelTurn,
    model::{
        CachePrefixTrace, CallReplay, MAX_TOOL_BATCH, ModelAdapter, ModelBinding, ModelError,
        ModelErrorKind, ModelReply, ReplayScope, ToolRequest,
    },
    model_policy::RequestPolicy,
    ports::{
        Artifact, Effect, PlannedTool, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult,
        ToolStatus, WorkControl, WorkStop,
    },
    profile::ProfileId,
};

mod behavior;
mod change_plan;
mod closeout_format;
pub(crate) mod contract_review;
pub(crate) mod delivery;
mod diagnostic_repair;
mod solution;
pub(crate) use diagnostic_repair::{
    RESUME_ALREADY_VERIFIED, compiler_location, panic_site, verified_resume_caller,
};
pub use solution::requires_solution_workflow;
pub(crate) use solution::verified_solution_outcomes;
mod early_checks;
pub(crate) use early_checks::{CLI_DEPENDENCY_LINES, cli_contract_sources};
mod failure;
mod file_version;
pub(crate) mod input_calibration;
mod minimal;
mod request;
mod stall;
mod tool_admission;
mod workflow;

use contract_review::{ContractReview, ReviewRepair};
use diagnostic_repair::{Recovery, RecoveryEntry};
use failure::{ContextRetry, FailureAction, decide_model_failure, retry_delay};
use file_version::bind_file_version;
use input_calibration::MeteredWire;
use request::{CliDependencyEdit, PreparedRequest, RequestLimits, SoftCompaction};
use stall::{StallGuard, ToolProgress};

const MIN_MODEL_REQUEST_TOKENS: u64 = 16;

/// Records which of the model-dependent limits the caller set explicitly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfiguredModelLimits {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_bytes: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub output_tokens: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub run_tokens: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Budget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_policy: Option<crate::model_policy::ModelContextPolicy>,
    /// A cap inherited from a run without a task token budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_run_token_limit: bool,
    /// Absent for older records. Their persisted values may be explicit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_model_limits: Option<ConfiguredModelLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_tokens: Option<u64>,
    pub steps: u64,
    pub tools: u64,
    pub tokens: u64,
    pub seconds: u64,
    pub request_seconds: u64,
    pub input_bytes: usize,
    pub output_tokens: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            model_policy: None,
            per_run_token_limit: false,
            configured_model_limits: None,
            task_tokens: None,
            steps: 30,
            tools: 24,
            tokens: 200_000,
            seconds: 600,
            request_seconds: 90,
            input_bytes: 96_000,
            output_tokens: 8_192,
        }
    }
}

impl Budget {
    pub fn for_model(binding: &ModelBinding) -> Self {
        if matches!(binding, ModelBinding::Fake { .. }) {
            return Self {
                configured_model_limits: Some(ConfiguredModelLimits::default()),
                ..Self::default()
            };
        }
        let model_policy = crate::model_policy::ModelContextPolicy::resolve(binding);
        let output_tokens = model_policy
            .window
            .and_then(|window| window.output_tokens)
            .unwrap_or_else(|| Self::default().output_tokens);
        Self {
            model_policy: Some(model_policy),
            configured_model_limits: Some(ConfiguredModelLimits::default()),
            output_tokens,
            steps: u64::MAX,
            tools: u64::MAX,
            seconds: 14_400,
            request_seconds: 600,
            input_bytes: 16 * 1024 * 1024,
            ..Self::default()
        }
    }

    /// Promote the registered coding default at a normal entry point.
    /// Historical fixtures and implicit resume keep their recorded policy.
    pub fn with_coding_requests(mut self, binding: &ModelBinding) -> Self {
        if let Some(context) = &mut self.model_policy {
            context.request = RequestPolicy::for_coding(binding);
            if !context.request.is_legacy() && context.window.is_none() {
                let resolved = crate::model_policy::ModelContextPolicy::resolve(binding);
                self.output_tokens = resolved
                    .window
                    .and_then(|window| window.output_tokens)
                    .filter(|_| {
                        self.configured_model_limits
                            .as_ref()
                            .is_some_and(|limits| !limits.output_tokens)
                    })
                    .unwrap_or(self.output_tokens);
                context.window = resolved.window;
            }
        }
        self
    }

    pub fn request_policy(&self) -> RequestPolicy {
        self.model_policy
            .as_ref()
            .map_or(RequestPolicy::Legacy, |policy| policy.request)
    }

    /// Reselect context capabilities while preserving explicit or unattributed limits.
    pub fn rebind_model(mut self, previous: &ModelBinding, binding: &ModelBinding) -> Self {
        if previous.same_context_target(binding) {
            return self;
        }
        let previous_defaults = Self::for_model(previous);
        let next_defaults = Self::for_model(binding);
        if self.model_policy.is_none() {
            self.per_run_token_limit = self
                .configured_model_limits
                .as_ref()
                .is_none_or(|limits| limits.run_tokens)
                || self.tokens != previous_defaults.tokens;
        }
        if let Some(limits) = &self.configured_model_limits {
            if !limits.input_bytes && self.input_bytes == previous_defaults.input_bytes {
                self.input_bytes = next_defaults.input_bytes;
            }
            if !limits.output_tokens && self.output_tokens == previous_defaults.output_tokens {
                self.output_tokens = next_defaults.output_tokens;
            }
        }
        self.model_policy = next_defaults.model_policy.or_else(|| {
            self.model_policy
                .as_ref()
                .map(|_| crate::model_policy::ModelContextPolicy::resolve(binding))
        });
        self
    }

    fn window(&self) -> Option<crate::model_policy::ModelWindow> {
        self.model_policy.as_ref().and_then(|policy| policy.window)
    }

    fn uses_window_history(&self) -> bool {
        self.model_policy.as_ref().is_some_and(|policy| {
            policy.window.is_some()
                || policy.selection == crate::model_policy::PolicyMatch::NearestCompatible
        })
    }

    /// Whether token limits and usage are shared by all runs of the task.
    pub fn uses_task_token_budget(&self) -> bool {
        self.model_policy.is_some() && !self.per_run_token_limit
    }

    fn token_limit(&self) -> u64 {
        if self.uses_task_token_budget() {
            self.task_tokens.unwrap_or(u64::MAX)
        } else {
            self.tokens
        }
    }

    fn consumed(&self, ledger: &Ledger) -> u64 {
        if self.uses_task_token_budget() {
            ledger.task_accounted_tokens()
        } else {
            ledger.accounted_tokens()
        }
    }

    fn remaining(&self, ledger: &Ledger) -> u64 {
        self.token_limit().saturating_sub(self.consumed(ledger))
    }

    /// A new Run can renew per-Run limits but cannot replenish a task token cap.
    pub fn task_token_budget_exhausted(&self, ledger: &Ledger) -> bool {
        self.uses_task_token_budget()
            && self.task_tokens.is_some()
            && self.remaining(ledger) < MIN_MODEL_REQUEST_TOKENS
    }

    fn initial_output(&self) -> u64 {
        let preferred = if !self.request_policy().is_legacy() {
            RequestPolicy::HIGH_OUTPUT
        } else if self.model_policy.is_some() {
            16_384
        } else {
            u64::MAX
        };
        self.max_output().min(preferred)
    }

    fn max_output(&self) -> u64 {
        self.output_tokens.min(
            self.window()
                .and_then(|window| window.output_tokens)
                .unwrap_or(u64::MAX),
        )
    }
}

/// Settings that are known before scanning a workspace or constructing a model client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSettings {
    pub model: ModelBinding,
    pub profile: ProfileId,
    pub budget: Budget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestedRegressionRepair {
    pub criterion_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub resumed_from: Option<String>,
    pub task_revision: u64,
    pub baseline: Snapshot,
    pub baseline_diff: Option<Artifact>,
    pub model: ModelBinding,
    #[serde(default)]
    pub profile: ProfileId,
    #[serde(default)]
    pub client: Option<String>,
    pub budget: Budget,
    pub user_input: String,
    pub granted_commands: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_on_closeout: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_before_completion: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_regression: Option<RequestedRegressionRepair>,
    pub acknowledge_uncertain: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Completed,
    NeedsInput,
    Blocked,
    BudgetExhausted,
    Cancelled,
    Interrupted,
    Failed,
    ProgressStalled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub outcome: RunOutcome,
    pub steps: u64,
    pub tools: u64,
    pub known_tokens: u64,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub unmeasured_requests: u64,
    #[serde(default)]
    pub token_budget_overrun: u64,
    pub workspace_diff: Option<Artifact>,
    pub workspace_snapshot: Option<Snapshot>,
    pub verified_checks: Vec<completion::VerifiedCheck>,
    pub missing_criteria: Vec<String>,
    #[serde(default)]
    pub missing_checks: Vec<completion::MissingCheck>,
    pub message: String,
}

pub struct RunControl<'a, EventObserver, TextObserver> {
    pub work: &'a WorkControl,
    pub on_event: EventObserver,
    pub on_text: TextObserver,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunLoop {
    #[default]
    Jiguang,
    /// Fresh-task comparison baseline. Completion is the model's own verdict.
    Minimal,
    /// The same fresh-task loop, with registered checks enforced on a finish proposal.
    MinimalWithCompletionGate,
}

fn validate_requested_regression(
    ledger: &Ledger,
    run: &Run,
    request: &RequestedRegressionRepair,
) -> Result<(), String> {
    let target = ledger
        .task
        .criterion(&request.criterion_id)
        .and_then(|check| check.after_write.as_deref())
        .filter(|path| ledger.task.names_path(std::path::Path::new(path)))
        .ok_or("A regression repair requires a registered check with a named trigger file.")?;
    if !run.review_before_completion || request.reason.trim().is_empty() {
        return Err("A regression repair requires review and an explicit reason.".into());
    }
    if ledger.pending.is_some() || ledger.pending_batch.is_some() {
        return Err(
            "Reconcile any pending tool before requesting a scoped regression repair.".into(),
        );
    }
    if !completion::missing(&ledger.task, &ledger.history, &run.baseline).is_empty() {
        return Err(format!(
            "Reverify the current workspace before requesting a repair of {target}."
        ));
    }
    Ok(())
}

pub async fn run_task(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    control: RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
) -> Result<RunReport, String> {
    run_task_with_loop(ledger, store, run, model, tools, control, RunLoop::Jiguang).await
}

pub async fn run_task_with_loop(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    mut run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    mut control: RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    run_loop: RunLoop,
) -> Result<RunReport, String> {
    if run_loop != RunLoop::Jiguang
        && (ledger.run.is_some()
            || run.review_before_completion
            || run.format_on_closeout.is_some()
            || run.profile.uses_change_plan())
    {
        return Err(
            "The minimal loop needs a fresh task with no change planning, automatic closeout or review.".into(),
        );
    }
    validate_run_contract(ledger, &run)?;
    if run.review_before_completion && model.preserves_request_prefix() {
        return Err("Contract review requires a model adapter that permits a new context.".into());
    }
    if let Some(request) = &run.repair_regression {
        validate_requested_regression(ledger, &run, request)?;
    }
    run.client = Some(model.client_id().into());
    let work = run_work_control(control.work, &run);
    start_run(ledger, store, &run, &mut control.on_event)?;
    let result = match run_loop {
        RunLoop::Jiguang => drive(ledger, store, &run, model, tools, &mut control, &work).await?,
        RunLoop::Minimal | RunLoop::MinimalWithCompletionGate => {
            minimal::drive(
                ledger,
                store,
                &run,
                model,
                tools,
                RunControl {
                    work: &work,
                    on_event: &mut control.on_event,
                    on_text: &mut control.on_text,
                },
                run_loop == RunLoop::MinimalWithCompletionGate,
            )
            .await?
        }
    };
    settle_run(
        ledger,
        store,
        tools,
        &work,
        result,
        run_loop,
        &mut control.on_event,
    )
    .await
}

/// Reconcile interrupted tools or settle an eligible format closeout without a model client.
/// Leave the ledger untouched when there is no local work to resume.
pub async fn run_local_resume(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    mut run: Run,
    tools: &mut impl ToolExecutor,
    mut control: RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    model_unavailable: &str,
) -> Result<Option<RunReport>, String> {
    let needs_recovery = ledger.pending.is_some() || ledger.pending_batch.is_some();
    if run.resumed_from.is_none()
        || run.repair_regression.is_some()
        || (!needs_recovery && !closeout_format::can_resume(ledger, &run))
    {
        return Ok(None);
    }
    validate_run_contract(ledger, &run)?;
    run.client = None;
    let work = run_work_control(control.work, &run);
    start_run(ledger, store, &run, &mut control.on_event)?;
    let result = if let Some((_, outcome, reason)) = stopped(&work) {
        (outcome, reason.into())
    } else if needs_recovery {
        match recover_pending(
            ledger,
            store,
            tools,
            run.acknowledge_uncertain,
            &mut control.on_event,
        )? {
            Some(message) => (RunOutcome::Blocked, message),
            None => (
                RunOutcome::NeedsInput,
                format!("Interrupted tool state recorded. {model_unavailable}"),
            ),
        }
    } else {
        closeout_format::resume(ledger, store, tools, &run, &mut control, &work)
            .await?
            .unwrap_or_else(|| (RunOutcome::NeedsInput, model_unavailable.into()))
    };
    settle_run(
        ledger,
        store,
        tools,
        &work,
        result,
        RunLoop::Jiguang,
        &mut control.on_event,
    )
    .await
    .map(Some)
}

fn validate_run_contract(ledger: &Ledger, run: &Run) -> Result<(), String> {
    if run.task_revision != ledger.task.revision {
        return Err("Run must use the current task revision.".into());
    }
    if !run.profile.uses_solution() && requires_solution_workflow(ledger) {
        return Err(
            "This task revision has an accepted solution. Resume with baseline-v4 or revise the task before changing workflows."
                .into(),
        );
    }
    if let Some(id) = &run.format_on_closeout
        && ledger.task.criterion(id).is_none()
    {
        return Err(format!("Unknown format-on-closeout check: {id}."));
    }
    if !run.profile.supports(&run.model) {
        return Err(format!(
            "Model binding does not support profile {}.",
            run.profile.label()
        ));
    }
    Ok(())
}

fn run_work_control(control: &WorkControl, run: &Run) -> WorkControl {
    let mut work = control.clone();
    work.deadline
        .get_or_insert_with(|| Instant::now() + Duration::from_secs(run.budget.seconds));
    work
}

fn start_run(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: &Run,
    observe: &mut impl FnMut(&Envelope),
) -> Result<(), String> {
    if ledger.run.is_some() && ledger.report.is_none() {
        let verified = ledger
            .has_interrupted_verified_snapshot(&run.baseline)
            .then_some(&run.baseline);
        let interrupted = report(
            ledger,
            RunOutcome::Interrupted,
            "Previous run lost its owner.",
            verified,
        );
        ledger.record(
            store,
            Event::RunSettled {
                report: interrupted,
            },
            observe,
        )?;
    }
    ledger.record(store, Event::RunStarted { run: run.clone() }, observe)
}

async fn settle_run(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    work: &WorkControl,
    (mut outcome, mut message): (RunOutcome, String),
    run_loop: RunLoop,
    observe: &mut impl FnMut(&Envelope),
) -> Result<RunReport, String> {
    let diff = if work.check().is_ok() {
        tools.changes(work).await
    } else {
        Ok(None)
    };
    let mut snapshot = None;
    if work.check().is_ok() {
        match tools.snapshot(work).await {
            Ok(current) => {
                if run_loop != RunLoop::Minimal
                    && outcome == RunOutcome::Completed
                    && !completion::missing(&ledger.task, &ledger.history, &current).is_empty()
                {
                    outcome = RunOutcome::Blocked;
                    message = "Workspace changed before settlement.".into();
                }
                snapshot = Some(current);
            }
            Err(error) if outcome == RunOutcome::Completed => {
                outcome = RunOutcome::Blocked;
                message = error;
            }
            Err(_) => {}
        }
    }
    if let Some((_, stopped_outcome, reason)) = stopped(work)
        && outcome != stopped_outcome
    {
        outcome = stopped_outcome;
        message = reason.into();
    }
    let mut report = report(ledger, outcome, message, snapshot.as_ref());
    match diff {
        Ok(diff) => report.workspace_diff = diff,
        Err(error) => report
            .message
            .push_str(&format!(" Workspace diff unavailable: {error}")),
    }
    ledger.record(
        store,
        Event::RunSettled {
            report: report.clone(),
        },
        observe,
    )?;
    Ok(report)
}

fn report(
    ledger: &Ledger,
    outcome: RunOutcome,
    message: impl Into<String>,
    snapshot: Option<&Snapshot>,
) -> RunReport {
    let applicable_snapshot =
        snapshot.filter(|_| ledger.pending.is_none() && ledger.pending_batch.is_none());
    let missing_checks = applicable_snapshot.map_or_else(
        || {
            ledger
                .task
                .acceptance_criteria
                .iter()
                .map(|criterion| completion::MissingCheck {
                    criterion_id: criterion.id.clone(),
                    reason: completion::MissingReason::EvidenceUnavailable,
                })
                .collect()
        },
        |snapshot| completion::gaps(&ledger.task, &ledger.history, snapshot),
    );
    RunReport {
        outcome,
        steps: ledger.run_attempts,
        tools: ledger.run_tools,
        known_tokens: ledger.run_tokens,
        estimated_tokens: ledger.estimated_tokens(),
        unmeasured_requests: ledger.unmeasured_requests(),
        token_budget_overrun: ledger.run.as_ref().map_or(0, |run| {
            run.budget
                .consumed(ledger)
                .saturating_sub(run.budget.token_limit())
        }),
        workspace_diff: None,
        workspace_snapshot: snapshot.cloned(),
        verified_checks: applicable_snapshot.map_or_else(Vec::new, |snapshot| {
            completion::verified(&ledger.task, &ledger.history, snapshot)
        }),
        missing_criteria: missing_checks
            .iter()
            .map(|check| check.criterion_id.clone())
            .collect(),
        missing_checks,
        message: message.into(),
    }
}

async fn drive(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: &Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
) -> Result<(RunOutcome, String), String> {
    let cancel = &work.cancel;
    let deadline = work.deadline.expect("run has a deadline");
    if let Some((_, outcome, message)) = stopped(work) {
        return Ok((outcome, message.into()));
    }
    if ledger.task.acceptance_criteria.is_empty() {
        return Ok((
            RunOutcome::NeedsInput,
            "Define at least one acceptance check.".into(),
        ));
    }
    if let Some(message) = recover_pending(
        ledger,
        store,
        tools,
        run.acknowledge_uncertain,
        &mut control.on_event,
    )? {
        return Ok((RunOutcome::Blocked, message));
    }
    let revision_start = ledger.history.len() - ledger.revision_history().len();
    let recovery_start = ledger
        .recovery_start
        .unwrap_or(ledger.history.len())
        .max(revision_start);
    let refresh_recovered_solution = run.profile.uses_solution()
        && !model.preserves_request_prefix()
        && ledger.history[recovery_start..].iter().any(|entry| {
            entry
                .confirmed_file_edits()
                .iter()
                .any(|edit| edit.before.as_deref() != Some(edit.after.as_str()))
        });

    let project_instructions = match tools.project_instructions(work) {
        Ok(instructions) => instructions,
        Err(error) => return Ok((RunOutcome::Blocked, error)),
    };
    let adaptive = run.profile == ProfileId::Adaptive;
    let run_history_start = ledger.history.len();
    let mut stall = StallGuard::default();
    let mut feedback = String::new();
    let mut completion_retries = completion::CloseoutRetries::default();
    let mut retry_count = 0;
    let mut output_retry_count = 0;
    let mut scoped_retry_input = None;
    let mut opening_input = None;
    let mut nearby_window_input = None;
    let mut first_edit_reads = 0_u8;
    let mut restored_source = SourceCoverage::default();
    let last_soft_compaction = Cell::new(None);
    let mut legacy_byte_cap = None;
    let mut output_budget = run.budget.initial_output();
    let mut previous_prefix = Vec::new();
    let verified_resume = ledger.resumed_verified_closeout
        && (!run.profile.uses_solution()
            || !solution::delivery_pending(ledger, &run.baseline, run.profile));
    let mut try_resumed_closeout = !verified_resume && run.format_on_closeout.is_some();
    let scope = ReplayScope {
        binding: &run.model,
        version: model.replay_version(),
        profile: run.profile,
        client: model.client_id(),
    };
    let mut recovery = Recovery::new(ledger, run, model.preserves_request_prefix());
    let mut review: Option<ContractReview> = None;
    let model_has_commands = (!ledger.task.allowed_commands.is_empty()
        || !run.granted_commands.is_empty())
        && !closeout_format::formatter_only_for_model(ledger, run);
    let model_tools = run
        .profile
        .runtime_tools(model_has_commands, model.preserves_request_prefix());
    loop {
        if cancel.is_cancelled() {
            return Ok((RunOutcome::Cancelled, "Run cancelled.".into()));
        }
        let context_retry = match ContextRetry::pending(
            ledger.context_limit_recovery.as_ref(),
            run.budget.input_bytes,
        ) {
            Ok(retry) => retry,
            Err(reason) => return Ok((RunOutcome::Blocked, reason)),
        };
        let remaining_tokens = run.budget.remaining(ledger);
        if Instant::now() >= deadline {
            return Ok((
                RunOutcome::BudgetExhausted,
                WorkStop::Deadline.message().into(),
            ));
        }
        let solution_snapshot = if run.profile.uses_solution() {
            match tools.snapshot(work).await {
                Ok(snapshot) => Some(snapshot),
                Err(error) => return Ok((RunOutcome::Blocked, error)),
            }
        } else {
            None
        };
        let planned_tool = match &solution_snapshot {
            Some(workspace) => solution::next_tool(ledger, run, workspace),
            None => change_plan::next_check(ledger, run),
        };
        if !verified_resume
            && let Some(check) = planned_tool.or_else(|| {
                adaptive
                    .then(|| early_checks::next_after_adaptive_edit(ledger, run))
                    .flatten()
            })
        {
            queue_runtime_tool(ledger, store, check, &mut control.on_event)?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(outcome);
            }
            continue;
        }
        let model_stop = model_budget_stop(&run.budget, ledger.run_attempts, remaining_tokens);
        if !verified_resume
            && model_stop.is_none()
            && let Some(check) = early_checks::next_check(ledger, run.budget.tools, |id| {
                solution_snapshot.as_ref().is_none_or(|workspace| {
                    !solution::defers_triggered_check(ledger, workspace, id)
                })
            })
            .or_else(|| {
                (!adaptive)
                    .then(|| {
                        behavior::next_check(ledger, run)
                            .or_else(|| early_checks::after_first_source_edit(ledger, run))
                    })
                    .flatten()
            })
        {
            queue_runtime_tool(ledger, store, check, &mut control.on_event)?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(outcome);
            }
            continue;
        }
        // Resumed formatting and verification use the local tool and time budgets.
        if std::mem::take(&mut try_resumed_closeout)
            && let Some(outcome) =
                closeout_format::resume(ledger, store, tools, run, control, work).await?
        {
            return Ok(outcome);
        }
        if let Some(reason) = model_stop {
            if verified_resume {
                return Ok((RunOutcome::BudgetExhausted, reason));
            }
            return settle_model_limit(ledger, store, tools, run, control, work, reason).await;
        }
        let workspace = match solution_snapshot {
            Some(snapshot) => snapshot,
            None => match tools.snapshot(work).await {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok((RunOutcome::Blocked, error)),
            },
        };
        if verified_resume && workspace != run.baseline {
            return Ok((
                RunOutcome::Blocked,
                "The verified workspace changed before closeout could resume.".into(),
            ));
        }
        let missing = completion::missing(&ledger.task, &ledger.history, &workspace);
        let solution_pending = run.profile.uses_solution()
            && solution::delivery_pending(ledger, &workspace, run.profile);
        if ledger.review_finding.as_ref().is_some_and(|finding| {
            finding.externally_reported && !finding.edited && workspace != finding.snapshot
        }) {
            return Ok((
                RunOutcome::Blocked,
                "The workspace changed before the scoped regression repair.".into(),
            ));
        }
        let review_repair = run
            .review_before_completion
            .then(|| ReviewRepair::for_workspace(ledger, &workspace))
            .flatten()
            .filter(|repair| run.profile.uses_version_id() || repair.finding.externally_reported);
        let review_turn = if run.review_before_completion
            && missing.is_empty()
            && !solution_pending
            && review_repair.is_none()
        {
            if review
                .as_ref()
                .is_none_or(|current| current.snapshot != workspace)
            {
                match ContractReview::capture(tools, &workspace, ledger, work).await {
                    Ok(captured) => review = Some(captured),
                    Err(error) => return Ok((RunOutcome::Blocked, error)),
                }
            }
            review.as_ref()
        } else {
            review = None;
            None
        };
        let remaining_tools = run.budget.tools.saturating_sub(ledger.run_tools);
        let mut delivery = (!adaptive)
            .then(|| delivery::DeliveryBudget::plan(ledger, &missing, remaining_tools))
            .flatten();
        let changed_paths = request::changed_paths(ledger);
        let near_delivery = early_checks::near_delivery_budget(run, remaining_tokens);
        if !changed_paths.is_empty()
            && (near_delivery || missing.len() < ledger.task.acceptance_criteria.len())
            && let Some(plan) = &mut delivery
        {
            plan.observe_pending_file(|path| tools.file_is_missing(path, work));
        }
        let delivery_action = (!adaptive)
            .then(|| {
                early_checks::legacy_delivery_action(
                    ledger,
                    run,
                    &workspace,
                    &missing,
                    delivery.as_ref(),
                    near_delivery,
                    model.preserves_request_prefix(),
                )
            })
            .flatten();
        let runtime_actions = if let Some(repair) = &review_repair {
            repair
                .observation(&ledger.history)
                .is_none()
                .then(|| repair.read())
                .into_iter()
                .collect()
        } else if let Some(action) = delivery_action {
            vec![action]
        } else if let Some(read) = review_turn.and_then(|review| {
            review
                .inspect_unmodified_named_path(
                    &ledger.history,
                    remaining_tools,
                    ledger.task.acceptance_criteria.len(),
                )
                .filter(|action| {
                    matches!(action, ToolCall::ReadFile { path, .. }
                    if !tools.file_is_missing(std::path::Path::new(path), work))
                })
                .or_else(|| review.read_omitted_regression(ledger, remaining_tools))
                .or_else(|| {
                    run.profile
                        .uses_version_id()
                        .then(|| review.read_regression_setup(ledger, remaining_tools))
                        .flatten()
                })
        }) {
            vec![read]
        } else if adaptive {
            Vec::new()
        } else if let Some(read) = recovery.prepare_formatter_read(ledger, run, &workspace) {
            vec![read]
        } else {
            match recovery
                .prepare_signature_lint(ledger, run, &workspace)
                .or_else(|| recovery.prepare_registered_regression(ledger, run, &workspace))
                .or_else(|| recovery.prepare_check_repair(ledger, run, &workspace))
            {
                Some(RecoveryEntry::Read(calls)) => calls,
                _ if !model.preserves_request_prefix() => recovery
                    .prepare_regression_example(
                        ledger,
                        run,
                        &workspace,
                        &missing,
                        delivery.as_ref(),
                    )
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            }
        };
        if !verified_resume && !runtime_actions.is_empty() {
            for action in runtime_actions {
                queue_runtime_tool(ledger, store, action, &mut control.on_event)?;
                if let Some(outcome) =
                    execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang)
                        .await?
                {
                    return Ok(outcome);
                }
            }
            continue;
        }
        let observed_checks = request::observed_checks(ledger, run, &workspace);
        let historical_baseline_failures = request::historical_baseline_failures(ledger, run);
        let guidance = if model.preserves_request_prefix() {
            &run.user_input
        } else {
            ledger.prompt_user_input()
        };
        let (user_input, trailing_user_input) = run.profile.place_user_input(guidance);
        let pending_creation = delivery
            .as_ref()
            .and_then(delivery::DeliveryBudget::pending_path)
            .filter(|path| !model.preserves_request_prefix() && tools.file_is_missing(path, work));
        let retry_feedback = if ledger.run_attempts == 0
            && workspace == run.baseline
            && !model.preserves_request_prefix()
        {
            &ledger.invalid_reply_feedback
        } else {
            &feedback
        };
        let behavior_feedback =
            if run.profile.uses_solution() && (!adaptive || requires_solution_workflow(ledger)) {
                Some(format!(
                    "{retry_feedback}\n{}",
                    solution::guidance(ledger, &workspace, context_retry.is_some())
                ))
            } else if run.profile.uses_change_plan() {
                [
                    Some(retry_feedback.to_string()),
                    change_plan::guidance(ledger, &workspace),
                    change_plan::failure_feedback(ledger, &workspace),
                ]
                .into_iter()
                .flatten()
                .reduce(|first, line| format!("{first}\n{line}"))
            } else {
                behavior::feedback(ledger, run, &workspace)
                    .map(|behavior| [retry_feedback.as_str(), &behavior].join("\n"))
            };
        let mut context = Context {
            task: &ledger.task,
            project_instructions: project_instructions.as_deref(),
            baseline: &run.baseline,
            workspace: &workspace,
            changed_paths: &changed_paths,
            missing_criteria: &missing,
            observed_checks: &observed_checks,
            historical_baseline_failures: &historical_baseline_failures,
            remaining_tool_calls: remaining_tools,
            remaining_tokens,
            delivery: delivery.as_ref(),
            pending_creation,
            discovery_streak: if run.profile.compacts_discovery() {
                ledger
                    .resumed_discovery(&workspace)
                    .unwrap_or(&ledger.history[run_history_start..])
                    .iter()
                    .rev()
                    .take_while(|exchange| exchange.intent.effect == Effect::ReadOnly)
                    .filter(|exchange| successful_discovery(exchange))
                    .count()
            } else {
                0
            },
            user_input,
            trailing_user_input,
            profile: run.profile,
            tools: &model_tools,
            granted_commands: &run.granted_commands,
            feedback: behavior_feedback.as_deref().unwrap_or(retry_feedback),
            retrying_truncated_output: ledger.output_limit_recovery.is_some(),
            solution_pending,
            solution_edits_pending: solution_pending
                && solution::defers_automatic_closeout(ledger, &workspace),
            omitted_tool_exchanges: 0,
            source_history_start: ledger.source_history_start,
            history: &ledger.history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: ledger.recovery_start,
        };
        let mut repair_view = (!adaptive).then(|| recovery.view(&context)).flatten();
        let preparation_read = || {
            let failures = context.current_failures();
            if ledger.run_attempts > 0
                && context.failed_repair().is_none()
                && !context.restores_truncated_prewrite()
                && !context.has_fixture_cli_argument_error()
                && context.located_runtime_failure(&failures).is_none()
            {
                return None;
            }
            let windows = context.verification_windows(&failures);
            context.verification_read(&windows).or_else(|| {
                // A final model request cannot ask for a read and still consume its result.
                (run.budget.steps == 1)
                    .then(|| context.verification_support_read(&windows))
                    .flatten()
            })
        };
        if !verified_resume
            && !adaptive
            && repair_view.is_none()
            && review_turn.is_none()
            && review_repair.is_none()
            && !model.preserves_request_prefix()
            && let Some(read) = preparation_read()
        {
            queue_runtime_tool(ledger, store, read, &mut control.on_event)?;
            if let Some(outcome) =
                execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
            {
                return Ok(outcome);
            }
            continue;
        }
        let checkpoint_through = ((adaptive
            || run.budget.uses_window_history()
                && !model.preserves_request_prefix()
                && !context.can_focus_first_edit())
            && context.recovery_start.is_none()
            && ledger.pending.is_none()
            && ledger.pending_batch.is_none())
        .then(|| {
            ledger
                .context_checkpoint
                .as_ref()
                .map_or(0, |item| item.through_exchange)
        });
        let truncated_output = ledger
            .output_limit_recovery
            .as_ref()
            .and_then(|recovery| recovery.reserved_output);
        let retry_output = truncated_output
            .unwrap_or_default()
            .saturating_mul(2)
            .min(run.budget.max_output());
        let PreparedRequest {
            checkpoint,
            bytes: request,
            completion_only,
            repair_only,
            repair_inspection,
            compact_delivery,
            cli_contract,
            cli_edit_ready,
            cli_dependency,
            verification_edit,
            compact_named_review,
            review_decision,
            first_action,
            visible_source,
            presented_reads,
            omitted_read_exchanges,
            allowed_actions,
            token_reservation,
            calibration_sample,
            tool_recovery_batch,
            ..
        } = match request::prepare_request(
            &mut context,
            repair_view.as_ref(),
            review_turn,
            review_repair.as_ref(),
            scope,
            model,
            RequestLimits {
                verified_resume,
                input_bytes: context_retry
                    .as_ref()
                    .map_or(legacy_byte_cap.unwrap_or(run.budget.input_bytes), |retry| {
                        retry.byte_cap
                    }),
                previous_prefix: &previous_prefix,
                window: run.budget.window(),
                checkpoint_through,
                native_history_start: ledger
                    .context_checkpoint
                    .as_ref()
                    .map_or(0, |item| item.native_history_start),
                context_retry_ceiling: context_retry.as_ref().and_then(|retry| retry.byte_ceiling),
                rejected_input_tokens: context_retry
                    .as_ref()
                    .and_then(|retry| retry.rejected_input_tokens),
                soft_compaction: run
                    .budget
                    .model_policy
                    .as_ref()
                    // Let the model see valid supplied or resumed evidence before
                    // reconsidering its value after the first settled tool turn.
                    .filter(|_| !ledger.run_history().is_empty())
                    .map(|policy| SoftCompaction {
                        strategy: policy.strategy,
                        last_attempt: &last_soft_compaction,
                    }),
                has_task_token_limit: run.budget.uses_task_token_budget()
                    && run.budget.task_tokens.is_some(),
                remaining_tokens,
                output_budget: output_budget.max(retry_output),
                truncated_output,
                calibration: &ledger.input_calibration,
                opening_input: opening_input.as_ref(),
                nearby_window_input: nearby_window_input.as_ref(),
                scoped_retry_input: scoped_retry_input.as_ref(),
                review_usage: &ledger.review_usage,
                first_edit_reads,
                remaining_requests: run.budget.steps.saturating_sub(ledger.run_attempts),
                active_tool_rejection: ledger.tool_recovery.active_batch(),
            },
        ) {
            Ok(prepared) => prepared,
            Err(outcome) => {
                if outcome.0 != RunOutcome::BudgetExhausted {
                    return Ok(outcome);
                }
                match (!adaptive)
                    .then(|| recovery.enter(ledger, run, &workspace))
                    .flatten()
                {
                    Some(RecoveryEntry::WithSource) => continue,
                    Some(RecoveryEntry::Read(calls)) => {
                        for call in calls {
                            queue_runtime_tool(ledger, store, call, &mut control.on_event)?;
                            if let Some(stop) = execute_batch(
                                ledger,
                                store,
                                tools,
                                run,
                                control,
                                work,
                                RunLoop::Jiguang,
                            )
                            .await?
                            {
                                return Ok(stop);
                            }
                        }
                        continue;
                    }
                    None => {
                        return settle_model_limit(
                            ledger, store, tools, run, control, work, outcome.1,
                        )
                        .await;
                    }
                }
            }
        };
        if let Some((through_exchange, reason)) = checkpoint {
            let recovery_reads = if refresh_recovered_solution {
                solution::recovery_reads(ledger, run, &workspace, through_exchange)
            } else {
                Vec::new()
            };
            let checkpoint = ContextCheckpoint {
                task_revision: ledger.task.revision,
                event_cursor: ledger.version,
                through_exchange,
                native_history_start: ledger.history.len(),
                workspace: workspace.clone(),
                reason,
            };
            ledger.record(
                store,
                Event::ContextCheckpointed { checkpoint },
                &mut control.on_event,
            )?;
            for call in recovery_reads {
                queue_runtime_tool(ledger, store, call, &mut control.on_event)?;
                if let Some(outcome) =
                    execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang)
                        .await?
                {
                    return Ok(outcome);
                }
            }
            continue;
        }
        if repair_only
            && !repair_inspection
            && let Some(view) = &mut repair_view
        {
            view.remove_sibling_inspection();
        }
        let dispatch_focused_checks = repair_only
            && repair_view
                .as_ref()
                .is_some_and(|view| view.needs_full_verification());
        let repair_recheck = repair_view
            .as_ref()
            .filter(|_| repair_only && !dispatch_focused_checks)
            .and_then(|view| view.recheck_criterion())
            .map(|id| ToolCall::Verify {
                criterion_id: id.to_owned(),
            });
        if let Some((_, outcome, message)) = stopped(work) {
            return Ok((outcome, message.into()));
        }
        let attempts = ledger.run_attempts + 1;
        let repairing_review = review_repair.is_some();
        let scoped_wire = (repairing_review
            && attempts < run.budget.steps
            && model.supports_receipt_calibration())
        .then(|| request.clone());
        let opening_wire = (context.is_opening_discovery()
            && !model.preserves_request_prefix()
            && model.supports_receipt_calibration()
            && token_reservation.is_some_and(|reservation| {
                matches!(
                    reservation.input.method,
                    crate::model::InputEstimateMethod::EncodedBytes
                        | crate::model::InputEstimateMethod::ReceiptCalibrated
                )
            }))
        .then(|| request.clone());
        let window_wire = (run.budget.window().is_some()
            && attempts < run.budget.steps
            && !completion_only
            && token_reservation.is_some()
            && model.supports_receipt_calibration())
        .then(|| MeteredWire::capture_large_prompt(&request))
        .flatten();
        let request_bytes = request.len();
        let start = store.append(
            &ledger.task.id,
            ledger.version,
            Some(&run.id),
            &Event::ModelStarted {
                cache_prefix: CachePrefixTrace::compare(
                    &mut previous_prefix,
                    model.cache_prefix_fingerprints(&request),
                ),
                attempt: attempts,
                input_bytes: request_bytes,
                tool_recovery_batch,
                completion_only,
                contract_review: review_turn.is_some(),
                token_reservation,
            },
        )?;
        (control.on_event)(&start);
        let request_time = Duration::from_secs(run.budget.request_seconds)
            .min(deadline.saturating_duration_since(Instant::now()));
        let model_reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ModelError::new(ModelErrorKind::Cancelled, "Model request cancelled.")),
            result = timeout(request_time, model.next_turn(request, &mut control.on_text)) =>
                result.unwrap_or_else(|_| Err(ModelError::new(ModelErrorKind::Timeout, "Model request timed out."))),
        };
        let decoded_reply = model_reply.is_ok();
        let result = model_reply.and_then(|reply| {
            tool_admission::check_turn(reply, ledger, scope, |mut reply| {
                if let Some(advertised) = &allowed_actions
                    && workflow::reject_unavailable(&mut reply, advertised)
                {
                    return Ok((reply, false));
                }
                if adaptive && tool_admission::reject_unbound_edit(&mut reply, ledger) {
                    return Ok((reply, false));
                }
                if let Some(repair) = &review_repair {
                    normalize_review_edit(&mut reply, repair, ledger, scope)?;
                }
                if compact_named_review && let Some(review) = review_turn {
                    review
                        .validate_named_review(&mut reply.turn)
                        .map_err(|message| ModelError {
                            kind: ModelErrorKind::InvalidOutput,
                            message: message.into(),
                            usage: reply.usage,
                            retry_after_ms: None,
                        })?;
                    if matches!(reply.turn, ModelTurn::Finish { .. })
                        && context.has_named_tool_description(review)
                    {
                        reply.turn = ModelTurn::NeedsInput {
                            message:
                                "The focused description check has no full-diff review verdict."
                                    .into(),
                        };
                    }
                }
                if run.profile.uses_version_id()
                    && let Some(finding) = review_turn.and_then(|review| {
                        review.regression_assertion(&ledger.task, &ledger.history)
                    })
                {
                    finding
                        .validate(&mut reply.turn)
                        .map_err(|message| ModelError {
                            kind: ModelErrorKind::InvalidOutput,
                            message: message.into(),
                            usage: reply.usage,
                            retry_after_ms: None,
                        })?;
                }
                if completion_only {
                    let mut reply = normalize_completion_only(reply, review_decision)?;
                    validate_planned_reply(&mut reply, ledger, run, &workspace)?;
                    return Ok((reply, false));
                }
                let repair = repair_view.as_ref().filter(|_| repair_only);
                let guide_paths = if cli_contract {
                    Context::instruction_docs(project_instructions.as_deref())
                } else {
                    Vec::new()
                };
                let mode = match first_action {
                    Some(action) => {
                        DeliveryMode::FirstAction(action, &visible_source, &restored_source)
                    }
                    None if compact_delivery => DeliveryMode::Regression,
                    None if cli_contract => DeliveryMode::CliContract(
                        &guide_paths,
                        &visible_source,
                        pending_creation,
                        cli_edit_ready,
                        cli_dependency.as_ref(),
                    ),
                    None if let Some(scope) = verification_edit.as_ref() => {
                        DeliveryMode::VerificationEdit(scope)
                    }
                    None => DeliveryMode::Normal(pending_creation, &visible_source),
                };
                let (mut reply, restores_source) =
                    validate_reply(reply, repair, delivery.as_ref(), mode, ledger, scope)?;
                validate_planned_reply(&mut reply, ledger, run, &workspace)?;
                Ok((reply, restores_source))
            })
        });
        ledger.apply(start)?;
        let (usage, error) = match &result {
            Ok((reply, _)) => (reply.usage, None),
            Err(error) => (error.usage, Some(error.clone())),
        };
        let rejected_tools = matches!(
            &result,
            Ok((
                ModelReply {
                    turn: ModelTurn::RejectedTools { .. },
                    ..
                },
                _
            ))
        );
        opening_input = MeteredWire::from_opening(
            opening_wire.filter(|_| result.is_ok() && !rejected_tools),
            usage,
            token_reservation,
        );
        nearby_window_input = MeteredWire::from_receipt(
            window_wire.filter(|_| result.is_ok() && !rejected_tools),
            usage,
            token_reservation,
        );
        scoped_retry_input = if rejected_tools {
            MeteredWire::from_receipt(scoped_wire, usage, token_reservation)
        } else {
            MeteredWire::from_rejection(
                scoped_wire,
                error.as_ref().filter(|_| decoded_reply),
                token_reservation,
            )
        };
        let metered_response = error.as_ref().is_none_or(|error| {
            input_calibration::accepts_failure_receipt(run.profile, error.kind, decoded_reply)
        });
        ledger.record(
            store,
            Event::ModelFinished {
                cache_usage: model.take_request_cache_usage(),
                usage,
                error,
                input_sample: calibration_sample.filter(|_| metered_response && usage.is_some()),
                tool_rejection: result.as_ref().ok().and_then(|(reply, _)| {
                    tool_admission::settlement(
                        reply,
                        scope,
                        !dispatch_focused_checks
                            && !compact_delivery
                            && repair_recheck.is_none()
                            && review_turn.is_none(),
                    )
                }),
            },
            &mut control.on_event,
        )?;
        let accounted_tokens = run.budget.consumed(ledger);
        if accounted_tokens > run.budget.token_limit() {
            return Ok((
                RunOutcome::BudgetExhausted,
                format!(
                    "Reported usage exceeded the token budget by {}.",
                    accounted_tokens - run.budget.token_limit()
                ),
            ));
        }
        if adaptive
            && !run.budget.request_policy().is_legacy()
            && usage.is_none()
            && (result.is_ok()
                || result.as_ref().is_err_and(|error| {
                    matches!(
                        error.kind,
                        ModelErrorKind::Retryable
                            | ModelErrorKind::InvalidOutput
                            | ModelErrorKind::OutputLimit
                            | ModelErrorKind::Timeout
                    )
                }))
        {
            return Ok((
                RunOutcome::Failed,
                "The model request has no terminal usage receipt. Its reservation remains held."
                    .into(),
            ));
        }
        let (turn, assistant_replay, restores_source) = match result {
            Ok((reply, restores_source)) => {
                retry_count = 0;
                output_retry_count = 0;
                output_budget = run.budget.initial_output();
                if !run.budget.uses_window_history()
                    && !run.profile.uses_solution()
                    && let Some(retry) = &context_retry
                    && retry.byte_ceiling.is_some()
                {
                    // Older profiles scoped the byte limit to the rest of this Run.
                    legacy_byte_cap = Some(retry.byte_cap);
                }
                (reply.turn, reply.assistant_replay, restores_source)
            }
            Err(error) => {
                if error.kind == ModelErrorKind::ContextLimit
                    && legacy_byte_cap.is_none()
                    && matches!(
                        ledger.context_limit_recovery,
                        Some(ContextLimitRecovery::Retry { .. })
                    )
                {
                    continue;
                }
                if error.kind != ModelErrorKind::Cancelled
                    && error.kind != ModelErrorKind::ContextLimit
                    && let Some(ContextLimitRecovery::Blocked { message }) =
                        &ledger.context_limit_recovery
                {
                    return Ok((RunOutcome::Blocked, message.clone()));
                }
                let provider_delay = error.retry_after_ms;
                if error.hit_output_limit() {
                    let sent_output =
                        token_reservation.map_or(output_budget, |reserved| reserved.output_tokens);
                    output_budget = sent_output
                        .saturating_mul(2)
                        .max(output_budget)
                        .min(run.budget.max_output());
                }
                let attempts =
                    if error.hit_output_limit() && !run.budget.request_policy().is_legacy() {
                        &mut output_retry_count
                    } else {
                        &mut retry_count
                    };
                match decide_model_failure(error, *attempts, run.profile.invalid_output_hint()) {
                    FailureAction::Retry {
                        next_retry_count,
                        backoff,
                        feedback: next_feedback,
                    } => {
                        *attempts = next_retry_count;
                        feedback = next_feedback;
                        match retry_delay(
                            backoff,
                            provider_delay,
                            deadline.saturating_duration_since(Instant::now()),
                            model_budget_stop(
                                &run.budget,
                                ledger.run_attempts,
                                run.budget.token_limit() - accounted_tokens,
                            )
                            .is_none(),
                        ) {
                            Ok(Some(delay)) => tokio::select! {
                                _ = cancel.cancelled() => {},
                                _ = sleep(delay) => {},
                            },
                            Ok(None) => {}
                            Err(reason) => return Ok((RunOutcome::BudgetExhausted, reason.into())),
                        }
                    }
                    FailureAction::Stop { outcome, message } => return Ok((outcome, message)),
                }
                continue;
            }
        };
        match turn {
            ModelTurn::RejectedTools { .. } => {
                if let Some(end) = tool_admission::stop(ledger) {
                    return Ok(end);
                }
            }
            ModelTurn::NeedsInput { message } => return Ok((RunOutcome::NeedsInput, message)),
            ModelTurn::RepairRegression {
                criterion_id,
                message,
            } => {
                let Some((review, request)) =
                    review_turn.filter(|_| review_decision).and_then(|review| {
                        let request =
                            review.request_repair(&ledger.task, &criterion_id, &message)?;
                        Some((review, request))
                    })
                else {
                    return Ok((RunOutcome::NeedsInput, message));
                };
                match tools.snapshot(work).await {
                    Ok(snapshot) if snapshot == review.snapshot => {}
                    Ok(_) => {
                        return Ok((
                            RunOutcome::Blocked,
                            "Workspace changed during contract review.".into(),
                        ));
                    }
                    Err(error) => return Ok((RunOutcome::Blocked, error)),
                }
                ledger.record(store, request, &mut control.on_event)?;
                feedback.clear();
            }
            ModelTurn::Finish { message } => {
                let snapshot = match tools.snapshot(work).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Ok((RunOutcome::Blocked, error)),
                };
                if verified_resume && snapshot != run.baseline {
                    return Ok((
                        RunOutcome::Blocked,
                        "The workspace changed during resumed closeout.".into(),
                    ));
                }
                if review_turn.is_some_and(|review| review.snapshot != snapshot) {
                    return Ok((
                        RunOutcome::Blocked,
                        "Workspace changed during contract review.".into(),
                    ));
                }
                let snapshot = match verify_triggered_closeout(
                    ledger, store, tools, run, control, work, snapshot,
                )
                .await?
                {
                    Ok(snapshot) => snapshot,
                    Err(outcome) => return Ok(outcome),
                };
                // Triggered checks can settle on a newer snapshot than the model saw.
                if run.profile.uses_solution()
                    && solution::delivery_pending(ledger, &snapshot, run.profile)
                {
                    feedback = "Completion deferred. The accepted solution still needs proof on the current workspace. Use any new failed checks to continue.".into();
                    continue;
                }
                let gaps = completion::gaps(&ledger.task, &ledger.history, &snapshot);
                let missing: Vec<_> = gaps
                    .iter()
                    .map(|check| check.criterion_id.clone())
                    .collect();
                ledger.record(
                    store,
                    Event::CompletionEvaluated {
                        snapshot,
                        missing: missing.clone(),
                        missing_checks: gaps.clone(),
                        candidate: message.clone(),
                    },
                    &mut control.on_event,
                )?;
                if missing.is_empty() && (!run.review_before_completion || review_turn.is_some()) {
                    return Ok((RunOutcome::Completed, message));
                }
                if missing.is_empty() {
                    feedback = "Passing checks are current. Review the task contract on the resulting workspace before finishing.".into();
                    continue;
                }
                let explanation = gaps
                    .iter()
                    .map(|check| format!("{} ({})", check.criterion_id, check.reason))
                    .collect::<Vec<_>>()
                    .join(", ");
                if ledger.run_attempts == run.budget.steps
                    || !completion_retries.allow_feedback(missing.len())
                {
                    return Ok((
                        RunOutcome::Blocked,
                        format!(
                            "Completion requires passing checks: {}. Model reported: {message}",
                            explanation
                        ),
                    ));
                }
                feedback = format!(
                    "Completion rejected. Checks still required: {explanation}. Use current failure evidence to repair before rechecking. Run verify for checks that are missing or stale."
                );
            }
            turn => {
                // A full reservation without a receipt cannot prove this batch is affordable.
                if usage.is_none()
                    && run.budget.token_limit() - accounted_tokens < MIN_MODEL_REQUEST_TOKENS
                {
                    return Ok((
                        RunOutcome::BudgetExhausted,
                        "The model did not report usage and its reservation exhausted the token budget."
                            .into(),
                    ));
                }
                let focused =
                    dispatch_focused_checks || compact_delivery || repair_recheck.is_some();
                let replay_native = !focused && review_turn.is_none();
                if focused || repairing_review {
                    match tools.snapshot(work).await {
                        Ok(current) if current == workspace => {}
                        Ok(_) => {
                            return Ok((
                                RunOutcome::Blocked,
                                "The workspace changed while preparing the localized repair."
                                    .into(),
                            ));
                        }
                        Err(error) => return Ok((RunOutcome::Blocked, error)),
                    }
                }
                let calls = match turn {
                    ModelTurn::Tool(call) => vec![call],
                    ModelTurn::ToolBatch { calls } => calls,
                    _ => unreachable!("non-tool turns handled above"),
                };
                let before_batch = ledger.history.len();
                // Replay focused edits as observations because their request can use a different thinking mode.
                let calls = calls
                    .into_iter()
                    .map(|request| PlannedTool {
                        execution_id: uuid::Uuid::new_v4().to_string(),
                        call: request.call,
                        replay: request.provider_call.filter(|_| replay_native).map(|call| {
                            CallReplay {
                                binding: run.model.clone(),
                                version: scope.version,
                                profile: run.profile,
                                client: Some(scope.client.into()),
                                call,
                            }
                        }),
                    })
                    .collect();
                ledger.record(
                    store,
                    Event::ToolBatchAccepted {
                        batch_id: uuid::Uuid::new_v4().to_string(),
                        calls,
                        assistant_replay: assistant_replay.filter(|_| replay_native),
                    },
                    &mut control.on_event,
                )?;
                if let Some(outcome) =
                    execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang)
                        .await?
                {
                    return Ok(outcome);
                }
                if (dispatch_focused_checks || repair_recheck.is_some())
                    && ledger
                        .history
                        .last()
                        .and_then(|entry| entry.confirmed_single_file_edit())
                        .is_some()
                {
                    recovery.record_edit_attempt();
                }
                if first_action.is_some()
                    && let Some(entry) = ledger.history.last().filter(|entry| {
                        matches!(entry.intent.call, ToolCall::ReadFile { .. })
                            && entry.result.status == ToolStatus::Ok
                    })
                {
                    first_edit_reads = first_edit_reads.saturating_add(1);
                    if restores_source {
                        restored_source.record_observation(entry);
                    }
                }
                let cli_edited = cli_contract
                    && ledger.history[before_batch..]
                        .iter()
                        .any(|entry| entry.confirmed_single_file_edit().is_some());
                let check = repair_recheck.or_else(|| {
                    cli_edited.then(|| ToolCall::Verify {
                        criterion_id: "behavior".into(),
                    })
                });
                if let Some(check) = check {
                    if cli_edited
                        || ledger
                            .history
                            .last()
                            .and_then(|entry| entry.confirmed_single_file_edit())
                            .is_some()
                    {
                        queue_runtime_tool(ledger, store, check, &mut control.on_event)?;
                        if let Some(outcome) = execute_batch(
                            ledger,
                            store,
                            tools,
                            run,
                            control,
                            work,
                            RunLoop::Jiguang,
                        )
                        .await?
                        {
                            return Ok(outcome);
                        }
                    }
                } else if closeout_format::verify_after_batch(
                    ledger,
                    run,
                    before_batch,
                    focused || verification_edit.is_some() || review_turn.is_some(),
                ) && let Some(outcome) =
                    closeout_format::verify_edit(ledger, store, tools, run, control, work).await?
                {
                    return Ok(outcome);
                }
                feedback = match stall.observe_batch(
                    &ledger.history[run_history_start..],
                    before_batch - run_history_start,
                    &presented_reads,
                    omitted_read_exchanges.saturating_sub(run_history_start),
                ) {
                    ToolProgress::Continue => String::new(),
                    ToolProgress::Redirect(message) => message,
                    ToolProgress::Stalled => {
                        return Ok((
                            RunOutcome::ProgressStalled,
                            "Three consecutive tool batches yielded no new evidence.".into(),
                        ));
                    }
                };
            }
        }
    }
}

async fn settle_model_limit(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    mut reason: String,
) -> Result<(RunOutcome, String), String> {
    let triggered = ledger.task.acceptance_criteria.iter().any(|check| {
        check.after_write.as_deref().is_some_and(|path| {
            completion::wrote_path(ledger.revision_history(), std::path::Path::new(path))
        })
    });
    if triggered && ledger.run_tools < run.budget.tools {
        let snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok((RunOutcome::Blocked, error)),
        };
        if let Err(outcome) =
            verify_triggered_closeout(ledger, store, tools, run, control, work, snapshot).await?
        {
            return Ok(outcome);
        }
    }
    if ledger.run_attempts > 0 && ledger.output_limit_recovery.is_some() {
        reason.push_str(" The unresolved model response reached its per-request output limit.");
    }
    Ok((RunOutcome::BudgetExhausted, reason))
}

async fn verify_triggered_closeout(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    mut snapshot: Snapshot,
) -> Result<Result<Snapshot, (RunOutcome, String)>, String> {
    if !ledger
        .task
        .acceptance_criteria
        .iter()
        .any(|criterion| criterion.after_write.is_some())
    {
        return Ok(Ok(snapshot));
    }
    let mut attempted = HashSet::new();
    while ledger.run_tools < run.budget.tools {
        let due = completion::closeout_checks(&ledger.task, ledger.revision_history(), &snapshot)
            .find_map(|check| match check {
                completion::CloseoutCheck::Verify(id)
                    if ledger
                        .task
                        .criterion(id)
                        .is_some_and(|criterion| criterion.after_write.is_some())
                        && !attempted.contains(id)
                        && (!run.profile.uses_solution()
                            || !solution::defers_triggered_check(ledger, &snapshot, id)) =>
                {
                    Some(id.to_owned())
                }
                _ => None,
            });
        let Some(criterion_id) = due else { break };
        attempted.insert(criterion_id.clone());
        queue_runtime_tool(
            ledger,
            store,
            ToolCall::Verify { criterion_id },
            &mut control.on_event,
        )?;
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
        {
            return Ok(Err(outcome));
        }
        snapshot = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err((RunOutcome::Blocked, error))),
        };
    }
    Ok(Ok(snapshot))
}

fn model_budget_stop(budget: &Budget, attempts: u64, remaining_tokens: u64) -> Option<String> {
    if attempts >= budget.steps {
        return Some(format!(
            "Model request limit reached ({attempts}/{}). {remaining_tokens} task-budget tokens remain.",
            budget.steps
        ));
    }
    (remaining_tokens < MIN_MODEL_REQUEST_TOKENS).then(|| {
        format!("Task token budget exhausted. {remaining_tokens} tokens remain, below the {MIN_MODEL_REQUEST_TOKENS}-token request minimum.")
    })
}

fn recover_pending(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    acknowledge_uncertain: bool,
    observe: &mut impl FnMut(&Envelope),
) -> Result<Option<String>, String> {
    if let Some(intent) = &ledger.pending {
        let execution_id = intent.execution_id.clone();
        let mut result = ledger
            .pending_isolated_verification
            .clone()
            .unwrap_or_else(|| tools.reconcile(intent));
        if result.status == ToolStatus::Uncertain {
            if !acknowledge_uncertain {
                let message = result.output.clone();
                ledger.record(
                    store,
                    Event::RecoveryBlocked {
                        execution_id,
                        result,
                    },
                    observe,
                )?;
                return Ok(Some(message));
            }
            if let Some(previous) = &ledger.pending_observation {
                result.artifacts.clone_from(&previous.artifacts);
            }
            result.output.push_str("\nThe user acknowledged the uncertainty. Inspect current state before proposing new actions.");
        }
        ledger.record(
            store,
            Event::ToolFinished {
                execution_id,
                result,
                reconciled: true,
                unchanged_workspace_after_review_format: None,
            },
            observe,
        )?;
    }
    skip_remainder(ledger, store, observe, BatchStop::Interrupted)?;
    Ok(None)
}

enum DeliveryMode<'a> {
    Normal(Option<&'a std::path::Path>, &'a SourceCoverage),
    Regression,
    VerificationEdit(&'a VerificationActions),
    CliContract(
        &'a [&'a str],
        &'a SourceCoverage,
        Option<&'a std::path::Path>,
        bool,
        Option<&'a CliDependencyEdit>,
    ),
    FirstAction(
        delivery::FirstAction,
        &'a SourceCoverage,
        &'a SourceCoverage,
    ),
}

fn validate_reply(
    mut reply: ModelReply,
    repair: Option<&diagnostic_repair::RepairView<'_>>,
    delivery: Option<&delivery::DeliveryBudget<'_>>,
    mode: DeliveryMode<'_>,
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<(ModelReply, bool), ModelError> {
    let normalized = match mode {
        DeliveryMode::CliContract(
            guide_paths,
            visible,
            pending_creation,
            edit_ready,
            dependency,
        ) => prepare_cli_contract_reply(
            &mut reply,
            ledger,
            guide_paths,
            visible,
            pending_creation,
            edit_ready,
            dependency,
        )
        .map_err(str::to_owned),
        DeliveryMode::Normal(pending, visible) => pending
            .map_or(Ok(()), |path| delivery::omit_pending_read(&mut reply, path))
            .and_then(|()| delivery::omit_visible_reads(&mut reply, visible)),
        _ => Ok(()),
    };
    normalized.map_err(|message| ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message,
        usage: reply.usage,
        retry_after_ms: None,
    })?;
    if let ModelTurn::ToolBatch { calls } = &reply.turn
        && let Some(view) = repair
        && validate_calls(calls, ledger, scope).is_ok()
        && let Some(call) = view.merge_assertion_edits(calls)
    {
        replace_tool_batch(
            &mut reply,
            vec![ToolRequest {
                call,
                provider_call: None,
            }],
        );
    }
    let mut restores_source = false;
    if let Some(calls) = reply.turn.tool_requests_mut() {
        let checked = resolve_line_edits(repair, calls)
            .and_then(|()| validate_calls(calls, ledger, scope).map_err(str::to_owned))
            .and_then(|()| {
                match mode {
                    DeliveryMode::Normal(..) => delivery
                        .map_or(Ok(()), |budget| budget.validate_batch(calls))
                        .map(|()| None),
                    DeliveryMode::Regression => delivery
                        .map_or(Ok(()), |budget| budget.validate_compact_batch(calls))
                        .map(|()| None),
                    DeliveryMode::CliContract(..) => Ok(None),
                    DeliveryMode::VerificationEdit(actions) => {
                        actions.validate(calls).map(|()| None)
                    }
                    DeliveryMode::FirstAction(action, visible, restored) => action
                        .select(calls, delivery, ledger, visible, restored)
                        .map(Some),
                }
                .map_err(str::to_owned)
            });
        let keep = checked.map_err(|message| ModelError {
            kind: ModelErrorKind::InvalidOutput,
            message,
            usage: reply.usage,
            retry_after_ms: None,
        })?;
        let versioned_scope = matches!(mode, DeliveryMode::CliContract(..))
            || repair.is_some_and(diagnostic_repair::RepairView::repairs_paired_signature);
        let bind_versions = match mode {
            DeliveryMode::VerificationEdit(actions) => actions.bind_file_versions,
            _ if versioned_scope => !scope.profile.uses_version_id(),
            _ => false,
        };
        if bind_versions {
            for request in calls.iter_mut() {
                if let Some(bound) = bind_file_version(&request.call, &ledger.history, true)
                    .map_err(|error| ModelError {
                        kind: ModelErrorKind::InvalidOutput,
                        message: error.output,
                        usage: reply.usage,
                        retry_after_ms: None,
                    })?
                {
                    // Baseline executions accept the SHA-256 patch produced by the scoped request.
                    request.call = bound;
                    request.provider_call = None;
                    reply.assistant_replay = None;
                }
            }
        }
        if let Some(selection) = keep {
            restores_source = selection.restores_source;
            if calls.len() > 1 || selection.replacement.is_some() {
                // Selected or narrowed calls cannot replay the original assistant/tool pair.
                let mut selected = calls[selection.index].clone();
                if let Some(call) = selection.replacement {
                    selected.call = call;
                }
                selected.provider_call = None;
                reply.turn = ModelTurn::Tool(selected);
                reply.assistant_replay = None;
            }
        }
    }
    Ok((reply, restores_source))
}

fn prepare_cli_contract_reply(
    reply: &mut ModelReply,
    ledger: &Ledger,
    guide_paths: &[&str],
    visible: &SourceCoverage,
    pending_creation: Option<&std::path::Path>,
    edit_ready: bool,
    dependency: Option<&CliDependencyEdit>,
) -> Result<(), &'static str> {
    let Some(original) = reply.turn.tool_requests_mut() else {
        return Ok(());
    };
    if let Some(CliDependencyEdit::Implement(target)) = dependency
        && !matches!(original, [edit] if matches!(&edit.call, ToolCall::EditFile { path, .. } if path == target))
    {
        return Err("Use one edit_file on the observed dependency before editing its callers.");
    }
    if let Some(CliDependencyEdit::Wire(target)) = dependency
        && original
            .iter()
            .any(|edit| matches!(&edit.call, ToolCall::EditFile { path, .. } if path == target))
    {
        return Err("Use the completed dependency as read-only evidence for wiring its callers.");
    }
    let task = &ledger.task;
    let mut kept = Vec::with_capacity(original.len());
    let mut omitted_read = false;
    let mut repeated_read = false;
    let mut deferred_file = false;
    let mut read_in_edit_phase = false;
    let mut searched = false;
    for request in original.iter() {
        if let ToolCall::Verify { criterion_id } = &request.call
            && criterion_id == "behavior"
        {
            continue;
        }
        if edit_ready
            && matches!(
                request.call,
                ToolCall::ReadFile { .. } | ToolCall::Search { .. }
            )
        {
            read_in_edit_phase = true;
            continue;
        }
        if let ToolCall::ReadFile { path, .. }
        | ToolCall::EditFile { path, .. }
        | ToolCall::Search {
            path: Some(path), ..
        } = &request.call
            && pending_creation == Some(std::path::Path::new(path))
        {
            deferred_file = true;
            continue;
        }
        if matches!(&request.call, ToolCall::Search { .. }) {
            if !early_checks::named_definition_search(task, &request.call) {
                return Err("Search one named Rust file for the exact prefix `fn NAME(`.");
            }
            if searched
                || ledger
                    .revision_history()
                    .iter()
                    .rev()
                    .take_while(|entry| !entry.may_change_workspace())
                    .any(|entry| {
                        entry.intent.call == request.call
                            && entry.result.status != ToolStatus::Skipped
                    })
            {
                repeated_read = true;
                continue;
            }
            searched = true;
            kept.push(request.clone());
            continue;
        }
        let mut request = request.clone();
        match &mut request.call {
            ToolCall::EditFile { path, .. } if task.names_path(std::path::Path::new(path)) => {}
            ToolCall::ReadFile {
                path,
                start_line,
                end_line,
            } if task.names_path(std::path::Path::new(path))
                || guide_paths.contains(&path.as_str()) =>
            {
                let start = start_line.unwrap_or(1);
                let maximum = start.saturating_add(95);
                let end = end_line.unwrap_or(maximum).min(maximum);
                if start == 0 || end < start {
                    return Err(
                        "ReadFile requires a positive starting line and an ending line at or after it.",
                    );
                }
                if visible.contains_range(path, start, end) {
                    repeated_read = true;
                    continue;
                }
                *start_line = Some(start);
                *end_line = Some(end);
            }
            ToolCall::ReadFile { .. } => {
                omitted_read = true;
                continue;
            }
            ToolCall::EditFile { .. } => {
                return Err(
                    "The proposed edit targets a file outside the named task scope. Select a path from the edit_file tool.",
                );
            }
            _ => {
                return Err(
                    "Use edit_file or read_file to complete the named CLI repair. The runtime reruns behavior after writing.",
                );
            }
        }
        kept.push(request);
    }
    if kept.is_empty() {
        return Err(if read_in_edit_phase {
            "The request already contains the declaration, dispatch, and callee signature. Submit an edit_file call using those observed versions."
        } else if deferred_file {
            "The registered regression file does not exist yet. Complete the CLI implementation using the recorded source. The regression is a later creation."
        } else if repeated_read {
            "Those exact lines are already visible. Use the recorded versions to edit, or read a range with missing lines."
        } else if omitted_read {
            "Select a path from the read_file tool or use the observed source to edit a named file."
        } else {
            "The current behavior failure has already been recorded. Edit the named files or read the source you need. Verification runs after a confirmed edit."
        });
    }
    if kept.as_slice() != original {
        replace_tool_batch(reply, kept);
    }
    Ok(())
}

fn replace_tool_batch(reply: &mut ModelReply, mut calls: Vec<ToolRequest>) {
    for request in &mut calls {
        request.provider_call = None;
    }
    reply.turn = ModelTurn::ToolBatch { calls };
    reply.assistant_replay = None;
}

fn normalize_review_edit(
    reply: &mut ModelReply,
    review: &ReviewRepair<'_>,
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<(), ModelError> {
    if let ModelTurn::ToolBatch { calls } = &reply.turn
        && validate_calls(calls, ledger, scope).is_ok()
        && let Some((index, _)) = review.observation(&ledger.history)
        && let Some(call) = file_version::merge_versioned_edits(calls, review.path, index + 1)
            .filter(|call| {
                matches!(call, ToolCall::EditFile { edits, .. }
                if edits.len() <= crate::tool_specs::MAX_EDIT_REPLACEMENTS)
            })
    {
        replace_tool_batch(
            reply,
            vec![ToolRequest {
                call,
                provider_call: None,
            }],
        );
    }
    ReviewRepair::validate_reply(reply)
}

fn resolve_line_edits(
    repair: Option<&diagnostic_repair::RepairView<'_>>,
    calls: &mut [ToolRequest],
) -> Result<(), String> {
    match repair {
        Some(view) => view.resolve_batch(calls),
        None if calls.iter().any(|call| {
            matches!(
                call.call,
                ToolCall::EditLines { .. } | ToolCall::EditLineRanges { .. }
            )
        }) =>
        {
            Err("Line editing requires an active focused source observation.".into())
        }
        None => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
enum CompletionProposal {
    Finish {
        message: String,
    },
    NeedsInput {
        message: String,
    },
    RepairRegression {
        criterion_id: String,
        message: String,
    },
}

fn normalize_completion_only(
    mut reply: ModelReply,
    review_decision: bool,
) -> Result<ModelReply, ModelError> {
    let invalid = |message: &str| ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message: message.into(),
        usage: reply.usage,
        retry_after_ms: None,
    };
    let ModelTurn::Finish { message } = &reply.turn else {
        return Err(invalid("A completion-only request cannot execute tools."));
    };
    let proposed = serde_json::from_str::<CompletionProposal>(completion_payload(message))
        .map_err(|_| invalid("A completion-only reply requires a JSON outcome and message."))?;
    reply.turn = match proposed {
        CompletionProposal::Finish { message } => ModelTurn::Finish { message },
        CompletionProposal::NeedsInput { message } => ModelTurn::NeedsInput { message },
        CompletionProposal::RepairRegression {
            criterion_id,
            message,
        } if review_decision => ModelTurn::RepairRegression {
            criterion_id,
            message,
        },
        CompletionProposal::RepairRegression { .. } => {
            return Err(invalid(
                "Only a contract review can request regression repair.",
            ));
        }
    };
    Ok(reply)
}

fn completion_payload(message: &str) -> &str {
    let message = message.trim();
    let Some((opening, body)) = message.split_once('\n') else {
        return message;
    };
    if matches!(opening.trim_end(), "```json" | "```") {
        return body.strip_suffix("\n```").unwrap_or(message);
    }
    message
}

fn validate_calls(
    calls: &[ToolRequest],
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<(), &'static str> {
    if calls.is_empty() || calls.len() > MAX_TOOL_BATCH {
        return Err("Model returned an empty or oversized tool batch.");
    }
    if calls
        .iter()
        .any(|request| matches!(&request.call, ToolCall::RunCommand { .. }))
        && ledger
            .run
            .as_ref()
            .is_some_and(|run| closeout_format::formatter_only_for_model(ledger, run))
    {
        return Err(
            "Only the runtime has a formatter command for closeout. Use built-in search, list_files, or read_file for discovery and verify for registered checks.",
        );
    }
    tool_admission::validate_ids(
        calls.len(),
        calls.iter().filter_map(|call| call.provider_call.as_ref()),
        ledger,
        scope,
    )
}

fn skip_remainder(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    observe: &mut impl FnMut(&Envelope),
    reason: BatchStop,
) -> Result<(), String> {
    if let Some(batch) = &ledger.pending_batch {
        ledger.record(
            store,
            Event::ToolBatchSkipped {
                batch_id: batch.id.clone(),
                reason,
            },
            observe,
        )?;
    }
    Ok(())
}

fn stopped(work: &WorkControl) -> Option<(BatchStop, RunOutcome, &'static str)> {
    let stop = work.stopped()?;
    let (batch, run) = match stop {
        WorkStop::Cancelled => (BatchStop::Cancelled, RunOutcome::Cancelled),
        WorkStop::Deadline => (BatchStop::BudgetExhausted, RunOutcome::BudgetExhausted),
    };
    Some((batch, run, stop.message()))
}

fn validate_planned_reply(
    reply: &mut ModelReply,
    ledger: &Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Result<(), ModelError> {
    if run.profile.uses_solution() {
        solution::validate_reply(reply, ledger, run, workspace)
    } else if run.profile.uses_change_plan() {
        change_plan::validate_reply(reply, ledger, run, workspace)
    } else {
        Ok(())
    }
}

fn queue_runtime_tool(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    call: ToolCall,
    observe: &mut impl FnMut(&Envelope),
) -> Result<(), String> {
    ledger.record(
        store,
        Event::ToolBatchAccepted {
            batch_id: uuid::Uuid::new_v4().to_string(),
            calls: vec![PlannedTool {
                execution_id: uuid::Uuid::new_v4().to_string(),
                call,
                replay: None,
            }],
            assistant_replay: None,
        },
        observe,
    )
}

async fn execute_batch(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    run_loop: RunLoop,
) -> Result<Option<(RunOutcome, String)>, String> {
    let observe = &mut control.on_event;
    while let Some(batch) = &ledger.pending_batch {
        let limit = stopped(work).or_else(|| {
            // An admitted model turn can finish its local work even when it spent the last token.
            (ledger.run_tools >= run.budget.tools).then_some((
                BatchStop::BudgetExhausted,
                RunOutcome::BudgetExhausted,
                "Run tool budget exhausted.",
            ))
        });
        if let Some((reason, outcome, message)) = limit {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message.into())));
        }
        let call = &batch.calls[batch.next];
        let (prepared, executable) =
            match bind_file_version(&call.call, &ledger.history, run.profile.uses_version_id()) {
                Ok(_)
                    if matches!(
                        call.call,
                        ToolCall::PlanChange { .. } | ToolCall::SubmitSolution { .. }
                    ) =>
                {
                    (Ok(Effect::ReadOnly), None)
                }
                Ok(executable) => (
                    tools.prepare(executable.as_ref().unwrap_or(&call.call), work),
                    executable,
                ),
                Err(error) => (Err(error), None),
            };
        if let Some((reason, outcome, message)) = stopped(work) {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message.into())));
        }
        let effect = prepared.as_ref().cloned().unwrap_or(Effect::ReadOnly);
        let intent = call.clone().into_intent(batch.id.clone(), effect);
        ledger.record(
            store,
            Event::ToolStarted {
                intent: intent.clone(),
            },
            observe,
        )?;
        let format_before =
            if prepared.is_ok() && closeout_format::tracks_review_formatter(ledger, run, &intent) {
                tools.snapshot(work).await.ok()
            } else {
                None
            };
        let result = match (stopped(work), prepared) {
            (Some((reason, _, _)), _) => ToolResult::new(ToolStatus::Skipped, reason.observation()),
            (None, Ok(_))
                if let ToolCall::PlanChange {
                    plan,
                    solution_step,
                } = &intent.call =>
            {
                let snapshot = if solution_step.is_some() {
                    let anchors = plan
                        .evidence
                        .iter()
                        .map(|entry| (entry.path.as_str(), entry.sha256.as_str()));
                    match solution::confirm_sources(anchors, tools, work) {
                        Ok(()) => tools.snapshot(work).await,
                        Err(error) => Err(error),
                    }
                } else {
                    tools.snapshot(work).await
                };
                change_plan::record_selection(snapshot)
            }
            (None, Ok(_)) if let ToolCall::SubmitSolution { solution: proposal } = &intent.call => {
                let snapshot = solution::submission_snapshot(proposal, tools, work).await;
                solution::record_submission(&intent, proposal, ledger, snapshot)
            }
            (None, Ok(_)) => {
                if let Some(call) = executable {
                    // The ledger keeps the original model call and the exact prepared effect.
                    let execution = ToolIntent {
                        call,
                        ..intent.clone()
                    };
                    execute_until(tools, &execution, work).await
                } else {
                    execute_until(tools, &intent, work).await
                }
            }
            (None, Err(error)) => error,
        };
        let unchanged_workspace_after_review_format = match format_before {
            Some(before)
                if result.status == ToolStatus::Ok
                    && tools
                        .snapshot(work)
                        .await
                        .is_ok_and(|after| after == before) =>
            {
                Some(before)
            }
            _ => None,
        };
        let status = result.status;
        let recoverable_conflict = status == ToolStatus::Conflict
            && result.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == crate::tool_validation::DiagnosticCode::FileVersionConflict
            });
        let output = result.output.clone();
        if status == ToolStatus::Uncertain {
            ledger.record(
                store,
                Event::ToolUncertain {
                    execution_id: intent.execution_id,
                    result,
                },
                observe,
            )?;
            let outcome = stopped(work).map_or(RunOutcome::Blocked, |(_, outcome, _)| outcome);
            return Ok(Some((outcome, output)));
        }
        if ledger.can_observe_isolated_verification(&intent.execution_id, &result) {
            ledger.record(
                store,
                Event::IsolatedVerificationObserved {
                    execution_id: intent.execution_id.clone(),
                    result: result.clone(),
                },
                observe,
            )?;
        }
        ledger.record(
            store,
            Event::ToolFinished {
                execution_id: intent.execution_id,
                result,
                reconciled: false,
                unchanged_workspace_after_review_format,
            },
            observe,
        )?;

        if let Some((reason, outcome, message)) = stopped(work) {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message.into())));
        }
        let stop = match status {
            ToolStatus::Conflict if !recoverable_conflict => {
                Some((BatchStop::Conflict, RunOutcome::Blocked, output))
            }
            ToolStatus::NeedsApproval => {
                Some((BatchStop::ApprovalRequired, RunOutcome::NeedsInput, output))
            }
            _ => None,
        };
        if let Some((reason, outcome, message)) = stop {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message)));
        }
        if recoverable_conflict {
            skip_remainder(ledger, store, observe, BatchStop::Conflict)?;
        } else if status == ToolStatus::Error
            && (run_loop == RunLoop::Minimal
                || !early_checks::continue_baseline_discovery(ledger, run))
        {
            // The model can inspect the error before proposing the remaining operations again.
            skip_remainder(ledger, store, observe, BatchStop::ToolFailed)?;
        }
    }
    Ok(None)
}

async fn execute_until(
    tools: &mut impl ToolExecutor,
    intent: &ToolIntent,
    work: &WorkControl,
) -> ToolResult {
    let tool_work = WorkControl {
        cancel: work.cancel.child_token(),
        deadline: work.deadline,
    };
    let deadline = work.deadline.expect("run has a deadline");
    let execution = tools.execute(intent, &tool_work);
    tokio::pin!(execution);
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(deadline) => {
            tool_work.cancel.cancel();
            execution.await
        }
        result = &mut execution => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{MessagesThinking, MessagesVendor},
        model_policy::{
            BIGMODEL_MESSAGES_ENDPOINT, ContextStrategy, DEEPSEEK_MESSAGES_ENDPOINT,
            OPENAI_ENDPOINT,
        },
    };

    fn sol() -> ModelBinding {
        ModelBinding::Responses {
            model: "gpt-6.2-sol".into(),
            endpoint: OPENAI_ENDPOINT.into(),
            api_key_env: None,
        }
    }

    fn flash() -> ModelBinding {
        ModelBinding::Messages {
            model: "deepseek-flash".into(),
            endpoint: DEEPSEEK_MESSAGES_ENDPOINT.into(),
            vendor: MessagesVendor::DeepSeek,
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        }
    }

    #[test]
    fn rebind_uses_each_provider_window_and_preserves_total_budget() {
        let sol = sol();
        let flash = flash();
        let glm = ModelBinding::Messages {
            model: "glm-5.4".into(),
            endpoint: BIGMODEL_MESSAGES_ENDPOINT.into(),
            vendor: MessagesVendor::Anthropic,
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        };
        let original = Budget {
            task_tokens: Some(1_500_000),
            steps: 1000,
            ..Budget::for_model(&sol)
        };
        let budget = original.rebind_model(&sol, &flash);
        assert_eq!(budget.window().unwrap().context_tokens, 1_048_576);
        assert_eq!(budget.max_output(), 393_216);
        assert_eq!(budget.token_limit(), 1_500_000);
        assert_eq!(budget.steps, 1000);
        let budget = budget.rebind_model(&flash, &glm);
        assert_eq!(budget.window().unwrap().context_tokens, 1_000_000);
        assert_eq!(budget.max_output(), 128_000);
        assert_eq!(budget.token_limit(), 1_500_000);
        assert_eq!(
            budget.model_policy.unwrap().strategy,
            ContextStrategy::BigModelGlmV1
        );
    }

    #[test]
    fn rebind_keeps_a_connection_limit_when_only_credentials_change() {
        let original = sol();
        let mut rotated = original.clone();
        if let ModelBinding::Responses { api_key_env, .. } = &mut rotated {
            *api_key_env = Some("ROTATED_KEY".into());
        }
        let mut budget = Budget::for_model(&original);
        let policy = budget.model_policy.take().unwrap();
        budget.model_policy = Some(policy.with_configured_window(96_000));
        let budget = budget.rebind_model(&original, &rotated);
        assert_eq!(budget.window().unwrap().context_tokens, 96_000);
        let switched = budget.rebind_model(&rotated, &flash());
        assert_eq!(switched.window().unwrap().context_tokens, 1_048_576);
    }

    #[test]
    fn rebind_preserves_legacy_and_explicit_numeric_limits() {
        let fake = ModelBinding::Fake {
            script: "fixture.json".into(),
        };
        let legacy = Budget {
            input_bytes: 48_000,
            output_tokens: 512,
            tokens: 30_000,
            ..Budget::default()
        };
        let serialized = serde_json::to_vec(&legacy).unwrap();
        let decoded: Budget = serde_json::from_slice(&serialized).unwrap();
        let switched = decoded.rebind_model(&fake, &sol());
        assert_eq!(switched.window().unwrap().context_tokens, 1_050_000);
        assert_eq!(switched.input_bytes, 48_000);
        assert_eq!(switched.max_output(), 512);
        assert!(!switched.uses_task_token_budget());
        assert_eq!(switched.token_limit(), 30_000);
        let restored: Budget =
            serde_json::from_value(serde_json::to_value(switched).unwrap()).unwrap();
        assert!(!restored.uses_task_token_budget());
        assert_eq!(restored.token_limit(), 30_000);

        let budget = Budget::for_model(&fake).rebind_model(&fake, &sol());
        assert!(budget.uses_task_token_budget());
        assert_eq!(budget.token_limit(), u64::MAX);
        assert_eq!(budget.input_bytes, 16_777_216);
        let mut explicit = Budget::for_model(&sol());
        explicit
            .configured_model_limits
            .as_mut()
            .unwrap()
            .output_tokens = true;
        assert_eq!(
            explicit.rebind_model(&sol(), &flash()).max_output(),
            128_000
        );
    }

    #[test]
    fn completion_accepts_a_single_fenced_verdict_and_preserves_its_scope() {
        let reply = |message: &str| ModelReply {
            turn: ModelTurn::Finish {
                message: message.into(),
            },
            usage: None,
            assistant_replay: None,
        };
        let json = r#"{"outcome":"needs_input","message":"Missing regression coverage."}"#;
        let fenced = format!("```json\r\n{json}\r\n```");
        let result = normalize_completion_only(reply(&fenced), true).unwrap();
        assert!(
            matches!(result.turn, ModelTurn::NeedsInput { message } if message == "Missing regression coverage.")
        );

        let with_prose = format!("Draft verdict\n{fenced}");
        assert!(normalize_completion_only(reply(&with_prose), true).is_err());
        let extra_fields =
            "```json\n{\"outcome\":\"finish\",\"message\":\"Done\",\"extra\":true}\n```";
        assert!(normalize_completion_only(reply(extra_fields), true).is_err());
        let repair = "```json\n{\"outcome\":\"repair_regression\",\"criterion_id\":\"regression\",\"message\":\"Missing coverage\"}\n```";
        assert!(normalize_completion_only(reply(repair), false).is_err());
    }
}
