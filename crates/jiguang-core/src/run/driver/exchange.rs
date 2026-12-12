use super::*;
impl Samples {
    fn capture(
        model: &impl ModelAdapter,
        validation: &Validation<'_>,
        prepared: &PreparedRequest,
        attempts: u64,
    ) -> Self {
        let run = validation.run;
        let context = validation.context;
        let request = &prepared.bytes;
        let token_reservation = prepared.token_reservation;
        let completion_only = prepared.completion_only;
        let repairing_review = validation.review_repair.is_some();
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
        .then(|| MeteredWire::capture_large_prompt(request))
        .flatten();

        Self {
            opening_wire,
            window_wire,
            scoped_wire,
        }
    }

    fn settle(
        self,
        inputs: &mut Inputs,
        result: &Reply,
        usage: Option<Usage>,
        token_reservation: Option<TokenReservation>,
        decoded_reply: bool,
    ) {
        let Self {
            opening_wire,
            window_wire,
            scoped_wire,
        } = self;
        let error = result.as_ref().err();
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
        inputs.opening_input = MeteredWire::from_opening(
            opening_wire.filter(|_| result.is_ok() && !rejected_tools),
            usage,
            token_reservation,
        );
        inputs.nearby_window_input = MeteredWire::from_receipt(
            window_wire.filter(|_| result.is_ok() && !rejected_tools),
            usage,
            token_reservation,
        );
        inputs.scoped_retry_input = if rejected_tools {
            MeteredWire::from_receipt(scoped_wire, usage, token_reservation)
        } else {
            MeteredWire::from_rejection(
                scoped_wire,
                error.filter(|_| decoded_reply),
                token_reservation,
            )
        };
    }
}

pub(super) async fn send(
    model: &mut impl ModelAdapter,
    store: &mut impl EventStore,
    control: &mut RunControl<'_, impl FnMut(&Envelope), impl FnMut(&str)>,
    work: &WorkControl,
    inputs: &mut Inputs,
    prepared: &mut PreparedRequest,
    validation: Validation<'_>,
) -> Result<Result<Exchange, Outcome>, String> {
    let run = validation.run;
    let ledger = validation.ledger;
    let cancel = &work.cancel;
    let deadline = work.deadline.expect("run has a deadline");
    if let Some((_, outcome, message)) = stopped(work) {
        return Ok(Err((outcome, message.into())));
    }
    let attempts = ledger.run_attempts + 1;

    let samples = Samples::capture(model, &validation, prepared, attempts);
    let request = std::mem::take(&mut prepared.bytes);
    let token_reservation = prepared.token_reservation;
    let completion_only = prepared.completion_only;
    let tool_recovery_batch = prepared.tool_recovery_batch.take();
    let request_bytes = request.len();
    let start = match store.append(
        &ledger.task.id,
        ledger.version,
        Some(&run.id),
        &Event::ModelStarted {
            presented_source: prepared.presented_reads.manifest(),
            cache_prefix: CachePrefixTrace::compare(
                &mut inputs.previous_prefix,
                model.cache_prefix_fingerprints(&request),
            ),
            attempt: attempts,
            input_bytes: request_bytes,
            tool_recovery_batch,
            completion_only,
            contract_review: validation.review_turn.is_some(),
            token_reservation,
        },
    ) {
        Ok(event) => event,
        Err(reason) if store.request_denied(&reason) => {
            return Ok(Err((RunOutcome::BudgetExhausted, reason)));
        }
        Err(error) => return Err(error),
    };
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

    let result = model_reply.and_then(|reply| validation.check(prepared, reply));
    Ok(Ok(Exchange {
        start,
        result,
        decoded_reply,
        samples,
    }))
}

