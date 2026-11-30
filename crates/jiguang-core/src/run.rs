use std::{collections::HashSet, path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep, timeout};

use crate::{
    completion,
    context::{Context, ObservedCheck, PromptItem, successful_discovery},
    event::{BatchStop, Envelope, Event, EventStore, Ledger},
    model::ModelTurn,
    model::{
        CallReplay, MAX_TOOL_BATCH, ModelAdapter, ModelBinding, ModelError, ModelErrorKind,
        ModelReply, ReplayScope, TokenReservation, ToolRequest,
    },
    ports::{
        Artifact, Effect, FileEdit, PlannedTool, Snapshot, ToolCall, ToolExchange, ToolExecutor,
        ToolIntent, ToolResult, ToolStatus, WorkControl, WorkStop,
    },
    profile::ProfileId,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Budget {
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

pub async fn run_task(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    mut run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    mut control: RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
) -> Result<RunReport, String> {
    if run.task_revision != ledger.task.revision {
        return Err("Run must use the current task revision.".into());
    }
    if !run.profile.supports(&run.model) {
        return Err(format!(
            "Model binding does not support profile {}.",
            run.profile.label()
        ));
    }
    run.client = Some(model.client_id().into());
    let mut work = control.work.clone();
    work.deadline
        .get_or_insert_with(|| Instant::now() + Duration::from_secs(run.budget.seconds));
    if ledger.run.is_some() && ledger.report.is_none() {
        let interrupted = report(
            ledger,
            RunOutcome::Interrupted,
            "Previous run lost its owner.",
            None,
        );
        ledger.record(
            store,
            Event::RunSettled {
                report: interrupted,
            },
            &mut control.on_event,
        )?;
    }
    ledger.record(
        store,
        Event::RunStarted { run: run.clone() },
        &mut control.on_event,
    )?;
    let (mut outcome, mut message) =
        drive(ledger, store, &run, model, tools, &mut control, &work).await?;
    let diff = if work.check().is_ok() {
        tools.changes(&work).await
    } else {
        Ok(None)
    };
    let mut snapshot = None;
    if work.check().is_ok() {
        match tools.snapshot(&work).await {
            Ok(current) => {
                if outcome == RunOutcome::Completed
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
    if let Some((_, stopped_outcome, reason)) = stopped(&work)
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
        &mut control.on_event,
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
            ledger.accounted_tokens().saturating_sub(run.budget.tokens)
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
    if let Some(intent) = &ledger.pending {
        let execution_id = intent.execution_id.clone();
        let mut result = tools.reconcile(intent);
        if result.status == ToolStatus::Uncertain && !run.acknowledge_uncertain {
            let message = result.output.clone();
            ledger.record(
                store,
                Event::RecoveryBlocked {
                    execution_id,
                    result,
                },
                &mut control.on_event,
            )?;
            return Ok((RunOutcome::Blocked, message));
        }
        if result.status == ToolStatus::Uncertain {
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
            },
            &mut control.on_event,
        )?;
    }

    skip_remainder(ledger, store, &mut control.on_event, BatchStop::Interrupted)?;

    let project_instructions = match tools.project_instructions(work) {
        Ok(instructions) => instructions,
        Err(error) => return Ok((RunOutcome::Blocked, error)),
    };
    let mut progress = ToolProgress {
        history_start: ledger.history.len(),
        repeats: 0,
    };
    let mut feedback = String::new();
    let mut completion_retries = 0;
    let mut retry_count = 0;
    let mut input_bytes = run.budget.input_bytes;
    let scope = ReplayScope {
        binding: &run.model,
        version: model.replay_version(),
        profile: run.profile,
        client: model.client_id(),
    };
    let model_tools = run
        .profile
        .tools(!ledger.task.allowed_commands.is_empty() || !run.granted_commands.is_empty());
    loop {
        if cancel.is_cancelled() {
            return Ok((RunOutcome::Cancelled, "Run cancelled.".into()));
        }
        let remaining_tokens = run.budget.tokens.saturating_sub(ledger.accounted_tokens());
        if Instant::now() >= deadline
            || ledger.run_attempts >= run.budget.steps
            || remaining_tokens < 16
        {
            return Ok((
                RunOutcome::BudgetExhausted,
                "Run time, model request or token budget exhausted.".into(),
            ));
        }
        let workspace = match tools.snapshot(work).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok((RunOutcome::Blocked, error)),
        };
        let missing = completion::missing(&ledger.task, &ledger.history, &workspace);
        let mut changed_paths: Vec<_> = ledger
            .history
            .iter()
            .filter_map(|exchange| match &exchange.intent.effect {
                Effect::Files(changes) => Some(changes.iter().map(|change| change.path.clone())),
                _ => None,
            })
            .flatten()
            .collect();
        changed_paths.sort();
        changed_paths.dedup();
        let observed_checks = if run.profile.shows_check_history() {
            ledger
                .task
                .acceptance_criteria
                .iter()
                .filter_map(|criterion| {
                    ledger
                        .history
                        .iter()
                        .rev()
                        .filter_map(|exchange| exchange.result.verification_evidence.as_deref())
                        .find_map(|evidence| {
                            let exit_code = evidence.exit_code?;
                            (evidence.criterion_id == criterion.id
                                && evidence.task_revision == run.task_revision)
                                .then_some(ObservedCheck {
                                    criterion_id: &criterion.id,
                                    exit_code,
                                    matches_run_baseline: evidence.before == run.baseline
                                        && evidence.after.as_ref() == Some(&run.baseline),
                                    matches_workspace: evidence.before == workspace
                                        && evidence.after.as_ref() == Some(&workspace),
                                })
                        })
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut context = Context {
            task: &ledger.task,
            project_instructions: project_instructions.as_deref(),
            baseline: &run.baseline,
            workspace: &workspace,
            changed_paths: &changed_paths,
            missing_criteria: &missing,
            observed_checks: &observed_checks,
            remaining_tool_calls: run.budget.tools.saturating_sub(ledger.run_tools),
            remaining_tokens,
            discovery_streak: if run.profile.compacts_discovery() {
                ledger.history[progress.history_start..]
                    .iter()
                    .rev()
                    .take_while(|exchange| exchange.intent.effect == Effect::ReadOnly)
                    .filter(|exchange| successful_discovery(exchange))
                    .count()
            } else {
                0
            },
            user_input: &run.user_input,
            profile: run.profile,
            tools: &model_tools,
            granted_commands: &run.granted_commands,
            feedback: &feedback,
            omitted_tool_exchanges: 0,
            history: &ledger.history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: ledger.recovery_start,
        };
        let preferred_output = run.budget.output_tokens.min(remaining_tokens);
        let mut output_tokens = preferred_output;
        let mut completion_only = false;
        let (request, token_reservation) = loop {
            let input = if completion_only {
                context.completion_request(output_tokens)
            } else {
                context.request(scope, output_tokens)
            };
            let preserves_prefix = model.preserves_request_prefix()
                && input
                    .items
                    .iter()
                    .any(|item| matches!(item, PromptItem::AssistantReplay(_)));
            let request = match model.prepare(&input) {
                Ok(request) if request.len() <= input_bytes => request,
                Ok(_) if context.reduce_request(&mut completion_only, preserves_prefix) => {
                    output_tokens = preferred_output;
                    continue;
                }
                Ok(_) => {
                    return Ok((
                        RunOutcome::Blocked,
                        if preserves_prefix {
                            "context_limit: the signed request prefix and current context exceed the input budget. Resume with a larger input budget or select another model configuration."
                        } else if ledger.recovery_start.is_some() {
                            "context_limit: the required recovery and task context exceed the input budget. Resume with a larger input budget."
                        } else { "context_limit: required context exceeds the input budget." }.into(),
                    ));
                }
                Err(error) if error.kind == ModelErrorKind::ReplayUnavailable => {
                    return Ok((RunOutcome::Blocked, error.message));
                }
                Err(error) => return Ok((RunOutcome::Failed, error.message)),
            };
            let Some(input) = model.estimate_input_tokens(&request) else {
                break (request, None);
            };
            let affordable_output = remaining_tokens.saturating_sub(input.tokens);
            let minimum_output = preferred_output.clamp(1, if completion_only { 32 } else { 16 });
            if affordable_output < minimum_output {
                if context.reduce_request(&mut completion_only, preserves_prefix) {
                    output_tokens = preferred_output;
                    continue;
                }
                return Ok((
                    RunOutcome::BudgetExhausted,
                    format!(
                        "Token budget has {remaining_tokens} remaining. Required context is estimated at {} input tokens and needs {minimum_output} output tokens.",
                        input.tokens
                    ),
                ));
            }
            if output_tokens > affordable_output {
                output_tokens = affordable_output;
                continue;
            }
            break (
                request,
                Some(TokenReservation {
                    input,
                    output_tokens,
                }),
            );
        };
        if let Some((_, outcome, message)) = stopped(work) {
            return Ok((outcome, message.into()));
        }
        let attempts = ledger.run_attempts + 1;
        let start = store.append(
            &ledger.task.id,
            ledger.version,
            Some(&run.id),
            &Event::ModelStarted {
                attempt: attempts,
                input_bytes: request.len(),
                completion_only,
                token_reservation,
            },
        )?;
        (control.on_event)(&start);
        let request_time = Duration::from_secs(run.budget.request_seconds)
            .min(deadline.saturating_duration_since(Instant::now()));
        let mut result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ModelError::new(ModelErrorKind::Cancelled, "Model request cancelled.")),
            result = timeout(request_time, model.next_turn(request, &mut control.on_text)) =>
                result.unwrap_or_else(|_| Err(ModelError::new(ModelErrorKind::Timeout, "Model request timed out."))),
        };
        if completion_only {
            result = result.and_then(normalize_completion_only);
        } else if let Ok(reply) = &result
            && let Some(calls) = reply.turn.tool_requests()
            && let Err(message) = validate_calls(calls, ledger, scope)
        {
            result = Err(ModelError {
                kind: ModelErrorKind::InvalidOutput,
                message: message.into(),
                usage: reply.usage,
            });
        }
        ledger.apply(start)?;
        let (usage, error) = match &result {
            Ok(reply) => (reply.usage, None),
            Err(error) => (error.usage, Some(error.clone())),
        };
        ledger.record(
            store,
            Event::ModelFinished { usage, error },
            &mut control.on_event,
        )?;
        if ledger.accounted_tokens() > run.budget.tokens {
            return Ok((
                RunOutcome::BudgetExhausted,
                format!(
                    "Reported usage exceeded the token budget by {}.",
                    ledger.accounted_tokens() - run.budget.tokens
                ),
            ));
        }
        let (turn, assistant_replay) = match result {
            Ok(reply) => {
                retry_count = 0;
                (reply.turn, reply.assistant_replay)
            }
            Err(error) => match error.kind {
                ModelErrorKind::Cancelled => return Ok((RunOutcome::Cancelled, error.message)),
                ModelErrorKind::ReplayUnavailable => {
                    return Ok((RunOutcome::Blocked, error.message));
                }
                ModelErrorKind::ContextLimit if input_bytes == run.budget.input_bytes => {
                    input_bytes /= 2;
                    continue;
                }
                ModelErrorKind::ContextLimit => {
                    return Ok((
                        RunOutcome::Blocked,
                        format!("context_limit: {}", error.message),
                    ));
                }
                ModelErrorKind::Retryable
                | ModelErrorKind::InvalidOutput
                | ModelErrorKind::Timeout
                    if retry_count < 2 =>
                {
                    retry_count += 1;
                    let hint = if error.kind == ModelErrorKind::InvalidOutput {
                        run.profile.invalid_output_hint()
                    } else {
                        ""
                    };
                    feedback = format!("Previous model attempt failed: {}{hint}", error.message);
                    tokio::select! {
                        _ = cancel.cancelled() => {},
                        _ = sleep(Duration::from_millis(250 * retry_count).min(deadline.saturating_duration_since(Instant::now()))) => {},
                    }
                    continue;
                }
                _ => return Ok((RunOutcome::Failed, error.message)),
            },
        };
        match turn {
            ModelTurn::NeedsInput { message } => return Ok((RunOutcome::NeedsInput, message)),
            ModelTurn::Finish { message } => {
                let snapshot = match tools.snapshot(work).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Ok((RunOutcome::Blocked, error)),
                };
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
                if missing.is_empty() {
                    return Ok((RunOutcome::Completed, message));
                }
                let explanation = gaps
                    .iter()
                    .map(|check| format!("{} ({})", check.criterion_id, check.reason))
                    .collect::<Vec<_>>()
                    .join(", ");
                if completion_retries == 2 || ledger.run_attempts == run.budget.steps {
                    return Ok((
                        RunOutcome::Blocked,
                        format!(
                            "Completion requires passing checks: {}. Model reported: {message}",
                            explanation
                        ),
                    ));
                }
                completion_retries += 1;
                feedback = format!(
                    "Completion rejected. Run verify for missing or stale checks: {}.",
                    explanation
                );
            }
            turn => {
                let calls = match turn {
                    ModelTurn::Tool(call) => vec![call],
                    ModelTurn::ToolBatch { calls } => calls,
                    _ => unreachable!("non-tool turns handled above"),
                };
                let calls = calls
                    .into_iter()
                    .map(|request| PlannedTool {
                        execution_id: uuid::Uuid::new_v4().to_string(),
                        call: request.call,
                        replay: request.provider_call.map(|call| CallReplay {
                            binding: run.model.clone(),
                            version: scope.version,
                            profile: run.profile,
                            client: Some(scope.client.into()),
                            call,
                        }),
                    })
                    .collect();
                ledger.record(
                    store,
                    Event::ToolBatchAccepted {
                        batch_id: uuid::Uuid::new_v4().to_string(),
                        calls,
                        assistant_replay,
                    },
                    &mut control.on_event,
                )?;
                if let Some(outcome) =
                    execute_batch(ledger, store, tools, run, control, work, &mut progress).await?
                {
                    return Ok(outcome);
                }
                feedback.clear();
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
enum CompletionProposal {
    Finish { message: String },
    NeedsInput { message: String },
}

fn normalize_completion_only(mut reply: ModelReply) -> Result<ModelReply, ModelError> {
    let invalid = |message: &str| ModelError {
        kind: ModelErrorKind::InvalidOutput,
        message: message.into(),
        usage: reply.usage,
    };
    let ModelTurn::Finish { message } = &reply.turn else {
        return Err(invalid("A completion-only request cannot execute tools."));
    };
    let proposed = serde_json::from_str::<CompletionProposal>(message)
        .map_err(|_| invalid("A completion-only reply requires a JSON outcome and message."))?;
    reply.turn = match proposed {
        CompletionProposal::Finish { message } => ModelTurn::Finish { message },
        CompletionProposal::NeedsInput { message } => ModelTurn::NeedsInput { message },
    };
    Ok(reply)
}

fn validate_calls(
    calls: &[ToolRequest],
    ledger: &Ledger,
    scope: ReplayScope<'_>,
) -> Result<(), &'static str> {
    if calls.is_empty() || calls.len() > MAX_TOOL_BATCH {
        return Err("Model returned an empty or oversized tool batch.");
    }
    let mut ids = HashSet::new();
    for call in calls
        .iter()
        .filter_map(|request| request.provider_call.as_ref())
    {
        if call.call_id.trim().is_empty() || !ids.insert(call.call_id.as_str()) {
            return Err("Model returned a missing or duplicate tool call ID.");
        }
    }
    if !ids.is_empty() && ids.len() != calls.len() {
        return Err("Model returned IDs for only part of the tool batch.");
    }
    if !ids.is_empty()
        && ledger.history.iter().any(|exchange| {
            exchange.intent.replay.as_ref().is_some_and(|replay| {
                replay.matches(scope) && ids.contains(replay.call.call_id.as_str())
            })
        })
    {
        return Err("Model reused a recorded tool call ID.");
    }
    Ok(())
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

struct ToolProgress {
    history_start: usize,
    repeats: usize,
}

fn stopped(work: &WorkControl) -> Option<(BatchStop, RunOutcome, &'static str)> {
    let stop = work.stopped()?;
    let (batch, run) = match stop {
        WorkStop::Cancelled => (BatchStop::Cancelled, RunOutcome::Cancelled),
        WorkStop::Deadline => (BatchStop::BudgetExhausted, RunOutcome::BudgetExhausted),
    };
    Some((batch, run, stop.message()))
}

async fn execute_batch(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    tools: &mut impl ToolExecutor,
    run: &Run,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    progress: &mut ToolProgress,
) -> Result<Option<(RunOutcome, String)>, String> {
    let observe = &mut control.on_event;
    while let Some(batch) = &ledger.pending_batch {
        let limit = stopped(work).or_else(|| {
            (run.budget.tokens.saturating_sub(ledger.accounted_tokens()) < 16
                || ledger.run_tools >= run.budget.tools)
                .then_some((
                    BatchStop::BudgetExhausted,
                    RunOutcome::BudgetExhausted,
                    "Run token or tool budget exhausted.",
                ))
        });
        if let Some((reason, outcome, message)) = limit {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message.into())));
        }
        let call = &batch.calls[batch.next];
        let (prepared, executable) =
            match bind_file_version(&call.call, &ledger.history, run.profile) {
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
        let result = match (stopped(work), prepared) {
            (Some((reason, _, _)), _) => ToolResult::new(ToolStatus::Skipped, reason.observation()),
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
        let status = result.status;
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
        let repeated = status != ToolStatus::Skipped
            && ledger.history[progress.history_start..]
                .iter()
                .rev()
                .take(8)
                .any(|exchange| {
                    exchange.intent.call == intent.call
                        && exchange.intent.effect == intent.effect
                        && exchange.result == result
                });
        progress.repeats = if repeated { progress.repeats + 1 } else { 0 };
        ledger.record(
            store,
            Event::ToolFinished {
                execution_id: intent.execution_id,
                result,
                reconciled: false,
            },
            observe,
        )?;

        if let Some((reason, outcome, message)) = stopped(work) {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message.into())));
        }
        let stop = match status {
            ToolStatus::Conflict => Some((BatchStop::Conflict, RunOutcome::Blocked, output)),
            ToolStatus::NeedsApproval => {
                Some((BatchStop::ApprovalRequired, RunOutcome::NeedsInput, output))
            }
            _ if progress.repeats >= 3 => Some((
                BatchStop::NoProgress,
                RunOutcome::ProgressStalled,
                "Repeated tool calls yielded the same observations.".into(),
            )),
            _ => None,
        };
        if let Some((reason, outcome, message)) = stop {
            skip_remainder(ledger, store, observe, reason)?;
            return Ok(Some((outcome, message)));
        }
        if status == ToolStatus::Error {
            // The model can inspect the error before proposing the remaining operations again.
            skip_remainder(ledger, store, observe, BatchStop::ToolFailed)?;
        }
    }
    Ok(None)
}

fn bind_file_version(
    call: &ToolCall,
    history: &[ToolExchange],
    profile: ProfileId,
) -> Result<Option<ToolCall>, ToolResult> {
    let ToolCall::EditFile {
        path,
        version_id,
        edits,
    } = call
    else {
        return Ok(None);
    };
    if !profile.uses_version_id() {
        return Err(ToolResult::new(
            ToolStatus::Error,
            "edit_file is unavailable in this profile.",
        ));
    }
    let digest = version_id
        .checked_sub(1)
        .and_then(|index| history.get(index))
        .and_then(|exchange| {
            if exchange.result.status == ToolStatus::Ok
                && matches!(&exchange.intent.call, ToolCall::ReadFile { path: read_path, .. }
                    if Path::new(read_path) == Path::new(path))
            {
                return exchange
                    .result
                    .file_read_sha256
                    .as_ref()
                    .map(|digest| &digest.0);
            }
            let change = exchange.confirmed_single_file_edit()?;
            (Path::new(&change.path) == Path::new(path)).then_some(&change.after)
        })
        .ok_or_else(|| {
            ToolResult::new(
                ToolStatus::Error,
                format!(
                    "Use a version_id returned for that path ({path}) by read_file or a successful write."
                ),
            )
        })?;
    if let Some((offset, change)) = history[*version_id..]
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(offset, exchange)| Some((offset, exchange.confirmed_single_file_edit()?)))
        .find(|(_, change)| Path::new(&change.path) == Path::new(path))
        && change.after != *digest
    {
        return Err(ToolResult::new(
            ToolStatus::Error,
            format!(
                "{path} was updated by a successful write. Use its version_id={} with fragments that still match, or read the relevant range again.",
                version_id + offset + 1
            ),
        ));
    }
    Ok(Some(ToolCall::ApplyPatch {
        edits: edits
            .iter()
            .map(|edit| FileEdit {
                path: path.clone(),
                expected_sha256: digest.clone(),
                old: edit.old.clone(),
                new: edit.new.clone(),
            })
            .collect(),
    }))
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
