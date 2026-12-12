use super::*;
impl<S: EventStore, M: ModelAdapter, T: ToolExecutor, E: FnMut(&Envelope), F: FnMut(&str)>
    Driver<'_, '_, S, M, T, E, F>
{
    pub(super) async fn dispatch(
        &mut self,
        workspace: Snapshot,
        prepared: PreparedRequest,
        plan: AfterBatch,
        batch_committed: bool,
        reply: ModelReply,
        restores_source: bool,
    ) -> Step {
        let ledger = &mut *self.ledger;
        let store = &mut *self.store;
        let run = self.run;
        let tools = &mut *self.tools;
        let control = &mut *self.control;
        let work = self.work;

        let review_turn = self.review.as_ref();
        let review_decision = prepared.review_decision;
        let verified_resume = self.verified_resume;
        match reply.turn {
            ModelTurn::RejectedTools { .. } => return Ok(tool_admission::stop(ledger)),
            ModelTurn::NeedsInput { message } => {
                return Ok(Some((RunOutcome::NeedsInput, message)));
            }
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
                    return Ok(Some((RunOutcome::NeedsInput, message)));
                };
                match tools.snapshot(work).await {
                    Ok(snapshot) if snapshot == review.snapshot => {}
                    Ok(_) => {
                        return Ok(Some((
                            RunOutcome::Blocked,
                            "Workspace changed during contract review.".into(),
                        )));
                    }
                    Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
                }
                ledger.record(store, request, &mut control.on_event)?;

                self.retries.feedback.clear();
            }
            ModelTurn::Finish { message } => {
                let attempt = CompletionAttempt {
                    verified_resume,
                    review_snapshot: review_turn.map(|review| &review.snapshot),
                    retries: &mut self.progress.completion_retries,
                };
                match attempt
                    .evaluate(ledger, store, tools, run, control, work, message)
                    .await?
                {
                    FinishDecision::End(outcome) => return Ok(Some(outcome)),
                    FinishDecision::Continue(instructions) => self.retries.feedback = instructions,
                }
            }

            turn => {
                if reply.usage.is_none() && run.budget.remaining(ledger) < MIN_MODEL_REQUEST_TOKENS
                {
                    let message = "The model did not report usage and its reservation exhausted the token budget.";
                    return Ok(Some((RunOutcome::BudgetExhausted, message.into())));
                }
                let event = if batch_committed {
                    None
                } else {
                    Some(
                        model_batch(
                            turn,
                            reply.assistant_replay,
                            self.scope,
                            plan.replay_native,
                            None,
                        )
                        .ok_or("Expected a validated model tool batch.")?,
                    )
                };
                return self
                    .batch(workspace, prepared, plan, event, restores_source)
                    .await;
            }
        }
        Ok(None)
    }
    async fn batch(
        &mut self,
        workspace: Snapshot,
        prepared: PreparedRequest,
        plan: AfterBatch,
        event: Option<Event>,
        restores_source: bool,
    ) -> Step {
        let ledger = &mut *self.ledger;
        let store = &mut *self.store;
        let tools = &mut *self.tools;
        let run = self.run;
        let control = &mut *self.control;
        let work = self.work;
        if plan.focused || plan.repairing_review {
            match tools.snapshot(work).await {
                Ok(current) if current == workspace => {}
                Ok(_) => {
                    return Ok(Some((
                        RunOutcome::Blocked,
                        "The workspace changed while preparing the localized repair.".into(),
                    )));
                }
                Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
            }
        }

        let before_batch = ledger.history.len();
        if let Some(batch) = event {
            ledger.record(store, batch, &mut control.on_event)?;
        }
        if let Some(outcome) =
            execute_batch(ledger, store, tools, run, control, work, RunLoop::Jiguang).await?
        {
            return Ok(Some(outcome));
        }

        let edited = ledger
            .history
            .last()
            .and_then(|e| e.confirmed_single_file_edit())
            .is_some();
        if (plan.dispatch_focused_checks || plan.repair_recheck.is_some()) && edited {
            self.recovery.record_edit_attempt();
        }
        self.progress
            .track_reads(ledger, prepared.first_action.is_some(), restores_source);
        if let Some(outcome) = self.recheck(&prepared, plan, before_batch, edited).await? {
            return Ok(Some(outcome));
        }
        let progress = &mut self.progress;
        let run_history_start = progress.history_start;
        self.retries.feedback = match progress.stall.observe_batch(
            &self.ledger.history[run_history_start..],
            before_batch - run_history_start,
            &prepared.presented_reads,
            prepared
                .omitted_read_exchanges
                .saturating_sub(run_history_start),
            progress.observed_reads.as_mut(),
        ) {
            ToolProgress::Continue => String::new(),
            ToolProgress::Redirect(message) => message,
            ToolProgress::Stalled => {
                return Ok(Some((
                    RunOutcome::ProgressStalled,
                    "Three consecutive tool batches yielded no new evidence.".into(),
                )));
            }
        };

        Ok(None)
    }
    async fn recheck(
        &mut self,
        prepared: &PreparedRequest,
        plan: AfterBatch,
        before_batch: usize,
        edited: bool,
    ) -> Step {
        let ledger = &mut *self.ledger;
        let run = self.run;
        let tools = &mut *self.tools;
        let control = &mut *self.control;
        let work = self.work;
        let store = &mut *self.store;
        let cli_edited = prepared.cli_contract
            && ledger.history[before_batch..]
                .iter()
                .any(|entry| entry.confirmed_single_file_edit().is_some());
        let check = plan.repair_recheck.or_else(|| {
            cli_edited.then(|| ToolCall::Verify {
                criterion_id: "behavior".into(),
            })
        });

        if let Some(check) = check {
            if cli_edited || edited {
                return self.local([check]).await;
            }
        } else if closeout_format::verify_after_batch(
            ledger,
            run,
            before_batch,
            plan.focused || prepared.verification_edit.is_some() || self.review.is_some(),
        ) {
            return closeout_format::verify_edit(ledger, store, tools, run, control, work).await;
        }
        Ok(None)
    }
}
impl Progress {
    fn track_reads(&mut self, ledger: &Ledger, first: bool, restores_source: bool) {
        if first
            && let Some(entry) = ledger.history.last().filter(|entry| {
                matches!(entry.intent.call, ToolCall::ReadFile { .. })
                    && entry.result.status == ToolStatus::Ok
            })
        {
            self.first_edit_reads = self.first_edit_reads.saturating_add(1);
            if restores_source {
                self.restored_source.record_observation(entry);
            }
        }
    }
}