impl Validation<'_> {
    fn review(&self, reply: &mut ModelReply, compact_named_review: bool) -> Result<(), ModelError> {
        let Self {
            run,
            ledger,
            review_turn,
            context,
            ..
        } = *self;
        if let Some(repair) = self.review_repair {
            normalize_review_edit(reply, repair, ledger, self.scope)?;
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
                    message: "The focused description check has no full-diff review verdict."
                        .into(),
                };
            }
        }
        if run.profile.uses_version_id()
            && let Some(finding) = review_turn
                .and_then(|review| review.regression_assertion(&ledger.task, &ledger.history))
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

        Ok(())
    }
    fn check(&self, prepared: &PreparedRequest, reply: ModelReply) -> Reply {
        let Self {
            run,
            ledger,
            scope,
            context,
            ..
        } = *self;
        let adaptive = run.profile == ProfileId::Adaptive;
        let allowed_actions = &prepared.allowed_actions;
        tool_admission::check_turn(reply, ledger, scope, |mut reply| {
            if let Some(advertised) = allowed_actions
                && workflow::reject_unavailable(&mut reply, advertised)
            {
                return Ok((reply, false));
            }
            if adaptive && tool_admission::reject_unbound_edit(&mut reply, ledger) {
                return Ok((reply, false));
            }

            self.review(&mut reply, prepared.compact_named_review)?;
            if prepared.completion_only {
                let mut reply = normalize_completion_only(reply, prepared.review_decision)?;
                validate_planned_reply(&mut reply, ledger, run, context.workspace)?;
                return Ok((reply, false));
            }
            self.action(prepared, reply)
        })
    }

    fn action(&self, prepared: &PreparedRequest, reply: ModelReply) -> Reply {
        let Self {
            run,
            ledger,
            scope,
            context,
            restored_source,
            ..
        } = *self;
        let pending_creation = context.pending_creation;
        let repair = self.repair.filter(|_| prepared.repair_only);
        let guide_paths = if prepared.cli_contract {
            Context::instruction_docs(context.project_instructions)
        } else {
            Vec::new()
        };
        let mode = match prepared.first_action {
            Some(action) => {
                DeliveryMode::FirstAction(action, &prepared.visible_source, restored_source)
            }
            None if prepared.compact_delivery => DeliveryMode::Regression,
            None if prepared.cli_contract => DeliveryMode::CliContract(
                &guide_paths,
                &prepared.visible_source,
                pending_creation,
                prepared.cli_edit_ready,
                prepared.cli_dependency.as_ref(),
            ),
            None if let Some(scope) = prepared.verification_edit.as_ref() => {
                DeliveryMode::VerificationEdit(scope)
            }
            None => DeliveryMode::Normal(pending_creation, &prepared.visible_source),
        };
        let (mut reply, restores_source) =
            validate_reply(reply, repair, context.delivery, mode, ledger, scope)?;
        validate_planned_reply(&mut reply, ledger, run, context.workspace)?;
        Ok((reply, restores_source))
    }
}
fn needs_receipt(run: &Run, result: &Reply) -> bool {
    let adaptive = run.profile == ProfileId::Adaptive;
    adaptive
        && !run.budget.request_policy().is_legacy()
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
}

impl<S: EventStore, M: ModelAdapter, T: ToolExecutor, E: FnMut(&Envelope), F: FnMut(&str)>
    Driver<'_, '_, S, M, T, E, F>
{
    pub(super) async fn settle(
        &mut self,
        turn: Turn,
        prepared: PreparedRequest,
        plan: AfterBatch,
        exchange: Exchange,
    ) -> Step {
        let Exchange {
            start,
            result,
            decoded_reply,
            samples,
        } = exchange;
        let ledger = &mut *self.ledger;
        let store = &mut *self.store;
        let run = self.run;
        let scope = self.scope;
        let model = &mut *self.model;
        let control = &mut *self.control;

        let adaptive = run.profile == ProfileId::Adaptive;
        let replay_native = plan.replay_native;
        ledger.apply(start)?;
        let (usage, error) = match &result {
            Ok((reply, _)) => (reply.usage, None),
            Err(error) => (error.usage, Some(error.clone())),
        };

        samples.settle(
            &mut self.inputs,
            &result,
            usage,
            prepared.token_reservation,
            decoded_reply,
        );
        let metered_response = error.as_ref().is_none_or(|error| {
            input_calibration::accepts_failure_receipt(run.profile, error.kind, decoded_reply)
        });
        let settlement = Event::ModelFinished {
            cache_usage: model.take_request_cache_usage(),
            usage,
            error,
            input_sample: prepared
                .calibration_sample
                .filter(|_| metered_response && usage.is_some()),
            tool_rejection: result
                .as_ref()
                .ok()
                .and_then(|(reply, _)| tool_admission::settlement(reply, scope, replay_native)),
        };
        let overrun = run.budget.usage_overrun(ledger, usage);
        let atomic_batch = (adaptive
            && usage.is_some()
            && overrun.is_none()
            && replay_native
            && !plan.repairing_review)
            .then(|| {
                let (reply, _) = result.as_ref().ok()?;
                model_batch(
                    reply.turn.clone(),
                    reply.assistant_replay.clone(),
                    scope,
                    true,
                    Some(turn.workspace.clone()),
                )
            })
            .flatten();
        let batch_committed = atomic_batch.is_some();
        if let Some(batch) = atomic_batch {
            ledger.record_model_batch(store, settlement, batch, &mut control.on_event)?;
        } else {
            ledger.record(store, settlement, &mut control.on_event)?;
        }

        if let Some(reason) = overrun {
            return Ok(Some((RunOutcome::BudgetExhausted, reason)));
        }
        if usage.is_none() && (store.requires_usage_receipt() || needs_receipt(run, &result)) {
            return Ok(Some((
                RunOutcome::Failed,
                "The model request has no terminal usage receipt. Its reservation remains held."
                    .into(),
            )));
        }
        let (reply, restores_source) = match result {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(self
                    .retries
                    .failed(ledger, run, error, prepared.token_reservation, self.work)
                    .await);
            }
        };
        self.retries.success(run, turn.context_retry.as_ref());
        self.dispatch(
            turn.workspace,
            prepared,
            plan,
            batch_committed,
            reply,
            restores_source,
        )
        .await
    }
}

