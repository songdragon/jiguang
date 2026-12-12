//! Active coding requests keep the runtime catalog and vary only the evidence window.

use super::*;
use crate::context::checkpoint::checkpoint_cut;

struct Projection {
    through: usize,
    native_from: usize,
    source_bytes: usize,
    reason: Option<CheckpointReason>,
}

impl Projection {
    fn next_cut(&self, context: &Context<'_>) -> Option<usize> {
        checkpoint_cut(context.history, self.through).or_else(|| {
            (self.through < context.history.len()
                && final_file_read_batch(context.history).is_some())
            .then_some(context.history.len())
        })
    }

    fn initial(limits: RequestLimits<'_>) -> Self {
        Self {
            through: limits.checkpoint_through.unwrap_or_default(),
            native_from: limits.native_history_start,
            source_bytes: CHECKPOINT_SOURCE_BYTES,
            reason: None,
        }
    }

    fn advance(
        &mut self,
        through: usize,
        history_len: usize,
        prefix_bound: bool,
        cause: CheckpointReason,
    ) {
        self.through = through;
        self.native_from = if prefix_bound {
            history_len
        } else {
            self.native_from.max(through)
        };
        self.reason.get_or_insert(cause);
    }

    fn compact(
        &mut self,
        context: &Context<'_>,
        limit: &RequestLimit,
        retry: bool,
        prefix_bound: bool,
    ) -> bool {
        let cause = limit.replay_checkpoint_reason(retry).or_else(|| {
            matches!(limit, RequestLimit::Bytes { .. }).then_some(CheckpointReason::ModelWindow)
        });
        let Some(reason) = cause else {
            return false;
        };
        let tail = context.history[self.through..].chunk_by(crate::context::same_batch);
        let first = tail.clone().next().map(|batch| self.through + batch.len());
        let cut = first
            .filter(|through| *through < context.history.len())
            .or_else(|| self.next_cut(context));
        if let Some(through) = cut {
            self.advance(through, context.history.len(), prefix_bound, reason);
            return true;
        }
        if self.native_from < context.history.len()
            && context.history[self.native_from..]
                .iter()
                .any(|entry| entry.may_change_workspace() && entry.intent.replay.is_some())
        {
            self.native_from = context.history.len();
            self.reason.get_or_insert(reason);
            return true;
        }
        if self.through > 0 && self.source_bytes > 0 {
            self.source_bytes = if self.source_bytes > TIGHT_CHECKPOINT_SOURCE_BYTES {
                TIGHT_CHECKPOINT_SOURCE_BYTES
            } else {
                0
            };
            return true;
        }
        false
    }
}

struct Admission {
    reservation: TokenReservation,
    output: u64,
}

type CandidateAdmission = Result<(Vec<u8>, Admission), RequestLimit>;

impl Admission {
    fn for_body(
        body: &[u8],
        input: InputTokenEstimate,
        quoted_input: InputTokenEstimate,
        min_output: u64,
        target: u64,
        limits: RequestLimits<'_>,
    ) -> Result<Self, RequestLimit> {
        if body.len() > limits.input_bytes {
            return Err(RequestLimit::Bytes {
                preserves_prefix: true,
                cap: limits.input_bytes,
            });
        }
        if let Some(rejected) = limits
            .rejected_input_tokens
            .filter(|rejected| input.tokens >= *rejected)
        {
            return Err(RequestLimit::ProviderContext { rejected });
        }
        let window_output = limits
            .window
            .map_or(u64::MAX, |window| window.output_room(input));
        if let Some(window) = limits.window.filter(|_| window_output < min_output) {
            return Err(RequestLimit::Window {
                window,
                estimated: input.tokens,
                minimum_output: min_output,
            });
        }
        let output = task_output_room(quoted_input, min_output, limits)?
            .min(window_output)
            .min(target);
        Ok(Self {
            reservation: TokenReservation {
                input: quoted_input,
                output_tokens: output,
            },
            output,
        })
    }
}

fn task_output_room(
    input: InputTokenEstimate,
    minimum: u64,
    limits: RequestLimits<'_>,
) -> Result<u64, RequestLimit> {
    let room = limits.remaining_tokens.saturating_sub(input.tokens);
    if let Some(directions) = limits.directional_room {
        if input.tokens > directions.input {
            return Err(RequestLimit::InputTokens {
                estimated: input.tokens,
                remaining: directions.input,
            });
        }
        if directions.output < minimum {
            return Err(RequestLimit::OutputTokens {
                remaining: directions.output,
                minimum,
            });
        }
        if room >= minimum {
            return Ok(room.min(directions.output));
        }
    }
    if room < minimum {
        return Err(RequestLimit::Tokens {
            estimated: input.tokens,
            minimum_output: minimum,
        });
    }
    Ok(room)
}

