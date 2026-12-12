use super::*;
// Meter the exact encoded candidate. Window admission, task accounting,
// and optional continuation headroom are deliberately independent.
struct Floors {
    minimum_output: u64,
    minimum_window_output: u64,
    output_budget_for_mode: u64,
}
struct Room {
    bounded: InputTokenEstimate,
    task_room: u64,
    window_room: u64,
    output_room: u64,
    input_fits: bool,
    affordable_output: u64,
    rejected: Option<u64>,
}
struct Accepted {
    bytes: Vec<u8>,
    token_reservation: Option<TokenReservation>,
    calibration_sample: Option<InputSample>,
    continuation_tokens: Option<u64>,
}
impl Room {
    fn measure(
        limits: RequestLimits<'_>,
        uncalibrated_input: InputTokenEstimate,
        input: InputTokenEstimate,
    ) -> Self {
        let RequestLimits {
            directional_room,
            remaining_tokens,
            window,
            rejected_input_tokens,
            ..
        } = limits;
        let bounded = directional_room.map_or(input, |room| {
            let proxy = room.bound_input(uncalibrated_input);
            if room.input_margin_bps.is_some() && proxy.tokens > input.tokens {
                proxy
            } else {
                input
            }
        });
        let task_room = remaining_tokens.saturating_sub(bounded.tokens);
        let input_fits = directional_room.is_none_or(|room| bounded.tokens <= room.input);
        let output_room = directional_room.map_or(u64::MAX, |room| room.output);
        let window_room = window.map_or(u64::MAX, |window| window.output_room(input));
        let affordable_output = task_room.min(window_room).min(output_room);
        let rejected = rejected_input_tokens.filter(|rejected| input.tokens >= *rejected);

        Self {
            bounded,
            task_room,
            window_room,
            output_room,
            input_fits,
            affordable_output,
            rejected,
        }
    }
    fn refusal(
        &self,
        limits: RequestLimits<'_>,
        floors: &Floors,
        input: InputTokenEstimate,
    ) -> Option<RequestLimit> {
        let RequestLimits {
            window,
            directional_room,
            ..
        } = limits;
        let Self {
            input_fits,
            window_room,
            bounded,
            rejected,
            output_room,
            ..
        } = *self;
        let Floors {
            minimum_output,
            minimum_window_output,
            ..
        } = *floors;
        Some(if let Some(rejected) = rejected {
            RequestLimit::ProviderContext { rejected }
        } else if let Some(window) = window.filter(|_| window_room < minimum_window_output) {
            RequestLimit::Window {
                window,
                estimated: input.tokens,
                minimum_output: minimum_window_output,
            }
        } else if !input_fits {
            RequestLimit::InputTokens {
                estimated: bounded.tokens,
                remaining: directional_room.map_or(u64::MAX, |room| room.input),
            }
        } else if output_room < minimum_output {
            RequestLimit::OutputTokens {
                remaining: output_room,
                minimum: minimum_output,
            }
        } else if self.affordable_output < minimum_output {
            RequestLimit::Tokens {
                estimated: bounded.tokens,
                minimum_output,
            }
        } else {
            return None;
        })
    }
}
impl<'a> Candidate<'a> {
    pub(super) fn admit(
        &self,
        context: &Context<'_>,
        model: &impl ModelAdapter,
        projection: Projection<'_>,
        bytes: Vec<u8>,
    ) -> Result<PreparedRequest, Adjustment<'a>> {
        let cap = self.byte_limit(context);
        if bytes.len() > cap {
            return Err(self.too_large(context, &projection, cap));
        }
        let floors = self.output_floors(context, &projection.input);
        let accepted = match self.estimate(context, model, &bytes, &floors) {
            None if let Some(rejected) = self.policy.limits.rejected_input_tokens => {
                return Err(Adjustment::Stop(
                    RequestLimit::ProviderContext { rejected }
                        .outcome(context, self.policy.limits.remaining_tokens),
                ));
            }
            None => Accepted {
                bytes,
                token_reservation: None,
                calibration_sample: None,
                continuation_tokens: None,
            },
            Some(estimate) => {
                let (input, shape) =
                    self.calibrate(context, model, &projection, &bytes, &floors, estimate);
                let room = Room::measure(self.policy.limits, estimate, input);
                self.check_fit(context, &projection, &floors, &room, input)?;
                self.reserve(context, model, &projection, bytes, (&floors, &room), shape)
            }
        };
        Ok(self.finish(context, projection, accepted))
    }
    fn byte_limit(&self, context: &Context<'_>) -> usize {
        let RequestLimits {
            input_bytes,
            context_retry_ceiling,
            ..
        } = self.policy.limits;
        let mode = self.mode;
        let preserves_request_prefix = self.policy.preserves_request_prefix;
        // Solution repair already omits native history. After shortening the
        // failure feedback, admit one strictly smaller request without dropping
        // the tool schema or the accepted problem contract to hit a byte ratio.
        if matches!(mode, RequestMode::VerificationRepair { .. })
            && context.profile.uses_solution()
            && !preserves_request_prefix
        {
            context_retry_ceiling.unwrap_or(input_bytes)
        } else {
            input_bytes
        }
    }
    fn limit(
        &self,
        context: &Context<'_>,
        p: &Projection<'_>,
        limit: RequestLimit,
    ) -> Adjustment<'a> {
        let native_write = self.window_cut().is_some()
            && self.native_boundary < context.history.len()
            && has_settled_native_write(&p.input, &context.history[self.native_boundary..], 0);
        Adjustment::Limit {
            limit,
            preserves_prefix: p.preserves_prefix,
            native_write,
        }
    }
    fn drop_optional_read(&self, p: &Projection<'_>) -> Option<Adjustment<'a>> {
        if self.offer_support_read && p.verification_edit.is_some() {
            return Some(Adjustment::RemoveRead);
        }
        self.mode
            .without_repair_inspection(self.evidence.repair_without_inspection.as_ref())
            .map(Adjustment::Switch)
    }
    fn cut(&self, context: &Context<'_>, reason: CheckpointReason) -> Option<Adjustment<'a>> {
        self.window_cut()?;
        next_checkpoint(context, self.through).map(|cut| Adjustment::Cut(cut, reason))
    }
    fn too_large(&self, context: &Context<'_>, p: &Projection<'_>, cap: usize) -> Adjustment<'a> {
        if let Some(change) = self.drop_optional_read(p) {
            return change;
        }
        if self.policy.limits.is_context_retry()
            && let Some(change) = self.cut(context, CheckpointReason::ProviderContextLimit)
        {
            return change;
        }
        self.limit(
            context,
            p,
            RequestLimit::Bytes {
                cap,
                preserves_prefix: p.preserves_prefix,
            },
        )
    }
    fn output_floors(&self, context: &Context<'_>, input: &ModelRequest<'_>) -> Floors {
        let Policy {
            adaptive,
            preferred_output,
            preserve_output,
            first_edit,
            ..
        } = self.policy;
        let RequestLimits {
            output_budget,
            truncated_output,
            ..
        } = self.policy.limits;
        let mode = self.mode;
        let uses_window_history = self.window_cut().is_some();
        let output_budget_for_mode = input.max_output_tokens;
        let focused_review_repair = self.focused_review_repair;
        let minimum_output = if adaptive {
            ModelWindow::minimum_reply_output(preferred_output, input.allow_tools)
        } else if preserve_output {
            output_budget_for_mode
        } else if uses_window_history {
            mode.minimum_output(output_budget, context, first_edit)
        } else if focused_review_repair {
            // This request offers a bounded edit with the current test and no inspection.
            output_budget_for_mode.clamp(1, 512)
        } else {
            mode.minimum_output(output_budget_for_mode, context, first_edit)
        };
        // Condensing the input does not shrink a pending solution action.
        let solution_floor = if context.solution_pending && input.allow_tools {
            output_budget.min(MIN_TOOL_OUTPUT)
        } else {
            0
        };
        // Keep the provider's truncation evidence when the request changes projection.
        let retry_floor = truncated_output
            .map_or(0, |previous| previous.saturating_add(1))
            .min(output_budget_for_mode);
        let minimum_output = minimum_output.max(solution_floor).max(retry_floor);
        let input_request_allows_tools = input.allow_tools;
        // Keep the existing prefix when this turn can still finish within the window.
        // Opening and generic turns can have a low task-budget floor, so give
        // window-limited tool calls and replies more space before they contract.
        let minimum_window_output = if uses_window_history {
            minimum_output.max(ModelWindow::minimum_reply_output(
                output_budget_for_mode,
                input_request_allows_tools,
            ))
        } else {
            minimum_output
        };

        Floors {
            minimum_output,
            minimum_window_output,
            output_budget_for_mode,
        }
    }

    fn estimate(
        &self,
        context: &Context<'_>,
        model: &impl ModelAdapter,
        bytes: &[u8],
        floors: &Floors,
    ) -> Option<InputTokenEstimate> {
        let RequestLimits {
            remaining_tokens,
            window,
            review_usage,
            ..
        } = self.policy.limits;
        let Floors {
            minimum_output,
            output_budget_for_mode,
            ..
        } = *floors;
        let adaptive = self.policy.adaptive;
        let mode = self.mode;
        let available_input = remaining_tokens.saturating_sub(minimum_output);
        let preferred_input = remaining_tokens.saturating_sub(output_budget_for_mode);
        let legacy_estimate = || {
            mode.estimate_input(
                context,
                model,
                bytes,
                available_input,
                preferred_input,
                review_usage,
            )
        };
        if window.is_some() || adaptive {
            Some(model.estimate_window_input(bytes))
        } else {
            legacy_estimate()
        }
    }
    fn calibrate(
        &self,
        context: &Context<'_>,
        model: &impl ModelAdapter,
        p: &Projection<'_>,
        bytes: &[u8],
        floors: &Floors,
        input: InputTokenEstimate,
    ) -> (InputTokenEstimate, Option<InputSample>) {
        let RequestLimits {
            calibration,
            remaining_tokens,
            window,
            ..
        } = self.policy.limits;
        let Floors {
            minimum_output,
            output_budget_for_mode,
            ..
        } = *floors;
        let preserves_request_prefix = self.policy.preserves_request_prefix;
        let mode = self.mode;
        let focused_review_repair = self.focused_review_repair;
        let first_action = p.first_action;
        let checking_support_read = self.offer_support_read && p.verification_edit.is_some();
        let cli_contract = matches!(mode, RequestMode::CliContract(_));
        let shape = model
            .supports_receipt_calibration()
            .then(|| mode.calibration_shape(context, preserves_request_prefix, calibration, bytes))
            .flatten();
        let projection = if focused_review_repair && context.profile == ProfileId::OpenAiResponsesV9
        {
            InputProjection::FocusedReview
        } else {
            mode.input_projection(context, first_action, input.method)
        };
        let follow_up = |input: u64| input.saturating_add(minimum_output).saturating_add(768);
        let desired_output =
            if checking_support_read && matches!(mode, RequestMode::ReviewRepair(_)) {
                output_budget_for_mode.max(follow_up(input.tokens))
            } else {
                output_budget_for_mode
            };
        // The window applies to this request only. An optional follow-up uses
        // the cumulative task budget, not this request's output space.
        let window_fits =
            window.is_none_or(|window| window.output_room(input) >= output_budget_for_mode);
        let standard_fits = |task_output| {
            window_fits && input.tokens.saturating_add(task_output) <= remaining_tokens
        };
        let calibrated =
            calibration.choose(shape, input, standard_fits(desired_output), projection);
        let input = if calibrated.tokens == input.tokens
            && let Some(projection) = mode.discovery_receipt_projection(context)
        {
            // Keep this estimate bounded by the same task's metered source-bearing requests.
            calibration.choose(
                shape.map(|sample| InputSample {
                    scoped_edit: false,
                    ..sample
                }),
                input,
                standard_fits(desired_output),
                projection,
            )
        } else if cli_contract && calibrated.tokens == input.tokens {
            calibration.choose(
                shape,
                input,
                standard_fits(output_budget_for_mode),
                InputProjection::ScopedRequest,
            )
        } else {
            calibrated
        };

        (
            self.metered_estimate(context, bytes, input, floors, desired_output),
            shape,
        )
    }
    fn metered_estimate(
        &self,
        context: &Context<'_>,
        bytes: &[u8],
        input: InputTokenEstimate,
        floors: &Floors,
        desired_output: u64,
    ) -> InputTokenEstimate {
        let RequestLimits {
            remaining_tokens,
            window,
            scoped_retry_input,
            opening_input,
            nearby_window_input,
            ..
        } = self.policy.limits;
        let Floors {
            minimum_output,
            minimum_window_output,
            ..
        } = *floors;
        let mode = self.mode;
        let uses_window_history = self.window_cut().is_some();
        let context_retry = self.policy.limits.is_context_retry();
        let input = scoped_retry_input
            .filter(|_| {
                matches!(mode, RequestMode::ReviewRepair(_))
                    && input.tokens.saturating_add(desired_output) > remaining_tokens
            })
            .and_then(|retry| retry.estimate(bytes))
            .filter(|estimate| estimate.tokens < input.tokens)
            .unwrap_or(input);
        let input = opening_input
            .filter(|_| {
                matches!(mode, RequestMode::Full { .. })
                    && context.is_opening_discovery()
                    && input.tokens.saturating_add(desired_output) > remaining_tokens
            })
            .and_then(|prior| prior.estimate_nearby_prompt(bytes))
            .filter(|estimate| estimate.tokens < input.tokens)
            .unwrap_or(input);
        nearby_window_input
            .zip(window)
            .filter(|(_, window)| {
                uses_window_history
                    && !context_retry
                    && window.output_room(input) < minimum_window_output
            })
            .and_then(|(prior, window)| {
                prior.estimate_nearby_prompt(bytes).filter(|estimate| {
                    estimate.tokens < input.tokens
                        && window.output_room(*estimate) >= minimum_window_output
                        && remaining_tokens.saturating_sub(estimate.tokens) >= minimum_output
                })
            })
            .unwrap_or(input)
    }
    fn check_fit(
        &self,
        context: &Context<'_>,
        p: &Projection<'_>,
        floors: &Floors,
        room: &Room,
        input: InputTokenEstimate,
    ) -> Result<(), Adjustment<'a>> {
        let RequestLimits {
            truncated_output,
            has_task_token_limit,
            ..
        } = self.policy.limits;
        let Floors {
            minimum_output,
            minimum_window_output,
            output_budget_for_mode,
        } = *floors;
        let Room {
            affordable_output,
            task_room,
            window_room,
            ..
        } = *room;
        // Prefer doubling a reservation that truncated, but let a smaller
        // increase through when no safe history boundary can free that much.
        let retry_target = truncated_output
            .unwrap_or_default()
            .saturating_mul(2)
            .min(output_budget_for_mode)
            .min(task_room);

        if let Some(reason) = output_checkpoint_reason(
            task_room,
            window_room,
            minimum_output,
            minimum_window_output.max(retry_target),
            has_task_token_limit,
        ) && let Some(change) = self.cut(context, reason)
        {
            return Err(change);
        }
        if affordable_output
            < input
                .tokens
                .saturating_add(minimum_output)
                .saturating_add(768)
            && let Some(change) = self.drop_optional_read(p)
        {
            return Err(change);
        }
        if let Some(change) =
            self.more_output(context, p.preserves_prefix, affordable_output, floors)
        {
            return Err(change);
        }
        if let Some(limit) = room.refusal(self.policy.limits, floors, input) {
            let reason = match limit {
                RequestLimit::ProviderContext { .. } => {
                    Some(CheckpointReason::ProviderContextLimit)
                }
                RequestLimit::InputTokens { .. } => Some(CheckpointReason::TaskTokenBudget),
                _ => None,
            };
            if let Some(change) = reason.and_then(|r| self.cut(context, r)) {
                return Err(change);
            }
            return Err(self.limit(context, p, limit));
        }
        if output_budget_for_mode > affordable_output {
            return Err(Adjustment::Output(affordable_output));
        }
        Ok(())
    }
    fn more_output(
        &self,
        context: &Context<'_>,
        preserves_prefix: bool,
        affordable_output: u64,
        floors: &Floors,
    ) -> Option<Adjustment<'a>> {
        let Policy {
            preserves_request_prefix,
            expand_first_edit,
            ..
        } = self.policy;
        let Floors {
            minimum_output,
            output_budget_for_mode,
            ..
        } = *floors;
        let mode = self.mode;
        let uses_window_history = self.window_cut().is_some();
        if !uses_window_history
            && output_budget_for_mode > affordable_output
            && let Some(smaller) = mode
                .for_more_output(context, preserves_prefix)
                .or_else(|| {
                    (!expand_first_edit || affordable_output < minimum_output)
                        .then(|| mode.tighten_source_view(context, preserves_request_prefix))
                        .flatten()
                })
                .or_else(|| {
                    if context.pending_file_missing() {
                        mode.compact_delivery(context, preserves_request_prefix)
                    } else {
                        None
                    }
                })
        {
            // Try metered calibration before removing source to make room for the answer.

            return Some(Adjustment::Switch(smaller));
        }
        None
    }

    fn reserve(
        &self,
        context: &Context<'_>,
        model: &impl ModelAdapter,
        p: &Projection<'_>,
        bytes: Vec<u8>,
        (floors, room): (&Floors, &Room),
        shape: Option<InputSample>,
    ) -> Accepted {
        let Policy {
            review_near_limit,
            adaptive,
            limits,
            ..
        } = self.policy;
        let RequestLimits {
            has_task_token_limit,
            remaining_requests,
            remaining_tokens,
            ..
        } = limits;
        let Floors {
            minimum_output,
            output_budget_for_mode,
            ..
        } = *floors;
        let input = &p.input;
        let bounded = room.bounded;
        let mode = self.mode;
        let uses_window_history = self.window_cut().is_some();
        let input_request_allows_tools = input.allow_tools;
        let has_large_native_write =
            || has_settled_native_write(input, context.history, LARGE_WRITE_ARGUMENT_BYTES);
        let reservation = TokenReservation {
            input: bounded,
            output_tokens: output_budget_for_mode,
        };
        let reused_catalog = if !review_near_limit
            && p.allowed_actions.is_some()
            && matches!(mode, RequestMode::ContractReview { compact: false, .. })
        {
            stable_review_catalog(model, context.tools, &bytes, reservation, limits)
        } else {
            None
        };
        let (bytes, reservation) = reused_catalog.unwrap_or((bytes, reservation));
        let next_turn_cost = reservation
            .total()
            .saturating_add(reservation.input.tokens)
            .saturating_add(minimum_output);
        let continuation_tokens = (uses_window_history
            && has_task_token_limit
            && remaining_requests > 1
            && (adaptive || context.solution_pending)
            && input_request_allows_tools
            && (adaptive || next_turn_cost <= remaining_tokens || has_large_native_write()))
        .then_some(next_turn_cost);

        Accepted {
            bytes,
            token_reservation: Some(reservation),
            calibration_sample: shape.filter(|_| mode.retains_calibration_sample(context)),
            continuation_tokens,
        }
    }
    fn finish(
        &self,
        context: &Context<'_>,
        p: Projection<'_>,
        accepted: Accepted,
    ) -> PreparedRequest {
        let mode = self.mode;
        let verified_resume = self.policy.limits.verified_resume;
        let visible_source = p.visible_source(mode);
        let Projection {
            input,
            first_action,
            verification_edit,
            allowed_actions,
            tool_recovery_batch,
            ..
        } = p;
        let Accepted {
            bytes,
            token_reservation,
            calibration_sample,
            continuation_tokens,
        } = accepted;
        let cli_edit_ready = self.catalog.cli_edit_ready;
        let through = self.through;
        let checkpoint_reason = self.checkpoint_reason;
        let uses_window_history = self.window_cut().is_some();
        let completion_only = verified_resume || mode.completion_only();
        let review_decision = !verified_resume
            && matches!(
                mode,
                RequestMode::ReviewDecision { .. } | RequestMode::RetainedReview(..)
            )
            && context.profile.uses_version_id();
        let repair_only = mode.repair_view().is_some();
        let repair_inspection = mode
            .repair_view()
            .is_some_and(RepairView::offers_sibling_inspection);
        let compact_delivery = matches!(mode, RequestMode::CompactDelivery { .. });
        let cli_contract = matches!(mode, RequestMode::CliContract(_));
        let compact_named_review = matches!(mode, RequestMode::CompactNamedReview(_));
        let omitted_read_exchanges = context.omitted_tool_exchanges
            + through.filter(|_| uses_window_history).unwrap_or_default();
        PreparedRequest {
            checkpoint_native_from: None,
            checkpoint: through
                .zip(checkpoint_reason)
                .filter(|_| uses_window_history),
            continuation_tokens,
            delivery_quote: None,
            bytes,
            completion_only,
            repair_only,
            repair_inspection,
            compact_delivery,
            cli_contract,
            cli_edit_ready: cli_contract && cli_edit_ready,
            cli_dependency: cli_contract.then(|| self.evidence.dependency()).flatten(),
            verification_edit,
            compact_named_review,
            review_decision,
            first_action,
            visible_source,
            presented_reads: input
                .presented_reads(self.policy.original_history, self.policy.original_omitted),
            omitted_read_exchanges,
            allowed_actions,

            token_reservation,
            calibration_sample,
            tool_recovery_batch,
        }
    }
}
