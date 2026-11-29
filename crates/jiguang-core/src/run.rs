use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    completion,
    context::Context,
    event::{Envelope, Event, EventStore, Ledger},
    model::ModelTurn,
    model::{ModelAdapter, ModelBinding, ModelError, ModelErrorKind},
    ports::{Artifact, Effect, Snapshot, ToolExecutor, ToolIntent, ToolResult, ToolStatus},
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
    pub workspace_diff: Option<Artifact>,
    pub workspace_snapshot: Option<Snapshot>,
    pub verified_checks: Vec<completion::VerifiedCheck>,
    pub missing_criteria: Vec<String>,
    pub message: String,
}

pub struct RunControl<'a, EventObserver, TextObserver> {
    pub cancel: &'a CancellationToken,
    pub on_event: EventObserver,
    pub on_text: TextObserver,
}

pub async fn run_task(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    mut control: RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
) -> Result<RunReport, String> {
    let deadline = Instant::now() + Duration::from_secs(run.budget.seconds);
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
    let (outcome, message) =
        drive(ledger, store, &run, model, tools, &mut control, deadline).await?;
    let diff = tools.changes();
    let (outcome, message, snapshot) = match tools.snapshot() {
        Ok(snapshot) => {
            if outcome == RunOutcome::Completed
                && !completion::missing(&ledger.task, &ledger.history, &snapshot).is_empty()
            {
                (
                    RunOutcome::Blocked,
                    "Workspace changed before settlement.".into(),
                    Some(snapshot),
                )
            } else {
                (outcome, message, Some(snapshot))
            }
        }
        Err(error) if outcome == RunOutcome::Completed => (RunOutcome::Blocked, error, None),
        Err(_) => (outcome, message, None),
    };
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
    let applicable_snapshot = snapshot.filter(|_| ledger.pending.is_none());
    let missing_criteria = applicable_snapshot.map_or_else(
        || {
            ledger
                .task
                .acceptance_criteria
                .iter()
                .map(|criterion| criterion.id.clone())
                .collect()
        },
        |snapshot| completion::missing(&ledger.task, &ledger.history, snapshot),
    );
    RunReport {
        outcome,
        steps: ledger.run_attempts,
        tools: ledger.run_tools,
        known_tokens: ledger.run_tokens,
        workspace_diff: None,
        workspace_snapshot: snapshot.cloned(),
        verified_checks: applicable_snapshot.map_or_else(Vec::new, |snapshot| {
            completion::verified(&ledger.task, &ledger.history, snapshot)
        }),
        missing_criteria,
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
    deadline: Instant,
) -> Result<(RunOutcome, String), String> {
    let cancel = control.cancel;
    let observe = &mut control.on_event;
    if ledger.task.acceptance_criteria.is_empty() {
        return Ok((
            RunOutcome::NeedsInput,
            "Define at least one acceptance check.".into(),
        ));
    }
    if let Some(intent) = &ledger.pending {
        let execution_id = intent.execution_id.clone();
        let result = tools.reconcile(intent);
        if result.status == ToolStatus::Uncertain && !run.acknowledge_uncertain {
            return Ok((RunOutcome::Blocked, result.output));
        }
        ledger.record(
            store,
            Event::ToolFinished {
                execution_id,
                result,
                reconciled: true,
            },
            observe,
        )?;
    }

    let project_instructions = match tools.project_instructions() {
        Ok(instructions) => instructions,
        Err(error) => return Ok((RunOutcome::Blocked, error)),
    };
    let run_history_start = ledger.history.len();
    let mut feedback = String::new();
    let mut completion_retries = 0;
    let mut retry_count = 0;
    let mut consecutive_repeats = 0;
    let mut input_bytes = run.budget.input_bytes;
    loop {
        if cancel.is_cancelled() {
            return Ok((RunOutcome::Cancelled, "Run cancelled.".into()));
        }
        if Instant::now() >= deadline
            || ledger.run_attempts >= run.budget.steps
            || run.budget.tokens.saturating_sub(ledger.run_tokens) < 16
        {
            return Ok((
                RunOutcome::BudgetExhausted,
                "Run time, model request or token budget exhausted.".into(),
            ));
        }
        let workspace = match tools.snapshot() {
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
        let mut context = Context {
            task: &ledger.task,
            project_instructions: project_instructions.as_deref(),
            baseline: &run.baseline,
            workspace: &workspace,
            changed_paths: &changed_paths,
            missing_criteria: &missing,
            user_input: &run.user_input,
            granted_commands: &run.granted_commands,
            feedback: &feedback,
            omitted_tool_exchanges: 0,
            history: &ledger.history,
        };
        let output_tokens = run
            .budget
            .output_tokens
            .min(run.budget.tokens - ledger.run_tokens);
        let size = loop {
            match model.request_size(&context, output_tokens) {
                Ok(size) if size <= input_bytes => break size,
                Ok(_) if context.shorten() => {}
                Ok(_) => {
                    return Ok((
                        RunOutcome::Blocked,
                        "context_limit: required context exceeds the input budget.".into(),
                    ));
                }
                Err(error) => return Ok((RunOutcome::Failed, error.message)),
            }
        };
        let attempts = ledger.run_attempts + 1;
        let start = store.append(
            &ledger.task.id,
            ledger.version,
            Some(&run.id),
            &Event::ModelStarted {
                attempt: attempts,
                input_bytes: size,
            },
        )?;
        observe(&start);
        let request_time = Duration::from_secs(run.budget.request_seconds)
            .min(deadline.saturating_duration_since(Instant::now()));
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ModelError::new(ModelErrorKind::Cancelled, "Model request cancelled.")),
            result = timeout(request_time, model.next_turn(&context, output_tokens, &mut control.on_text)) =>
                result.unwrap_or_else(|_| Err(ModelError::new(ModelErrorKind::Timeout, "Model request timed out."))),
        };
        ledger.apply(start)?;
        let (usage, error) = match &result {
            Ok(reply) => (reply.usage, None),
            Err(error) => (error.usage, Some(error.clone())),
        };
        ledger.record(store, Event::ModelFinished { usage, error }, observe)?;
        let turn = match result {
            Ok(reply) => {
                retry_count = 0;
                reply.turn
            }
            Err(error) => match error.kind {
                ModelErrorKind::Cancelled => return Ok((RunOutcome::Cancelled, error.message)),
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
                    feedback = format!("Previous model attempt failed: {}", error.message);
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
                let snapshot = match tools.snapshot() {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Ok((RunOutcome::Blocked, error)),
                };
                let missing = completion::missing(&ledger.task, &ledger.history, &snapshot);
                ledger.record(
                    store,
                    Event::CompletionEvaluated {
                        snapshot,
                        missing: missing.clone(),
                        candidate: message.clone(),
                    },
                    observe,
                )?;
                if missing.is_empty() {
                    return Ok((RunOutcome::Completed, message));
                }
                if completion_retries == 2 || ledger.run_attempts == run.budget.steps {
                    return Ok((
                        RunOutcome::Blocked,
                        format!(
                            "Completion requires passing checks: {}. Model reported: {message}",
                            missing.join(", ")
                        ),
                    ));
                }
                completion_retries += 1;
                feedback = format!(
                    "Completion rejected. Run verify for missing or stale checks: {}.",
                    missing.join(", ")
                );
            }
            ModelTurn::Tool { call } => {
                if Instant::now() >= deadline
                    || run.budget.tokens.saturating_sub(ledger.run_tokens) < 16
                    || ledger.run_tools >= run.budget.tools
                {
                    return Ok((
                        RunOutcome::BudgetExhausted,
                        "Run time, token or tool budget exhausted.".into(),
                    ));
                }
                if cancel.is_cancelled() {
                    return Ok((
                        RunOutcome::Cancelled,
                        "Run cancelled before tool execution.".into(),
                    ));
                }
                let prepared = tools.prepare(&call);
                let effect = prepared.as_ref().cloned().unwrap_or(Effect::ReadOnly);
                let intent = ToolIntent {
                    execution_id: uuid::Uuid::new_v4().to_string(),
                    call,
                    effect,
                };
                ledger.record(
                    store,
                    Event::ToolStarted {
                        intent: intent.clone(),
                    },
                    observe,
                )?;
                let result = match prepared {
                    Ok(_) => execute_until(tools, &intent, cancel, deadline).await,
                    Err(error) => error,
                };
                if result.status == ToolStatus::Uncertain {
                    let outcome = if cancel.is_cancelled() {
                        RunOutcome::Cancelled
                    } else if Instant::now() >= deadline {
                        RunOutcome::BudgetExhausted
                    } else {
                        RunOutcome::Blocked
                    };
                    let message = result.output.clone();
                    ledger.record(
                        store,
                        Event::ToolUncertain {
                            execution_id: intent.execution_id,
                            result,
                        },
                        observe,
                    )?;
                    return Ok((outcome, message));
                }
                let status = result.status;
                let repeated = ledger.history[run_history_start..]
                    .iter()
                    .rev()
                    .take(8)
                    .any(|exchange| {
                        exchange.intent.call == intent.call
                            && exchange.intent.effect == intent.effect
                            && exchange.result == result
                    });
                consecutive_repeats = if repeated { consecutive_repeats + 1 } else { 0 };
                let output = result.output.clone();
                ledger.record(
                    store,
                    Event::ToolFinished {
                        execution_id: intent.execution_id,
                        result,
                        reconciled: false,
                    },
                    observe,
                )?;
                match status {
                    ToolStatus::Conflict => return Ok((RunOutcome::Blocked, output)),
                    ToolStatus::NeedsApproval => return Ok((RunOutcome::NeedsInput, output)),
                    _ if consecutive_repeats >= 3 => {
                        return Ok((
                            RunOutcome::ProgressStalled,
                            "Repeated tool calls yielded the same observations.".into(),
                        ));
                    }
                    _ => {}
                }
                feedback.clear();
            }
        }
    }
}

async fn execute_until(
    tools: &mut impl ToolExecutor,
    intent: &ToolIntent,
    cancel: &CancellationToken,
    deadline: Instant,
) -> ToolResult {
    let tool_cancel = cancel.child_token();
    let execution = tools.execute(intent, &tool_cancel);
    tokio::pin!(execution);
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(deadline) => {
            tool_cancel.cancel();
            execution.await
        }
        result = &mut execution => result,
    }
}