/// Project the smallest following model turns available to the current task.
/// Local verification does not spend model tokens. Future requests still pass
/// their ordinary budget and proxy admission using their actual encoded bodies.
#[derive(Clone, Copy)]
pub(super) struct DeliveryQuote {
    input: u64,
    output: u64,
    fits_model_window: bool,
}

impl DeliveryQuote {
    pub(super) fn input(self) -> u64 {
        self.input
    }

    pub(super) fn fits(
        self,
        current: TokenReservation,
        total: u64,
        input: u64,
        output: u64,
    ) -> bool {
        self.fits_model_window
            && self.input.saturating_add(current.input.tokens) <= input
            && self.output.saturating_add(current.output_tokens) <= output
            && self
                .input
                .saturating_add(self.output)
                .saturating_add(current.total())
                <= total
    }

    fn room_for_reply(self, current_input: u64, limits: RequestLimits<'_>) -> u64 {
        let remaining = limits
            .remaining_tokens
            .saturating_sub(current_input)
            .saturating_sub(self.input)
            .saturating_sub(self.output);
        limits.directional_room.map_or(remaining, |room| {
            remaining.min(room.output.saturating_sub(self.output))
        })
    }

    fn add_turn(
        &mut self,
        request: &mut crate::context::ModelRequest<'_>,
        model: &impl ModelAdapter,
        limits: RequestLimits<'_>,
    ) -> Option<()> {
        let body = prepare_with_memory(model, request, limits.memory, false).ok()?;
        let input = model.estimate_window_input(&body);
        let charged = limits
            .directional_room
            .map_or(input, |room| room.bound_input(input));
        self.input = self.input.saturating_add(charged.tokens);
        self.output = self.output.saturating_add(request.max_output_tokens);
        self.fits_model_window &= body.len() <= limits.input_bytes
            && limits
                .window
                .is_none_or(|window| window.output_room(input) >= request.max_output_tokens);
        Some(())
    }
}

fn delivery_quote(
    context: &Context<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
    recovery: Option<(&str, &[ToolExchange])>,
) -> Option<DeliveryQuote> {
    if !limits.has_task_token_limit
        || limits.remaining_requests <= 1
        || limits.verified_resume
        || context.remaining_tool_calls == 0
        || context.can_use_completion_only()
    {
        return None;
    }
    let mut quote = DeliveryQuote {
        input: 0,
        output: 0,
        fits_model_window: true,
    };
    if limits.remaining_requests >= 3 {
        let output = limits.output_budget.clamp(1, 4096);
        let mut edit = context.delivery_window_request(output, focused_source_room(limits), None);
        if let Some((_, batch)) = recovery {
            Context::append_tool_recovery(&mut edit, batch);
        }
        edit.items.push(PromptItem::Feedback(
            "Use the retained active source to make or repair the connected edit. Apply the registered local behavior check to the resulting snapshot.".into(),
        ));
        quote.add_turn(&mut edit, model, limits)?;
    }
    let output = limits.output_budget.clamp(1, 1024);
    let mut feedback = context.delivery_window_request(output, 0, None);
    // Use the normal tool schema here so pricing includes the diagnostic turn
    // where the model may need to repair or finish. No command is run to quote it.
    feedback.items.push(PromptItem::Feedback(
        "Inspect the current snapshot and its registered check receipts. If a behavior check failed, use its exact diagnostic; otherwise finish when the user obligations are satisfied.".into(),
    ));
    quote.add_turn(&mut feedback, model, limits)?;
    Some(quote)
}

pub(super) fn prepare(
    context: &Context<'_>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let recovery = limits.active_tool_rejection.and_then(|id| {
        let batch = context
            .history
            .chunk_by(crate::context::same_batch)
            .rfind(|batch| batch[0].intent.batch_id.as_deref() == Some(id))?;
        Some((id, batch))
    });
    let quote = delivery_quote(context, model, limits, recovery);
    let replay = prepare_window(
        context,
        scope,
        model,
        limits,
        quote,
        recovery,
        Projection::initial(limits),
    );
    match replay {
        Ok(before) => {
            if let Some(trial) = softer_candidate(context, scope, model, limits, &before, recovery)
            {
                return Ok(trial);
            }
            if delivery_at_risk(context, &before, limits) {
                let focused = prepare_focused(context, scope, model, limits, quote, recovery);
                if let Some(after) = focused
                    .ok()
                    .filter(|after| prefer_focused(&before, after, limits))
                {
                    return Ok(after);
                }
            }
            Ok(before)
        }
        Err(error) if error.0 == RunOutcome::BudgetExhausted || limits.is_context_retry() => {
            prepare_focused(context, scope, model, limits, quote, recovery)
        }
        settled => settled,
    }
}

