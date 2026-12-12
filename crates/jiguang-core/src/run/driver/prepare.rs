use super::*;
fn preparation_read(context: &Context<'_>, ledger: &Ledger, run: &Run) -> Option<ToolCall> {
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
}

fn needs_review(ledger: &Ledger, run: &Run, turn: &Turn) -> bool {
    run.review_before_completion
        && turn.missing.is_empty()
        && !turn.solution_pending
        && review_repair(ledger, run, turn).is_none()
}
fn review_repair<'a>(ledger: &'a Ledger, run: &Run, turn: &Turn) -> Option<ReviewRepair<'a>> {
    run.review_before_completion
        .then(|| ReviewRepair::for_workspace(ledger, &turn.workspace))
        .flatten()
        .filter(|repair| run.profile.uses_version_id() || repair.finding.externally_reported)
}
impl<S: EventStore, M: ModelAdapter, T: ToolExecutor, E: FnMut(&Envelope), F: FnMut(&str)>
    Driver<'_, '_, S, M, T, E, F>
{
    async fn refresh_review(&mut self, turn: &Turn) -> Result<(), String> {
        if !needs_review(self.ledger, self.run, turn) {
            self.review = None;
        } else if self
            .review
            .as_ref()
            .is_none_or(|r| r.snapshot != turn.workspace)
        {
            self.review = Some(
                ContractReview::capture(self.tools, &turn.workspace, self.ledger, self.work)
                    .await?,
            );
        }
        Ok(())
    }

    pub(super) async fn prepare(&mut self, turn: Turn) -> Step {
        if let Err(error) = self.refresh_review(&turn).await {
            return Ok(Some((RunOutcome::Blocked, error)));
        }
        if !self.verified_resume {
            let actions = self.local_actions(&turn);
            if !actions.is_empty() {
                return self.local(actions).await;
            }
        }
        self.prompt(turn).await
    }

    fn delivery<'a>(
        ledger: &'a Ledger,
        run: &Run,
        tools: &impl ToolExecutor,
        work: &WorkControl,
        turn: &Turn,
    ) -> Option<delivery::DeliveryBudget<'a>> {
        let adaptive = run.profile == ProfileId::Adaptive;
        let remaining_tools = turn.remaining_tools;
        let remaining_tokens = turn.remaining_tokens;

        let mut delivery = (!adaptive)
            .then(|| delivery::DeliveryBudget::plan(ledger, &turn.missing, remaining_tools))
            .flatten();
        let near_delivery = early_checks::near_delivery_budget(run, remaining_tokens);
        if !turn.changed_paths.is_empty()
            && (near_delivery || turn.missing.len() < ledger.task.acceptance_criteria.len())
            && let Some(plan) = &mut delivery
        {
            plan.observe_pending_file(|path| tools.file_is_missing(path, work));
        }

        delivery
    }

    fn local_actions(&mut self, turn: &Turn) -> Vec<ToolCall> {
        let run = self.run;
        let ledger = &*self.ledger;
        let tools = &*self.tools;
        let work = self.work;
        let model = &*self.model;
        let review_turn = self.review.as_ref();
        let recovery = &mut self.recovery;
        let delivery = Self::delivery(ledger, run, tools, work, turn);
        let delivery = delivery.as_ref();
        let adaptive = run.profile == ProfileId::Adaptive;
        let review_repair = review_repair(ledger, run, turn);

        let remaining_tools = turn.remaining_tools;
        let near_delivery = early_checks::near_delivery_budget(run, turn.remaining_tokens);

        let delivery_action = (!adaptive)
            .then(|| {
                early_checks::legacy_delivery_action(
                    ledger,
                    run,
                    &turn.workspace,
                    &turn.missing,
                    delivery,
                    near_delivery,
                    model.preserves_request_prefix(),
                )
            })
            .flatten();
        if let Some(repair) = &review_repair {
            repair
                .observation(&ledger.history)
                .is_none()
                .then(|| repair.read())
                .into_iter()
                .collect()
        } else if let Some(action) = delivery_action {
            vec![action]
        } else if let Some(read) = review_turn
            .and_then(|review| review_read(review, ledger, run, tools, work, remaining_tools))
        {
            vec![read]
        } else if adaptive {
            Vec::new()
        } else if let Some(read) = recovery.prepare_formatter_read(ledger, run, &turn.workspace) {
            vec![read]
        } else {
            match recovery
                .prepare_signature_lint(ledger, run, &turn.workspace)
                .or_else(|| recovery.prepare_registered_regression(ledger, run, &turn.workspace))
                .or_else(|| recovery.prepare_check_repair(ledger, run, &turn.workspace))
            {
                Some(RecoveryEntry::Read(calls)) => calls,
                _ if !model.preserves_request_prefix() => recovery
                    .prepare_regression_example(
                        ledger,
                        run,
                        &turn.workspace,
                        &turn.missing,
                        delivery,
                    )
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            }
        }
    }
}
fn review_read(
    review: &ContractReview,
    ledger: &Ledger,
    run: &Run,
    tools: &impl ToolExecutor,
    work: &WorkControl,
    remaining_tools: u64,
) -> Option<ToolCall> {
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
}
impl<S: EventStore, M: ModelAdapter, T: ToolExecutor, E: FnMut(&Envelope), F: FnMut(&str)>
    Driver<'_, '_, S, M, T, E, F>
{
    fn guidance(&self, turn: &Turn) -> String {
        let ledger = &*self.ledger;
        let run = self.run;
        let adaptive = run.profile == ProfileId::Adaptive;
        let model = &*self.model;
        let tools = &*self.tools;
        let work = self.work;
        let feedback = &self.retries.feedback;
        let solution_pending = turn.solution_pending;
        let verified_resume = self.verified_resume;
        let retry_feedback = if ledger.run_attempts == 0
            && turn.workspace == run.baseline
            && !model.preserves_request_prefix()
        {
            &ledger.invalid_reply_feedback
        } else {
            feedback
        };
        let is_current_source = |path: &str, digest: &str| {
            tools
                .source_matches(std::path::Path::new(path), digest, work)
                .unwrap_or(false)
        };
        let behavior_feedback =
            if run.profile.uses_solution() && (!adaptive || requires_solution_workflow(ledger)) {
                Some(format!(
                    "{retry_feedback}\n{}",
                    solution::guidance(
                        ledger,
                        &turn.workspace,
                        turn.context_retry.is_some(),
                        adaptive.then_some(&is_current_source),
                    )
                ))
            } else if run.profile.uses_change_plan() {
                [
                    Some(retry_feedback.to_string()),
                    change_plan::guidance(ledger, &turn.workspace),
                    change_plan::failure_feedback(ledger, &turn.workspace),
                ]
                .into_iter()
                .flatten()
                .reduce(|first, line| format!("{first}\n{line}"))
            } else {
                behavior::feedback(ledger, run, &turn.workspace)
                    .map(|behavior| [retry_feedback.as_str(), &behavior].join("\n"))
            };
        let turn_feedback = behavior_feedback.as_deref().unwrap_or(retry_feedback);
        let adaptive_feedback = adaptive.then(|| {
            adaptive::TurnPhase::from_workspace(
                ledger,
                &turn.workspace,
                &turn.missing,
                solution_pending,
                verified_resume,
            )
            .combine(turn_feedback)
        });

        adaptive_feedback.unwrap_or_else(|| turn_feedback.to_owned())
    }

    fn prompt_limits<'a>(
        &'a self,
        turn: &Turn,
        context: &Context<'_>,
        memory_prompt: &'a memory::MemoryPrompt,
    ) -> RequestLimits<'a> {
        let ledger = &*self.ledger;
        let run = self.run;
        let adaptive = run.profile == ProfileId::Adaptive;
        let model = &*self.model;
        let verified_resume = self.verified_resume;
        let remaining_tokens = turn.remaining_tokens;
        let first_edit_reads = self.progress.first_edit_reads;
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
        RequestLimits {
            verified_resume,
            memory: Some(memory_prompt),
            input_bytes: turn.context_retry.as_ref().map_or(
                self.retries
                    .legacy_byte_cap
                    .unwrap_or(run.budget.input_bytes),
                |retry| retry.byte_cap,
            ),
            previous_prefix: &self.inputs.previous_prefix,
            window: run.budget.window(),
            checkpoint_through,
            checkpoint_reason: ledger
                .context_checkpoint
                .as_ref()
                .map(|checkpoint| checkpoint.reason),
            native_history_start: ledger
                .context_checkpoint
                .as_ref()
                .map_or(0, |item| item.native_history_start),
            context_retry_ceiling: turn
                .context_retry
                .as_ref()
                .and_then(|retry| retry.byte_ceiling),
            rejected_input_tokens: turn
                .context_retry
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
                    last_attempt: &self.inputs.last_soft_compaction,
                }),
            has_task_token_limit: (run.budget.uses_task_token_budget()
                && run.budget.task_tokens.is_some())
                || run.budget.task_token_limits.is_some(),
            remaining_tokens,
            directional_room: run.budget.directional_room(ledger),
            output_budget: self.retries.output_budget.max(retry_output),
            truncated_output,
            calibration: &ledger.input_calibration,
            opening_input: self.inputs.opening_input.as_ref(),
            nearby_window_input: self.inputs.nearby_window_input.as_ref(),
            scoped_retry_input: self.inputs.scoped_retry_input.as_ref(),
            review_usage: &ledger.review_usage,
            first_edit_reads,
            remaining_requests: run.budget.steps.saturating_sub(ledger.run_attempts),
            active_tool_rejection: ledger.tool_recovery.active_batch(),
        }
    }
    async fn prompt(&mut self, turn: Turn) -> Step {
        let feedback = self.guidance(&turn);
        let delivery = Self::delivery(self.ledger, self.run, self.tools, self.work, &turn);
        let run = self.run;
        let scope = self.scope;
        let ledger = &*self.ledger;
        let tools = &*self.tools;
        let work = self.work;
        let model = &*self.model;
        let adaptive = run.profile == ProfileId::Adaptive;
        let remaining_tools = turn.remaining_tools;
        let remaining_tokens = turn.remaining_tokens;
        let solution_pending = turn.solution_pending;
        let project_instructions = &self.project_instructions;
        let run_history_start = self.progress.history_start;
        let model_tools = &self.model_tools;
        let review_repair = review_repair(ledger, run, &turn);
        let review_turn = self.review.as_ref();
        let observed_checks = request::observed_checks(ledger, run, &turn.workspace);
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
        let memory_prompt = match memory::prompt(ledger, &turn.workspace, tools, work) {
            Ok(prompt) => prompt,
            Err(error) => return Ok(Some((RunOutcome::Blocked, error))),
        };
        if let Err(error) = memory::publish(
            ledger,
            Some(&turn.workspace),
            &turn.changed_paths,
            &turn.missing,
            None,
            tools,
        ) {
            return Ok(Some((RunOutcome::Blocked, error)));
        }
        let mut context = Context {
            task: &ledger.task,
            project_instructions: project_instructions.as_deref(),
            baseline: &run.baseline,
            workspace: &turn.workspace,
            changed_paths: &turn.changed_paths,
            missing_criteria: &turn.missing,
            observed_checks: &observed_checks,
            historical_baseline_failures: &historical_baseline_failures,
            remaining_tool_calls: remaining_tools,
            remaining_tokens,
            delivery: delivery.as_ref(),
            pending_creation,
            discovery_streak: if run.profile.compacts_discovery() {
                ledger
                    .resumed_discovery(&turn.workspace)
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
            tools: model_tools,
            granted_commands: &run.granted_commands,
            feedback: &feedback,
            retrying_truncated_output: ledger.output_limit_recovery.is_some(),
            solution_pending,
            solution_edits_pending: solution_pending
                && solution::defers_automatic_closeout(ledger, &turn.workspace),
            omitted_tool_exchanges: 0,
            source_history_start: ledger.source_history_start,
            history: &ledger.history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: ledger.recovery_start,
        };
        let mut repair_view = (!adaptive).then(|| self.recovery.view(&context)).flatten();
        if let Some(read) =
            self.preflight_read(&context, repair_view.is_some(), review_repair.is_some())
        {
            return self.local([read]).await;
        }
        let limits = self.prompt_limits(&turn, &context, &memory_prompt);
        let mut prepared = match request::prepare_request(
            &mut context,
            repair_view.as_ref(),
            review_turn,
            review_repair.as_ref(),
            scope,
            model,
            limits,
        ) {
            Ok(p) => p,
            Err(outcome) => return self.on_limit(&turn, outcome).await,
        };
        if let Some((through, reason)) = prepared.checkpoint {
            let checkpoint = ContextCheckpoint {
                task_revision: ledger.task.revision,
                required_documents: memory_prompt.required_ids(),
                event_cursor: ledger.version,
                through_exchange: through,
                native_history_start: prepared
                    .checkpoint_native_from
                    .unwrap_or(ledger.history.len()),
                workspace: turn.workspace,
                reason,
            };
            return self.checkpoint(checkpoint).await;
        }
        let plan = AfterBatch::new(
            &prepared,
            &mut repair_view,
            review_turn.is_some(),
            review_repair.is_some(),
        );
        let validation = Validation {
            ledger,
            run,
            scope,
            context: &context,
            review_turn,
            review_repair: review_repair.as_ref(),
            repair: repair_view.as_ref(),
            restored_source: &self.progress.restored_source,
        };
        let exchange = match send(
            self.model,
            self.store,
            self.control,
            work,
            &mut self.inputs,
            &mut prepared,
            validation,
        )
        .await?
        {
            Ok(response) => response,
            Err(stop) => return Ok(Some(stop)),
        };
        // Keep the tool/verification future off the daemon worker's prompt stack.
        Box::pin(self.settle(turn, prepared, plan, exchange)).await
    }

    fn preflight_read(
        &self,
        context: &Context<'_>,
        repair: bool,
        review_repair: bool,
    ) -> Option<ToolCall> {
        if self.verified_resume
            || self.run.profile == ProfileId::Adaptive
            || repair
            || self.review.is_some()
            || review_repair
            || self.model.preserves_request_prefix()
        {
            return None;
        }
        preparation_read(context, self.ledger, self.run)
    }

    async fn checkpoint(&mut self, checkpoint: ContextCheckpoint) -> Step {
        let reads = if self.refresh_recovered_solution {
            solution::recovery_reads(
                self.ledger,
                self.run,
                &checkpoint.workspace,
                checkpoint.through_exchange,
            )
        } else {
            Vec::new()
        };
        self.ledger.record(
            self.store,
            Event::ContextCheckpointed { checkpoint },
            &mut self.control.on_event,
        )?;
        self.local(reads).await
    }

    async fn on_limit(&mut self, turn: &Turn, outcome: Outcome) -> Step {
        if outcome.0 != RunOutcome::BudgetExhausted {
            return Ok(Some(outcome));
        }
        if self.run.profile != ProfileId::Adaptive
            && let Some(recovery) = self.recovery.enter(self.ledger, self.run, &turn.workspace)
        {
            return match recovery {
                RecoveryEntry::WithSource => Ok(None),
                RecoveryEntry::Read(calls) => self.local(calls).await,
            };
        }
        self.model_limit(outcome.1).await
    }
}
