//! Admit, journal, and dispatch resolved workspace effects.

use super::*;

pub(super) fn model_batch(
    turn: ModelTurn,
    assistant_replay: Option<crate::model::ReplayRef>,
    scope: ReplayScope<'_>,
    replay_native: bool,
    grounded_on: Option<Snapshot>,
) -> Option<Event> {
    let calls = match turn {
        ModelTurn::Tool(call) => vec![call],
        ModelTurn::ToolBatch { calls } => calls,
        _ => return None,
    };
    let calls = calls
        .into_iter()
        .map(|request| PlannedTool {
            execution_id: uuid::Uuid::new_v4().to_string(),
            call: request.call,
            replay: request
                .provider_call
                .filter(|_| replay_native)
                .map(|call| CallReplay {
                    binding: scope.binding.clone(),
                    version: scope.version,
                    profile: scope.profile,
                    client: Some(scope.client.into()),
                    call,
                }),
        })
        .collect();
    Some(Event::ToolBatchAccepted {
        batch_id: uuid::Uuid::new_v4().to_string(),
        calls,
        assistant_replay: assistant_replay.filter(|_| replay_native),
        grounded_on,
    })
}

pub(super) async fn recover_tool_work(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: &Run,
    tools: &mut impl ToolExecutor,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
) -> Result<Option<(RunOutcome, String)>, String> {
    let queued = ledger
        .pending_batch
        .as_ref()
        .filter(|batch| ledger.pending.is_none() && batch.next == 0)
        .and_then(|batch| batch.grounded_on.as_ref());
    if let Some(snapshot) = queued {
        match tools.snapshot(work).await {
            Ok(current) if current == *snapshot && current == run.baseline => {
                return execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang)
                    .await;
            }
            Ok(_) => {}
            Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
        }
    }
    recover_pending(
        ledger,
        store,
        tools,
        run.acknowledge_uncertain,
        &mut control.on_event,
    )
    .map(|message| message.map(|message| (RunOutcome::Blocked, message)))
}

pub(super) fn recover_pending(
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

pub(super) fn stopped(work: &WorkControl) -> Option<(BatchStop, RunOutcome, &'static str)> {
    let stop = work.stopped()?;
    let (batch, run) = match stop {
        WorkStop::Cancelled => (BatchStop::Cancelled, RunOutcome::Cancelled),
        WorkStop::Deadline => (BatchStop::BudgetExhausted, RunOutcome::BudgetExhausted),
    };
    Some((batch, run, stop.message()))
}

pub(super) fn queue_runtime_tool(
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
            grounded_on: None,
        },
        observe,
    )
}

pub(super) async fn execute_batch(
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
        let prepared = prepared.and_then(|effect| {
            if run.profile == ProfileId::Adaptive
                && change_plan::scoped_write(&call.call)
                && let Some(error) = solution::write_scope_error(ledger, &effect)
            {
                return Err(error);
            }
            Ok(effect)
        });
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
                if let Some(result) = super::memory::execute(&intent.call, ledger, tools, work) {
                    result
                } else if let Some(call) = executable {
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

pub(super) async fn execute_until(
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