fn softer_candidate(
    context: &Context<'_>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
    before: &PreparedRequest,
    recovery: Option<(&str, &[ToolExchange])>,
) -> Option<PreparedRequest> {
    let mut trial = Projection::initial(limits);
    // The soft trial leaves the most recent batch in the candidate.
    let through = checkpoint_cut(context.history, trial.through)?;
    let goal = limits.trial_goal(before, context.history.len())?;
    trial.advance(
        through,
        context.history.len(),
        model.preserves_request_prefix(),
        goal.reason(),
    );
    let request = prepare_window(
        context,
        scope,
        model,
        limits,
        before.delivery_quote,
        recovery,
        trial,
    )
    .ok()?;
    goal.accepts(before, &request).then_some(request)
}

fn delivery_at_risk(
    context: &Context<'_>,
    request: &PreparedRequest,
    limits: RequestLimits<'_>,
) -> bool {
    let Some(reservation) = request.token_reservation else {
        return false;
    };
    if context.history.is_empty() || limits.verified_resume || context.can_use_completion_only() {
        return false;
    }
    request.delivery_quote.is_some_and(|quote| {
        !quote.fits(
            reservation,
            limits.remaining_tokens,
            limits.directional_room.map_or(u64::MAX, |room| room.input),
            limits.directional_room.map_or(u64::MAX, |room| room.output),
        )
    })
}

fn prefer_focused(
    before: &PreparedRequest,
    after: &PreparedRequest,
    limits: RequestLimits<'_>,
) -> bool {
    let Some((old, new)) = before.token_reservation.zip(after.token_reservation) else {
        return false;
    };
    let saved = old.input.tokens.saturating_sub(new.input.tokens);
    if limits.is_context_retry() && saved > 0 {
        return true;
    }
    let input = limits.directional_room.map_or(u64::MAX, |room| room.input);
    let output = limits.directional_room.map_or(u64::MAX, |room| room.output);
    let recovers_delivery =
        after
            .delivery_quote
            .zip(before.delivery_quote)
            .is_some_and(|(new_quote, old_quote)| {
                new_quote.fits(new, limits.remaining_tokens, input, output)
                    && !old_quote.fits(old, limits.remaining_tokens, input, output)
            });
    (saved > 0 && recovers_delivery)
        || (saved >= (old.input.tokens / 3).max(4096) && new.output_tokens >= old.output_tokens)
}

const WINDOW_SOURCE_PAGE_BYTES: u64 = crate::context::checkpoint::WINDOW_TOOL_PREVIEW_BYTES as u64;

fn focused_source_room(limits: RequestLimits<'_>) -> usize {
    let input = limits
        .directional_room
        .map_or(limits.remaining_tokens, |room| room.input);
    // This is a byte budget for exact source excerpts. Admission still uses
    // the model's estimate for the entire encoded request.
    (input / 2).clamp(2048, 4 * WINDOW_SOURCE_PAGE_BYTES) as usize
}