impl Retries {
    fn success(&mut self, run: &Run, context_retry: Option<&ContextRetry>) {
        self.retry_count = 0;
        self.output_retry_count = 0;
        self.output_budget = run.budget.initial_output();
        if !run.budget.uses_window_history()
            && !run.profile.uses_solution()
            && let Some(retry) = context_retry
            && retry.byte_ceiling.is_some()
        {
            // Older profiles scoped the byte limit to the rest of this Run.
            self.legacy_byte_cap = Some(retry.byte_cap);
        }
    }
    async fn failed(
        &mut self,
        ledger: &Ledger,
        run: &Run,
        error: ModelError,
        token_reservation: Option<TokenReservation>,
        work: &WorkControl,
    ) -> Option<Outcome> {
        let deadline = work.deadline.expect("run has a deadline");
        let cancel = &work.cancel;
        if error.kind == ModelErrorKind::ContextLimit
            && self.legacy_byte_cap.is_none()
            && matches!(
                ledger.context_limit_recovery,
                Some(ContextLimitRecovery::Retry { .. })
            )
        {
            return None;
        }
        if error.kind != ModelErrorKind::Cancelled
            && error.kind != ModelErrorKind::ContextLimit
            && let Some(ContextLimitRecovery::Blocked { message }) = &ledger.context_limit_recovery
        {
            return Some((RunOutcome::Blocked, message.clone()));
        }
        let provider_delay = error.retry_after_ms;
        if error.hit_output_limit() {
            let sent_output =
                token_reservation.map_or(self.output_budget, |reserved| reserved.output_tokens);
            self.output_budget = sent_output
                .saturating_mul(2)
                .max(self.output_budget)
                .min(run.budget.max_output());
        }
        let attempts = if error.hit_output_limit() && !run.budget.request_policy().is_legacy() {
            &mut self.output_retry_count
        } else {
            &mut self.retry_count
        };
        match decide_model_failure(error, *attempts, run.profile.invalid_output_hint()) {
            FailureAction::Retry {
                next_retry_count,
                backoff,
                feedback: next_feedback,
            } => {
                *attempts = next_retry_count;
                self.feedback = next_feedback;
                match retry_delay(
                    backoff,
                    provider_delay,
                    deadline.saturating_duration_since(Instant::now()),
                    model_budget_stop(
                        &run.budget,
                        ledger.run_attempts,
                        run.budget.remaining(ledger),
                    )
                    .is_none(),
                ) {
                    Ok(Some(delay)) => tokio::select! {
                        _ = cancel.cancelled() => {},
                        _ = sleep(delay) => {},
                    },
                    Ok(None) => {}
                    Err(reason) => return Some((RunOutcome::BudgetExhausted, reason.into())),
                }
            }
            FailureAction::Stop { outcome, message } => return Some((outcome, message)),
        }

        None
    }
}
