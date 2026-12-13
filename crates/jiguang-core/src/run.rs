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
    ports::{
        Artifact, Effect, PlannedTool, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult,
        ToolStatus, WorkControl, WorkStop,
    },
    profile::ProfileId,
};

mod adaptive;
mod behavior;
mod budget;
mod change_plan;
mod closeout;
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
mod execution;
mod failure;
mod file_version;
pub(crate) mod input_calibration;
mod memory;
mod minimal;
pub use minimal::ProposalSession;
mod request;
mod stall;
mod tool_admission;
mod workflow;

use budget::DirectionalRoom;
pub use budget::{Budget, ConfiguredModelLimits, TaskTokenLimits};
use closeout::{CompletionAttempt, FinishDecision, verify_triggered_closeout};
use contract_review::{ContractReview, ReviewRepair};
use diagnostic_repair::{Recovery, RecoveryEntry};
use execution::{
    execute_batch, model_batch, queue_runtime_tool, recover_pending, recover_tool_work, stopped,
};
use failure::{ContextRetry, FailureAction, decide_model_failure, retry_delay};
use file_version::bind_file_version;
use input_calibration::MeteredWire;
use request::{CliDependencyEdit, PreparedRequest, RequestLimits, SoftCompaction};
use stall::{StallGuard, ToolProgress};

const MIN_MODEL_REQUEST_TOKENS: u64 = 16;

/// Records which of the model-dependent limits the caller set explicitly.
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
    let changed = request::changed_paths(ledger);
    if let Err(error) = memory::publish(
        ledger,
        report.workspace_snapshot.as_ref(),
        &changed,
        &report.missing_criteria,
        Some(report.outcome),
        tools,
    ) {
        report
            .message
            .push_str(&format!(" Task memory view unavailable: {error}"));
    }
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

mod driver;
use driver::drive;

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

fn model_budget_stop(budget: &Budget, attempts: u64, remaining_tokens: u64) -> Option<String> {
    if attempts >= budget.steps {
        if budget.token_limit() == u64::MAX {
            return Some(format!(
                "Model request limit reached ({attempts}/{}). No cumulative token limit configured.",
                budget.steps
            ));
        }
        return Some(format!(
            "Model request limit reached ({attempts}/{}). {remaining_tokens} task-budget tokens remain.",
            budget.steps
        ));
    }
    (remaining_tokens < MIN_MODEL_REQUEST_TOKENS).then(|| {
        format!("Task token budget exhausted. {remaining_tokens} tokens remain, below the {MIN_MODEL_REQUEST_TOKENS}-token request minimum.")
    })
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
    fn request_cap_does_not_report_the_unbounded_sentinel_as_remaining_tokens() {
        let budget = Budget {
            steps: 1,
            ..Budget::for_model(&sol())
        };
        let message = model_budget_stop(&budget, 1, u64::MAX - 1024).unwrap();
        assert!(message.contains("(1/1)"));
        assert!(message.contains("No cumulative token limit"), "{message}");
        assert!(!message.contains("18446744"));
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