fn prepare_focused(
    context: &Context<'_>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
    quote: Option<DeliveryQuote>,
    recovery: Option<(&str, &[ToolExchange])>,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let target = limits.output_budget.max(1);
    let mut output = target;
    let mut source_room = focused_source_room(limits);
    let mut recent = true;
    let native_tail = (!model.preserves_request_prefix())
        .then(|| context.recent_native_tail(scope, limits.native_history_start))
        .flatten();
    loop {
        let retained = native_tail.filter(|_| recent);
        let tail = recent.then_some((scope, retained.unwrap_or(context.history.len())));
        let mut request = context.delivery_window_request(output, source_room, tail);
        request.items.push(PromptItem::Feedback(
            "Deliver the smallest connected edit you can verify on the current workspace. Use the exact source and named checks. Read another range if it answers a concrete question that changes the patch.".into(),
        ));
        let tool_recovery_batch = add_recovery(&mut request, recovery);
        finish_verified_resume(&mut request, limits);
        let (body, admission) =
            match admit_request(model, &mut request, target, output, limits, false)? {
                Ok(fits) => fits,
                Err(_) if recent => {
                    recent = false;
                    continue;
                }
                Err(_) if source_room > 2048 => {
                    source_room = (source_room / 2).max(2048);
                    continue;
                }
                Err(limit) => return Err(limit.outcome(context, limits.remaining_tokens)),
            };
        if admission.output < output {
            output = admission.output;
            continue;
        }
        if let Some(quote) = quote {
            let room = quote.room_for_reply(admission.reservation.input.tokens, limits);
            if room >= minimum_output(target, &request, limits) && room < output {
                output = room;
                continue;
            }
        }
        let through = context.history.len();
        let checkpoint = delivery_checkpoint(context, limits, retained);
        let mut prepared = prepared(
            context,
            model,
            limits,
            &request,
            body,
            admission,
            quote,
            checkpoint,
            through,
            tool_recovery_batch,
        );
        prepared.checkpoint_native_from = checkpoint.and(retained);
        return Ok(prepared);
    }
}

fn delivery_checkpoint(
    context: &Context<'_>,
    limits: RequestLimits<'_>,
    retained: Option<usize>,
) -> Option<(usize, CheckpointReason)> {
    if limits.checkpoint_reason == Some(CheckpointReason::DeliveryFocus)
        || limits.native_history_start >= context.history.len()
        || context.recovery_start.is_some()
    {
        return None;
    }
    let last_batch = context
        .history
        .chunk_by(crate::context::same_batch)
        .next_back()?;
    let latest = context.history.len();
    let through = retained.unwrap_or_else(|| {
        if final_file_read_batch(context.history).is_some() {
            latest
        } else {
            latest - last_batch.len()
        }
    });
    let previous = limits.checkpoint_through.unwrap_or_default();
    (through > previous
        || through == previous && retained.unwrap_or(latest) > limits.native_history_start)
        .then_some((through, CheckpointReason::DeliveryFocus))
}

fn finish_verified_resume(
    request: &mut crate::context::ModelRequest<'_>,
    limits: RequestLimits<'_>,
) {
    if limits.verified_resume {
        request.allow_tools = false;
        request.items.push(PromptItem::Feedback(
            r#"Recovered the exact workspace with current passing checks. Close out that snapshot without running tools or editing. Review the retained evidence. Reply with only {"outcome":"finish","message":"..."} or {"outcome":"needs_input","message":"..."} for a concrete remaining gap."#.into(),
        ));
    }
}

fn add_recovery<'a>(
    request: &mut crate::context::ModelRequest<'a>,
    recovery: Option<(&str, &'a [ToolExchange])>,
) -> Option<String> {
    let (id, batch) = recovery?;
    Context::append_tool_recovery(request, batch);
    request.allow_tools.then_some(id.to_owned())
}

fn admit_request(
    model: &impl ModelAdapter,
    request: &mut crate::context::ModelRequest<'_>,
    target: u64,
    output: u64,
    limits: RequestLimits<'_>,
    include_catalog: bool,
) -> Result<CandidateAdmission, (RunOutcome, String)> {
    let body =
        prepare_with_memory(model, request, limits.memory, include_catalog).map_err(|error| {
            let outcome = if error.kind == ModelErrorKind::ReplayUnavailable {
                RunOutcome::Blocked
            } else {
                RunOutcome::Failed
            };
            (outcome, error.message)
        })?;
    let estimate = model.estimate_window_input(&body);
    let quoted = limits
        .directional_room
        .map_or(estimate, |room| room.bound_input(estimate));
    let minimum = minimum_output(target, request, limits);
    Ok(
        Admission::for_body(&body, estimate, quoted, minimum, output, limits)
            .map(|admission| (body, admission)),
    )
}

fn minimum_output(
    target: u64,
    request: &crate::context::ModelRequest<'_>,
    limits: RequestLimits<'_>,
) -> u64 {
    ModelWindow::minimum_reply_output(target, request.allow_tools).max(
        limits
            .truncated_output
            .map_or(0, |prior| prior.saturating_add(1).min(target)),
    )
}

