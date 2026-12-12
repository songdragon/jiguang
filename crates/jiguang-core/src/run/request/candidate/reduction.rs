use super::*;
impl<'a> Candidate<'a> {
    pub(super) fn adjust(
        &mut self,
        context: &mut Context<'_>,
        adjustment: Adjustment<'a>,
    ) -> Result<(), Stop> {
        match adjustment {
            Adjustment::Cut(index, reason) => {
                self.through = Some(index);
                self.checkpoint_reason.get_or_insert(reason);
                self.output_tokens = self.policy.preferred_output;
            }
            Adjustment::RemoveRead => self.offer_support_read = false,
            Adjustment::Switch(mode) => self.mode = mode,
            Adjustment::Output(tokens) => self.output_tokens = tokens,
            Adjustment::Stop(outcome) => return Err(outcome),
            Adjustment::Limit {
                limit,
                preserves_prefix,
                native_write,
            } => {
                self.reduce(context, limit, preserves_prefix, native_write)?;
                self.output_tokens = self.policy.preferred_output;
            }
        }
        Ok(())
    }
    fn reduce(
        &mut self,
        context: &mut Context<'_>,
        limit: RequestLimit,
        preserves_prefix: bool,
        native_write: bool,
    ) -> Result<(), Stop> {
        let mode = self.mode;
        let remaining_tokens = self.policy.limits.remaining_tokens;
        let preserves_request_prefix = self.policy.preserves_request_prefix;
        let repair = self.repair;
        if matches!(mode, RequestMode::ReviewRepair(_))
            && let Some(source) = self.narrow_review_source.take()
        {
            self.review_source = Some(source);
            self.focused_review_repair = true;
            self.offer_support_read = false;
            return Ok(());
        }
        if self.window_cut().is_some() {
            return self.reduce_window(context, limit, native_write);
        }
        let assertion_fallback = matches!(mode, RequestMode::Full { .. })
            && matches!(limit, RequestLimit::Tokens { .. });
        let repair_fallback = repair
            .filter(|view| assertion_fallback && view.awaiting_assertion_edit())
            .map(RequestMode::Repair);
        // Shrink the presentation first so the source view can still use the full history.
        self.mode = mode
            .tighten_source_view(context, preserves_request_prefix)
            .or_else(|| mode.compact_delivery(context, preserves_request_prefix))
            .or_else(|| {
                if matches!(mode, RequestMode::Full { .. }) {
                    self.verification_repair.take()
                } else {
                    self.full_after_verification.take()
                }
            })
            .or_else(|| mode.reduce(context, preserves_prefix))
            .or(repair_fallback)
            .ok_or_else(|| limit.outcome(context, remaining_tokens))?;

        Ok(())
    }
    fn reduce_window(
        &mut self,
        context: &Context<'_>,
        limit: RequestLimit,
        native_write: bool,
    ) -> Result<(), Stop> {
        let retry = self.policy.limits.is_context_retry();
        let through = self.through.unwrap_or_default();
        let reason = limit.replay_checkpoint_reason(retry);
        if self.through == self.policy.limits.checkpoint_through
            && native_write
            && let Some(reason) = reason
        {
            self.native_boundary = context.history.len();
            self.checkpoint_reason.get_or_insert(reason);
            return Ok(());
        }
        if through > 0 && self.checkpoint_source_bytes > 0 {
            self.checkpoint_source_bytes =
                if self.checkpoint_source_bytes > TIGHT_CHECKPOINT_SOURCE_BYTES {
                    TIGHT_CHECKPOINT_SOURCE_BYTES
                } else {
                    0
                };
            return Ok(());
        }
        if through < context.history.len()
            && let Some(reason) = reason
            && final_file_read_batch(context.history).is_some()
        {
            self.through = Some(context.history.len());
            self.checkpoint_reason.get_or_insert(reason);
            self.checkpoint_source_bytes = CHECKPOINT_SOURCE_BYTES;
            return Ok(());
        }
        Err(limit.outcome(context, self.policy.limits.remaining_tokens))
    }
}