fn prepare_window(
    context: &Context<'_>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
    delivery_quote: Option<DeliveryQuote>,
    recovery: Option<(&str, &[ToolExchange])>,
    mut projection: Projection,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let target = limits.output_budget.max(1);
    let mut output = target;
    let soft_trial = projection.reason.is_some();
    let mut focus_delivery = false;
    loop {
        let mut request = context.window_request(
            scope,
            output,
            projection.through,
            projection.native_from,
            projection.source_bytes,
        );
        finish_verified_resume(&mut request, limits);
        let tool_recovery_batch = add_recovery(&mut request, recovery);
        if focus_delivery {
            request.items.push(PromptItem::Feedback(
                "The remaining task budget is close to the cost of editing and checking. Use the current source and make the next connected edit or repair now. Read only the smallest missing range if it changes that decision. After a write, use the registered behavior check on that snapshot.".into(),
            ));
        }
        let (body, admission) = match admit_request(
            model,
            &mut request,
            target,
            output,
            limits,
            projection.reason.is_none(),
        )? {
            Ok(admission) => admission,
            Err(limit)
                if !soft_trial
                    && projection.compact(
                        context,
                        &limit,
                        limits.is_context_retry(),
                        model.preserves_request_prefix(),
                    ) =>
            {
                output = target;
                continue;
            }
            Err(limit) => return Err(limit.outcome(context, limits.remaining_tokens)),
        };
        if admission.output < output {
            output = admission.output;
            continue;
        }
        if let Some(quote) = delivery_quote {
            let total = limits.remaining_tokens;
            let (input, remaining_output) = limits
                .directional_room
                .map_or((u64::MAX, u64::MAX), |room| (room.input, room.output));
            if !quote.fits(admission.reservation, total, input, remaining_output) {
                let room = quote.room_for_reply(admission.reservation.input.tokens, limits);
                if room >= minimum_output(target, &request, limits) && room < output {
                    output = room;
                    continue;
                }
                if !focus_delivery && projection.next_cut(context).is_none() {
                    focus_delivery = true;
                    continue;
                }
            }
        }
        let checkpoint = projection.reason.map(|reason| (projection.through, reason));
        let mut request = prepared(
            context,
            model,
            limits,
            &request,
            body,
            admission,
            delivery_quote,
            checkpoint,
            projection.through,
            tool_recovery_batch,
        );
        request.checkpoint_native_from = checkpoint.map(|_| projection.native_from);
        return Ok(request);
    }
}

#[allow(clippy::too_many_arguments)]
fn prepared(
    context: &Context<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
    request: &crate::context::ModelRequest<'_>,
    body: Vec<u8>,
    admission: Admission,
    delivery_quote: Option<DeliveryQuote>,
    checkpoint: Option<(usize, CheckpointReason)>,
    through: usize,
    tool_recovery_batch: Option<String>,
) -> PreparedRequest {
    let sample = model
        .supports_receipt_calibration()
        .then(|| {
            RequestMode::Full {
                tighten_source_view: false,
            }
            .calibration_shape(
                context,
                model.preserves_request_prefix(),
                limits.calibration,
                &body,
            )
        })
        .flatten();
    PreparedRequest {
        checkpoint,
        checkpoint_native_from: None,
        continuation_tokens: None,
        delivery_quote,
        bytes: body,
        completion_only: limits.verified_resume,
        repair_only: false,
        repair_inspection: false,
        compact_delivery: false,
        cli_contract: false,
        cli_edit_ready: false,
        cli_dependency: None,
        verification_edit: None,
        compact_named_review: false,
        review_decision: false,
        first_action: None,
        visible_source: SourceCoverage::default(),
        presented_reads: request.presented_reads(context.history, context.omitted_tool_exchanges),
        omitted_read_exchanges: context.omitted_tool_exchanges + through,
        allowed_actions: Some(workflow::action_names(context.tools, request.allow_tools)),
        token_reservation: Some(admission.reservation),
        calibration_sample: sample,
        tool_recovery_batch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_quote_accounts_for_directions_as_well_as_total() {
        let quote = DeliveryQuote {
            input: 10_000,
            output: 4_000,
            fits_model_window: true,
        };
        let current = TokenReservation {
            input: InputTokenEstimate::new(20_000, crate::model::InputEstimateMethod::EncodedBytes),
            output_tokens: 2_000,
        };
        assert!(quote.fits(current, 36_000, 30_000, 6_000));
        assert!(!quote.fits(current, 100_000, 29_999, 6_000));
        assert!(!quote.fits(current, 100_000, 30_000, 5_999));
        assert!(!quote.fits(current, 35_999, 30_000, 6_000));
        assert!(
            !DeliveryQuote {
                fits_model_window: false,
                ..quote
            }
            .fits(current, 36_000, 30_000, 6_000)
        );
    }
}
