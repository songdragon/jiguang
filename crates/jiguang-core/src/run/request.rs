use crate::context::ModelRequest;
use std::cell::Cell;

use crate::{
    completion,
    context::{
        Context, HistoricalBaselineFailure, ObservedCheck, PreEditFailure, PresentedReads,
        PromptItem, RepeatedFailure, RequestPresentation, SourceCoverage, SourceView,
        VerificationActions,
        checkpoint::{
            CHECKPOINT_SOURCE_BYTES, CheckpointReason, TIGHT_CHECKPOINT_SOURCE_BYTES,
            final_file_read_batch,
        },
    },
    event::Ledger,
    model::{
        CachePrefixTrace, InputEstimateMethod, InputSample, InputTokenEstimate, ModelAdapter,
        ModelErrorKind, ReplayScope, TokenReservation,
    },
    model_policy::{ContextStrategy, ModelWindow},
    ports::{Effect, Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::AcceptanceCriterion,
    tool_specs::ToolSpec,
};

use super::{
    Run, RunOutcome,
    contract_review::{
        ContractReview, DIFF_PREVIEW_BYTES, MIN_DIFF_PREVIEW_BYTES, MIN_SOURCE_PREVIEW_BYTES,
        RegressionAssertion, RetainedReviewEvidence, ReviewRepair, ReviewUsage,
        SOURCE_PREVIEW_BYTES,
    },
    delivery::{DeliveryBudget, FirstAction},
    diagnostic_repair::{RepairView, compiler_site},
    early_checks,
    input_calibration::{InputCalibration, InputProjection},
    workflow,
};

mod adaptive;

pub(super) fn changed_paths(ledger: &Ledger) -> Vec<String> {
    if ledger
        .run
        .as_ref()
        .is_some_and(|run| run.profile == ProfileId::Adaptive)
    {
        return ledger
            .revision_history()
            .iter()
            .flat_map(|exchange| exchange.confirmed_file_edits())
            .filter(|change| change.before.as_deref() != Some(change.after.as_str()))
            .map(|change| change.path.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
    }
    let mut paths: Vec<_> = ledger
        .history
        .iter()
        .filter_map(|exchange| match &exchange.intent.effect {
            Effect::Files(changes) => Some(changes.iter().map(|change| change.path.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

pub(super) fn observed_checks<'a>(
    ledger: &'a Ledger,
    run: &Run,
    workspace: &Snapshot,
) -> Vec<ObservedCheck<'a>> {
    let tracked_baseline = run.profile == ProfileId::BaselineV1
        && (ledger.task.has_registered_command_footer()
            || ledger
                .task
                .acceptance_criteria
                .iter()
                .any(|check| check.after_write.is_some()));
    let full_history =
        run.profile == ProfileId::Adaptive || run.profile.shows_check_history() || tracked_baseline;
    let named_checks = ledger
        .task
        .acceptance_criteria
        .iter()
        .any(|check| check.cargo_test_name().is_some());
    if !full_history && !named_checks {
        return Vec::new();
    }
    let show_repeated_failures = run.profile.preserves_responses_task_history();
    let prior_edits = if show_repeated_failures || run.profile.uses_flash_recovery() {
        pre_edit_history(&ledger.history)
    } else {
        &[]
    };
    completion::assessments(&ledger.task, &ledger.history, workspace)
        .filter_map(|(criterion, assessment)| {
            if !full_history && criterion.cargo_test_name().is_none() {
                return None;
            }
            observed_check(criterion, assessment, ledger, run, workspace, prior_edits)
        })
        .collect()
}

fn observed_check<'a>(
    criterion: &'a AcceptanceCriterion,
    assessment: completion::Assessment<'a>,
    ledger: &'a Ledger,
    run: &Run,
    workspace: &Snapshot,
    prior_edits: &'a [ToolExchange],
) -> Option<ObservedCheck<'a>> {
    let exchange = assessment.latest_attempt?;
    let proof = exchange.result.verification_evidence.as_deref();
    let exit_code = proof.and_then(|evidence| evidence.exit_code);
    let gap = assessment.result.err();
    // Preserve the compact wire shape when a conventional exit code already explains the result.
    let detailed = run.profile == ProfileId::Adaptive
        || criterion.cargo_test_name().is_some()
        || (gap.is_some() && exit_code.unwrap_or_default() == 0);
    let matches_workspace = proof.is_some_and(|proof| evidence_matches_snapshot(proof, workspace));
    let matches_run_baseline =
        proof.is_some_and(|proof| evidence_matches_snapshot(proof, &run.baseline));
    let current_untrusted_log_tail = assessment.current_attempt.and_then(|attempt| {
        if detailed && gap.is_some() {
            return Some(log_tail(&attempt.result.output, 768));
        }
        compact_check_diagnostic(ledger, run, criterion, attempt, matches_workspace)
    });
    Some(ObservedCheck {
        criterion_id: &criterion.id,
        exit_code,
        matches_run_baseline,
        matches_workspace,
        acceptance_gap: if detailed { gap } else { None },
        execution_id: detailed.then_some(exchange.intent.execution_id.as_str()),
        cargo_test: proof.and_then(|evidence| evidence.cargo_test.as_ref()),
        no_tests_executed: proof.is_some_and(|evidence| evidence.no_tests_executed),
        current_untrusted_log_tail,
        failure_before_first_recorded_edit: first_failure(
            prior_edits,
            criterion,
            run.task_revision,
        ),
        repeated_failure: exit_code
            .filter(|code| *code != 0 && run.profile.preserves_responses_task_history())
            .and_then(|code| {
                repeated_failure(
                    &ledger.history,
                    criterion,
                    run.task_revision,
                    workspace,
                    code,
                )
            }),
    })
}

fn evidence_matches_snapshot(
    evidence: &crate::ports::VerificationEvidence,
    snapshot: &Snapshot,
) -> bool {
    &evidence.before == snapshot && evidence.after.as_ref() == Some(snapshot)
}

fn compact_check_diagnostic<'a>(
    ledger: &Ledger,
    run: &Run,
    check: &AcceptanceCriterion,
    exchange: &'a ToolExchange,
    matches_workspace: bool,
) -> Option<&'a str> {
    if !run.profile.uses_cli_contract()
        || check.id != "behavior"
        || !matches_workspace
        || exchange
            .failed_verification(check, run.task_revision)
            .is_none()
    {
        return None;
    }
    let output = &exchange.result.output;
    (run.profile == ProfileId::OpenAiResponsesV9
        || early_checks::cli_contract_search(&ledger.task, output).is_some())
    .then(|| {
        compiler_site::missing_pattern_diagnostic(output).unwrap_or_else(|| log_tail(output, 768))
    })
}

pub(super) fn historical_baseline_failures<'a>(
    ledger: &'a Ledger,
    run: &Run,
) -> Vec<HistoricalBaselineFailure<'a>> {
    if !(run.profile.preserves_responses_task_history()
        || run.profile.uses_flash_recovery()
        || run.profile.uses_solution())
    {
        return Vec::new();
    }
    ledger
        .task
        .acceptance_criteria
        .iter()
        .filter_map(|check| {
            let recorded = ledger.baseline_failures.get(&check.id)?;
            let result = &ledger.history.get(recorded.history_index)?.result;
            let proof = result.verification_evidence.as_deref()?;
            (proof.task_revision < run.task_revision
                && proof.argv == check.argv
                && recorded.criterion.kind == check.kind
                && recorded.criterion.after_write == check.after_write)
                .then_some(HistoricalBaselineFailure {
                    criterion_id: &check.id,
                    event_seq: recorded.event_seq,
                    task_revision: proof.task_revision,
                    baseline: &proof.before,
                    exit_code: proof.exit_code?,
                    untrusted_log_tail: log_tail(&result.output, 1536),
                    artifacts: &result.artifacts,
                })
        })
        .collect()
}

fn pre_edit_history(history: &[ToolExchange]) -> &[ToolExchange] {
    let end = history.iter().position(ToolExchange::may_change_workspace);
    &history[..end.unwrap_or(history.len())]
}

fn repeated_failure<'a>(
    history: &'a [ToolExchange],
    criterion: &AcceptanceCriterion,
    revision: u64,
    current: &Snapshot,
    exit_code: i32,
) -> Option<RepeatedFailure<'a>> {
    let mut failed = history.iter().rev()
        .take_while(|entry| !entry.may_change_workspace())
        .filter(|entry| entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify{criterion_id} if *criterion_id == criterion.id))
        .take_while(|entry| entry.failed_verification(criterion, revision)
            .is_some_and(|proof| proof.exit_code == Some(exit_code) && proof.before == *current));
    let latest = &failed.next()?.result.output;
    let attempts = 1 + failed.count();
    if attempts < 2 {
        return None;
    }
    Some(RepeatedFailure {
        attempts,
        latest_untrusted_log_tail: log_tail(latest, 640),
    })
}

fn log_tail(output: &str, limit: usize) -> &str {
    let mut start = output.len().saturating_sub(limit);
    while !output.is_char_boundary(start) {
        start += 1;
    }
    &output[start..]
}

fn first_failure<'a>(
    history: &'a [ToolExchange],
    criterion: &AcceptanceCriterion,
    task_revision: u64,
) -> Option<PreEditFailure<'a>> {
    history.iter().find_map(|entry| {
        let proof = entry.failed_verification(criterion, task_revision)?;
        Some(PreEditFailure {
            exit_code: proof.exit_code?,
            workspace_fingerprint: &proof.before.fingerprint,
        })
    })
}

pub(super) struct PreparedRequest {
    pub(super) checkpoint_native_from: Option<usize>,
    pub(super) checkpoint: Option<(usize, CheckpointReason)>,
    continuation_tokens: Option<u64>,
    delivery_quote: Option<adaptive::DeliveryQuote>,
    pub(super) bytes: Vec<u8>,
    pub(super) completion_only: bool,
    pub(super) repair_only: bool,
    pub(super) repair_inspection: bool,
    pub(super) compact_delivery: bool,
    pub(super) cli_contract: bool,
    pub(super) cli_edit_ready: bool,
    pub(super) cli_dependency: Option<CliDependencyEdit>,
    pub(super) verification_edit: Option<VerificationActions>,
    pub(super) compact_named_review: bool,
    pub(super) review_decision: bool,
    pub(super) first_action: Option<FirstAction>,
    pub(super) visible_source: SourceCoverage,
    pub(super) presented_reads: PresentedReads,
    pub(super) omitted_read_exchanges: usize,
    pub(super) allowed_actions: Option<Vec<&'static str>>,
    pub(super) token_reservation: Option<TokenReservation>,
    pub(super) calibration_sample: Option<InputSample>,
    pub(super) tool_recovery_batch: Option<String>,
}

pub(super) enum CliDependencyEdit {
    Implement(String),
    Wire(String),
}

#[derive(Clone, Copy)]
pub(super) struct RequestLimits<'a> {
    pub(super) memory: Option<&'a super::memory::MemoryPrompt>,
    pub(super) verified_resume: bool,
    pub(super) input_bytes: usize,
    pub(super) previous_prefix: &'a [String],
    pub(super) window: Option<crate::model_policy::ModelWindow>,
    pub(super) checkpoint_through: Option<usize>,
    pub(super) checkpoint_reason: Option<CheckpointReason>,
    pub(super) native_history_start: usize,
    pub(super) context_retry_ceiling: Option<usize>,
    pub(super) rejected_input_tokens: Option<u64>,
    pub(super) soft_compaction: Option<SoftCompaction<'a>>,
    pub(super) has_task_token_limit: bool,
    pub(super) remaining_tokens: u64,
    pub(super) directional_room: Option<super::DirectionalRoom>,
    pub(super) output_budget: u64,
    pub(super) truncated_output: Option<u64>,
    pub(super) calibration: &'a InputCalibration,
    pub(super) opening_input: Option<&'a super::input_calibration::MeteredWire>,
    pub(super) nearby_window_input: Option<&'a super::input_calibration::MeteredWire>,
    pub(super) scoped_retry_input: Option<&'a super::input_calibration::MeteredWire>,
    pub(super) review_usage: &'a ReviewUsage,
    pub(super) first_edit_reads: u8,
    pub(super) remaining_requests: u64,
    pub(super) active_tool_rejection: Option<&'a str>,
}

fn stable_review_catalog(
    model: &impl ModelAdapter,
    catalog: &[ToolSpec],
    original: &[u8],
    reservation: TokenReservation,
    limits: RequestLimits<'_>,
) -> Option<(Vec<u8>, TokenReservation)> {
    let window = limits.window?;
    if limits.is_context_retry() || limits.previous_prefix.len() < 2 {
        return None;
    }
    let body = model.with_stable_tool_catalog(original, catalog)?;
    if body.len() > limits.input_bytes {
        return None;
    }
    let input = model.estimate_window_input(&body);
    let input = if input.tokens >= reservation.input.tokens {
        input
    } else {
        reservation.input
    };
    let reservation = TokenReservation {
        input,
        ..reservation
    };
    if window.output_room(input) < reservation.output_tokens
        || reservation.total() > limits.remaining_tokens
        || limits.directional_room.is_some_and(|room| {
            room.bound_input(input).tokens > room.input || reservation.output_tokens > room.output
        })
    {
        return None;
    }
    let shared = |body| {
        CachePrefixTrace::shared_prefix(
            limits.previous_prefix,
            &model.cache_prefix_fingerprints(body),
        )
    };
    (shared(&body) > shared(original)).then_some((body, reservation))
}

enum RequestLimit {
    Bytes {
        preserves_prefix: bool,
        cap: usize,
    },
    Tokens {
        estimated: u64,
        minimum_output: u64,
    },
    Window {
        window: crate::model_policy::ModelWindow,
        estimated: u64,
        minimum_output: u64,
    },
    InputTokens {
        estimated: u64,
        remaining: u64,
    },
    OutputTokens {
        remaining: u64,
        minimum: u64,
    },
    ProviderContext {
        rejected: u64,
    },
}

impl RequestLimit {
    fn replay_checkpoint_reason(&self, provider_retry: bool) -> Option<CheckpointReason> {
        match self {
            Self::ProviderContext { .. } => Some(CheckpointReason::ProviderContextLimit),
            Self::Bytes { .. } if provider_retry => Some(CheckpointReason::ProviderContextLimit),
            Self::Window { .. } => Some(CheckpointReason::ModelWindow),
            Self::Tokens { .. } | Self::InputTokens { .. } => {
                Some(CheckpointReason::TaskTokenBudget)
            }
            Self::OutputTokens { .. } => None,
            Self::Bytes { .. } => None,
        }
    }

    fn outcome(self, context: &Context<'_>, remaining_tokens: u64) -> (RunOutcome, String) {
        match self {
            Self::Bytes {
                preserves_prefix,
                cap,
            } => {
                let message = if preserves_prefix {
                    "The signed request prefix and current context exceed this limit. Resume with a larger input budget or select another model configuration."
                } else if context.recovery_start.is_some() {
                    "The required recovery and task context exceed this limit. Resume with a larger input budget."
                } else {
                    "Required context exceeds this limit."
                };
                (
                    RunOutcome::Blocked,
                    format!("input_byte_limit ({cap} bytes): {message}"),
                )
            }
            Self::Window {
                window,
                estimated,
                minimum_output,
            } => (
                RunOutcome::Blocked,
                format!(
                    "model_context_window: {}. Required context is estimated at {estimated} input tokens and needs {minimum_output} output tokens.",
                    window.described_limit()
                ),
            ),
            Self::Tokens {
                estimated,
                minimum_output,
            } => (
                RunOutcome::BudgetExhausted,
                format!(
                    "Token budget has {remaining_tokens} remaining. Required context is estimated at {estimated} input tokens and needs {minimum_output} output tokens."
                ),
            ),
            Self::InputTokens {
                estimated,
                remaining,
            } => (
                RunOutcome::BudgetExhausted,
                format!(
                    "Cumulative task input token limit: {remaining} remaining, {estimated} estimated for required context."
                ),
            ),
            Self::OutputTokens { remaining, minimum } => (
                RunOutcome::BudgetExhausted,
                format!(
                    "Cumulative task output token limit: {remaining} remaining, {minimum} required."
                ),
            ),
            Self::ProviderContext { rejected } => (
                RunOutcome::Blocked,
                format!(
                    "context_limit: Required context could not be reduced below the rejected estimate of {rejected} input tokens."
                ),
            ),
        }
    }
}

#[derive(Clone, Copy)]
enum RequestMode<'a, 'r> {
    Full {
        tighten_source_view: bool,
    },
    CompactDelivery {
        example_limit: Option<usize>,
    },
    CliContract(&'a serde_json::Value),
    VerificationRepair {
        failures: &'a [serde_json::Value],
        edit_ready: bool,
    },
    Repair(&'a RepairView<'r>),
    CompactRepair(&'a RepairView<'r>),
    Completion,
    VerifiedCloseout,
    AssertionCloseout,
    ReviewCloseout(&'a ContractReview, &'a serde_json::Value),
    RetainedReview(&'a ContractReview, &'a RetainedReviewEvidence),
    ReviewDecision {
        review: &'a ContractReview,
        include_context: bool,
    },
    ReviewAssertion(&'a RegressionAssertion<'r>),
    ReviewRepair(&'a ReviewRepair<'r>),
    CompactNamedReview(&'a ContractReview),
    ContractReview {
        review: &'a ContractReview,
        diff_bytes: usize,
        observation_bytes: usize,
        compact: bool,
    },
}

impl<'a> RequestMode<'a, '_> {
    fn initial_contract_review(
        review: &'a ContractReview,
        near_limit: bool,
        decision_only: bool,
    ) -> Result<Self, (RunOutcome, String)> {
        if near_limit
            && review.unmodified_named_path.is_none()
            && review.has_complete_text_diff()
            && let Some(delta) = &review.verified_review_delta
            && delta["format_verified_unchanged"] == true
        {
            return Ok(Self::ReviewCloseout(review, delta));
        }
        if decision_only && review.unmodified_named_path.is_none() {
            if review.has_complete_text_diff() {
                return Ok(Self::ReviewDecision {
                    review,
                    include_context: true,
                });
            }
            let (diff, _) = review.diff_preview(usize::MAX);
            if !diff.trim().is_empty() {
                return Err((
                    RunOutcome::NeedsInput,
                    "The final review needs a complete text diff; the captured change report is incomplete."
                        .into(),
                ));
            }
        }
        Ok(Self::ContractReview {
            review,
            diff_bytes: if near_limit && review.unmodified_named_path.is_some() {
                2 * MIN_DIFF_PREVIEW_BYTES
            } else {
                DIFF_PREVIEW_BYTES
            },
            observation_bytes: SOURCE_PREVIEW_BYTES,
            compact: false,
        })
    }

    fn input_projection(
        self,
        context: &Context<'_>,
        first_action: Option<FirstAction>,
        method: InputEstimateMethod,
    ) -> InputProjection {
        if self.is_tool_description_review(context) {
            return InputProjection::ResponsesNamed;
        }
        if self.is_focused_responses_closeout(context) {
            return InputProjection::FocusedReview;
        }
        if self.is_responses_diff_review(context) {
            // Full review carries more source than a scoped edit.
            return InputProjection::ScopedReview;
        }
        if self.is_baseline_review_repair(context) {
            return InputProjection::BaselineDelivery;
        }
        if self.is_scoped_edit(context) {
            return InputProjection::ScopedEdit;
        }
        if let Self::VerificationRepair {
            failures,
            edit_ready: true,
        } = self
        {
            if context.located_runtime_failure(failures).is_some() {
                return InputProjection::LocatedRuntimeRepair;
            }
            if context.unwritten_implementation(failures).is_some() {
                return InputProjection::FocusedSourceRepair;
            }
        }
        if self.is_scoped_recheck()
            || self.is_responses_delivery(context)
            || matches!(self, Self::VerificationRepair { .. })
        {
            return InputProjection::ScopedRequest;
        }
        if self.is_compact_baseline_delivery(context) {
            return InputProjection::BaselineDelivery;
        }
        match context.profile {
            ProfileId::DeepSeekFlashMessagesV15
            | ProfileId::DeepSeekFlashMessagesV16
            | ProfileId::DeepSeekFlashMessagesV17
            | ProfileId::DeepSeekFlashMessagesV18
            | ProfileId::DeepSeekFlashMessagesV19
                if first_action.is_some() =>
            {
                InputProjection::CompactFlashFirstEdit
            }
            ProfileId::OpenAiResponsesV9
                if matches!(self, Self::Full { .. })
                    && matches!(method, InputEstimateMethod::EncodedBytes) =>
            {
                if context.can_project_prewrite() {
                    InputProjection::ResponsesSource
                } else {
                    InputProjection::Responses
                }
            }
            ProfileId::BaselineV1 if matches!(self, Self::Full { .. }) => {
                InputProjection::BaselineDiscovery
            }
            _ => InputProjection::Regular,
        }
    }

    fn minimum_output(self, preferred_output: u64, context: &Context<'_>, first_edit: bool) -> u64 {
        let floor = match self {
            Self::Full { .. } | Self::CompactDelivery { .. }
                if first_edit
                    || context.can_project_prewrite()
                    || context.needs_output_for_pending_write() =>
            {
                2048
            }
            Self::Full {
                tighten_source_view: true,
            } if context.opening_has_named_source() => 512,
            Self::Repair(view) | Self::CompactRepair(view) if view.rebuilds_fixture() => 2048,
            // A paired lint repair has both current sources and accepts only two scoped edits.
            Self::Repair(view) | Self::CompactRepair(view) if view.repairs_paired_signature() => {
                1024
            }
            Self::Repair(view) | Self::CompactRepair(view)
                if view.awaiting_registered_edit()
                    || view.repairs_observed_regression_helper()
                    || view.repairs_local_regression_method()
                    || view.repairs_unresolved_names() =>
            {
                768
            }
            Self::Repair(view) | Self::CompactRepair(view)
                if context.profile == ProfileId::DeepSeekFlashMessagesV19
                    && view.repairs_arity_mismatch() =>
            {
                512
            }
            Self::Repair(view) | Self::CompactRepair(view)
                if view.recheck_criterion().is_some() =>
            {
                1024
            }
            Self::CliContract(facts) if facts["wire_completed_dependency"] == true => 512,
            Self::CliContract(_) => 1536,
            Self::VerificationRepair {
                failures,
                edit_ready: true,
            } => context.verification_edit_output_floor(failures),
            Self::VerificationRepair { .. } => 768,
            Self::ReviewDecision { .. } | Self::RetainedReview(..) => 128,
            Self::CompactNamedReview(_) if self.is_tool_description_review(context) => 384,
            Self::ContractReview { .. }
            | Self::CompactNamedReview(_)
            | Self::ReviewAssertion(_)
            | Self::ReviewRepair(_) => 1024,
            mode if mode.completion_only() => 32,
            _ => 16,
        };
        preferred_output.clamp(1, floor)
    }

    fn completion_only(self) -> bool {
        matches!(
            self,
            Self::Completion
                | Self::VerifiedCloseout
                | Self::AssertionCloseout
                | Self::ReviewCloseout(..)
                | Self::ReviewDecision { .. }
                | Self::RetainedReview(..)
        )
    }

    fn for_more_output(self, context: &Context<'_>, preserves_prefix: bool) -> Option<Self> {
        match self {
            Self::Full { .. } if !preserves_prefix && context.can_use_completion_only() => {
                Some(Self::Completion)
            }
            Self::Completion if context.profile.uses_flash_recovery() => {
                Some(Self::VerifiedCloseout)
            }
            _ => None,
        }
    }

    fn tighten_source_view(self, context: &Context<'_>, preserves_prefix: bool) -> Option<Self> {
        (matches!(
            self,
            Self::Full {
                tighten_source_view: false
            }
        ) && !preserves_prefix
            && (context.profile.uses_source_view()
                || context.can_project_prewrite()
                || context.can_compact_opening_discovery()
                || context.needs_output_for_pending_write())
            && !context.can_use_completion_only()
            && !context.history.is_empty())
        .then_some(Self::Full {
            tighten_source_view: true,
        })
    }

    fn reduce(self, context: &mut Context<'_>, preserves_prefix: bool) -> Option<Self> {
        match self {
            Self::Full {
                tighten_source_view: true,
            } if !preserves_prefix && context.can_compact_opening_discovery() => None,
            Self::Full { .. } if !preserves_prefix && context.shorten() => Some(self),
            Self::Full { .. } if context.can_use_completion_only() => Some(Self::Completion),
            Self::Completion => Some(Self::VerifiedCloseout),
            Self::CompactDelivery { example_limit } if context.pending_file_missing() => {
                let limit = match example_limit {
                    None => 896,
                    Some(896) => 384,
                    Some(384) => 256,
                    Some(256) => 0,
                    Some(_) => return None,
                };
                Some(Self::CompactDelivery {
                    example_limit: Some(limit),
                })
            }
            Self::Repair(view)
                if view.awaiting_registered_edit()
                    || view.can_compact_regression_build()
                    || (context.profile == ProfileId::DeepSeekFlashMessagesV19
                        && view.repairs_arity_mismatch()) =>
            {
                Some(Self::CompactRepair(view))
            }
            Self::ContractReview {
                review,
                diff_bytes,
                observation_bytes,
                compact,
            } => {
                if context.profile.uses_version_id()
                    && context.unmodified_named_source(review).is_some()
                {
                    return Some(Self::CompactNamedReview(review));
                }
                if !compact && context.has_review_hunk(review) {
                    return Some(Self::ContractReview {
                        review,
                        diff_bytes,
                        observation_bytes,
                        compact: true,
                    });
                }
                self.reduce_review_evidence()
                    .or_else(|| {
                        review
                            .verified_review_delta
                            .as_ref()
                            .map(|delta| Self::ReviewCloseout(review, delta))
                    })
                    .or_else(|| {
                        (review.unmodified_named_path.is_none() && review.has_complete_text_diff())
                            .then_some(Self::ReviewDecision {
                                review,
                                include_context: true,
                            })
                    })
            }
            Self::ReviewCloseout(review, _)
                if review.unmodified_named_path.is_none() && review.has_complete_text_diff() =>
            {
                Some(Self::ReviewDecision {
                    review,
                    include_context: true,
                })
            }
            Self::ReviewDecision {
                review,
                include_context: true,
            } if review.can_review_all_changed_lines() => Some(Self::ReviewDecision {
                review,
                include_context: false,
            }),
            _ => None,
        }
    }

    fn reduce_review_evidence(self) -> Option<Self> {
        let Self::ContractReview {
            review,
            diff_bytes,
            observation_bytes,
            compact,
        } = self
        else {
            return None;
        };
        let bytes = review.diff_preview(diff_bytes).0.len();
        if bytes > MIN_DIFF_PREVIEW_BYTES {
            return Some(Self::ContractReview {
                review,
                diff_bytes: (bytes / 2).max(MIN_DIFF_PREVIEW_BYTES),
                observation_bytes,
                compact,
            });
        }
        (observation_bytes > MIN_SOURCE_PREVIEW_BYTES).then_some(Self::ContractReview {
            review,
            diff_bytes,
            observation_bytes: observation_bytes / 2,
            compact,
        })
    }

    fn compact_delivery(self, context: &Context<'_>, preserves_prefix: bool) -> Option<Self> {
        (matches!(self, Self::Full { .. })
            && !preserves_prefix
            && context.recovery_start.is_none()
            && context.remaining_tool_calls > context.task.acceptance_criteria.len() as u64
            && context
                .delivery
                .is_some_and(|plan| plan.pending_path().is_some())
            && context.needs_output_for_pending_write())
        .then_some(Self::CompactDelivery {
            example_limit: None,
        })
    }

    fn estimate_input(
        self,
        context: &Context<'_>,
        model: &impl ModelAdapter,
        bytes: &[u8],
        available_input: u64,
        preferred_input: u64,
        review_usage: &ReviewUsage,
    ) -> Option<InputTokenEstimate> {
        let standard = model.estimate_input_tokens(bytes)?;
        let retrying_full_review = context.retrying_truncated_output
            && matches!(
                self,
                Self::ReviewDecision {
                    include_context: true,
                    ..
                }
            )
            && standard.tokens > preferred_input;
        if (matches!(self, Self::ReviewCloseout(..)) || retrying_full_review)
            && model.supports_receipt_calibration()
            && let Some(estimate) = review_usage
                .estimate_closeout(bytes)
                .filter(|estimate| estimate.tokens < standard.tokens)
        {
            return Some(estimate);
        }
        if standard.tokens > available_input
            && matches!(
                self,
                Self::ContractReview { .. }
                    | Self::CompactNamedReview(_)
                    | Self::ReviewDecision { .. }
                    | Self::RetainedReview(..)
            )
            && model.supports_receipt_calibration()
            && let Some(estimate) = review_usage
                .estimate(bytes)
                .filter(|estimate| estimate.tokens < standard.tokens)
        {
            return Some(estimate);
        }
        if standard.tokens <= available_input {
            return Some(standard);
        }
        let focused = match self {
            Self::ReviewDecision {
                include_context: false,
                ..
            } if context.profile == ProfileId::DeepSeekFlashMessagesV19 => {
                model.estimate_compact_review_input(bytes)
            }
            Self::CompactRepair(view) if view.uses_compact_flash_evidence(context) => {
                model.estimate_compact_repair_input(bytes)
            }
            Self::VerificationRepair {
                edit_ready: true, ..
            } if context.has_focused_flash_fixture_repair() => {
                model.estimate_compact_repair_input(bytes)
            }
            Self::CliContract(facts) if facts["wire_completed_dependency"] == true => {
                model.estimate_compact_repair_input(bytes)
            }
            _ => None,
        };
        Some(
            focused
                .filter(|estimate| estimate.tokens < standard.tokens)
                .unwrap_or(standard),
        )
    }

    fn calibration_shape(
        self,
        context: &Context<'_>,
        preserves_prefix: bool,
        calibration: &InputCalibration,
        bytes: &[u8],
    ) -> Option<InputSample> {
        if context.recovery_start.is_some() || preserves_prefix {
            return None;
        }
        if self.is_tool_description_review(context) {
            return calibration.measure(bytes);
        }
        if self.is_baseline_review_repair(context) {
            return calibration.measure(bytes);
        }
        // A complete patch shares the local source and project policy with metered edits.
        // Use those receipts for this decision without recording it as another edit sample.
        if self.is_responses_diff_review(context)
            || self.is_focused_responses_closeout(context)
            || matches!(self, Self::ReviewRepair(_))
        {
            return calibration.measure_scoped_edit(bytes);
        }
        if matches!(
            self,
            Self::ReviewDecision {
                include_context: false,
                ..
            }
        ) {
            return calibration.measure(bytes);
        }
        if context.can_use_completion_only() {
            return None;
        }
        if self.is_scoped_edit(context) || self.records_regression_creation_receipt(context) {
            return calibration.measure_scoped_edit(bytes);
        }
        if matches!(self, Self::Full { .. } | Self::VerificationRepair { .. })
            || self.is_scoped_recheck()
            || self.is_responses_delivery(context)
            || self.is_compact_baseline_delivery(context)
        {
            return calibration.measure(bytes);
        }
        None
    }

    fn is_responses_diff_review(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::OpenAiResponsesV9
            && matches!(self, Self::ReviewDecision { .. } | Self::RetainedReview(..))
    }

    fn is_focused_responses_closeout(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::OpenAiResponsesV9
            && matches!(self, Self::ReviewCloseout(_, delta) if delta["prior_review_finding"].is_string())
    }

    fn is_tool_description_review(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::OpenAiResponsesV9
            && matches!(self, Self::CompactNamedReview(review) if context.has_named_tool_description(review))
    }

    fn is_scoped_edit(self, context: &Context<'_>) -> bool {
        use crate::profile::ProfileId;
        if matches!(
            self,
            Self::ReviewAssertion(_) | Self::ReviewRepair(_) | Self::CliContract(_)
        ) {
            return true;
        }
        let (Self::Repair(view) | Self::CompactRepair(view)) = self else {
            return false;
        };
        match context.profile {
            ProfileId::OpenAiResponsesV8 | ProfileId::OpenAiResponsesV9 => {
                view.awaiting_registered_edit()
            }
            ProfileId::DeepSeekFlashMessagesV19 => {
                view.awaiting_registered_edit() || view.awaiting_rechecked_edit()
            }
            _ => false,
        }
    }

    fn discovery_receipt_projection(self, context: &Context<'_>) -> Option<InputProjection> {
        if context.profile == ProfileId::OpenAiResponsesV9
            && matches!(self, Self::ReviewDecision { .. } | Self::ReviewRepair(_))
        {
            return Some(InputProjection::ResponsesSource);
        }
        let (Self::Repair(view) | Self::CompactRepair(view)) = self else {
            return None;
        };
        match context.profile {
            ProfileId::DeepSeekFlashMessagesV19 if view.awaiting_rechecked_edit() => {
                Some(InputProjection::FocusedSourceRepair)
            }
            ProfileId::OpenAiResponsesV9 if view.awaiting_registered_edit() => {
                Some(InputProjection::ResponsesSource)
            }
            _ => None,
        }
    }

    fn retains_calibration_sample(self, context: &Context<'_>) -> bool {
        matches!(self, Self::Full { .. })
            || (self.is_scoped_edit(context) && !self.is_baseline_review_repair(context))
            || self.records_regression_creation_receipt(context)
            // Verification discovery can retain ordinary receipts. A restricted edit
            // uses that cohort without training it with a different tool set.
            || (matches!(context.profile, ProfileId::BaselineV1 | ProfileId::OpenAiResponsesV9)
                && matches!(self, Self::VerificationRepair { edit_ready: false, .. }))
    }

    fn is_scoped_recheck(self) -> bool {
        matches!(self, Self::Repair(view) if view.recheck_criterion().is_some())
    }

    fn is_responses_delivery(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::OpenAiResponsesV9
            && matches!(self, Self::CompactDelivery { .. })
    }

    fn records_regression_creation_receipt(self, context: &Context<'_>) -> bool {
        // The focused creation carries the repository policy and source for the
        // registered test. Keep the metered input for review of the resulting diff.
        self.is_responses_delivery(context) && context.pending_file_missing()
    }

    fn is_compact_baseline_delivery(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::BaselineV1
            && matches!(
                self,
                Self::CompactDelivery {
                    example_limit: Some(_)
                }
            )
    }

    fn is_baseline_review_repair(self, context: &Context<'_>) -> bool {
        context.profile == ProfileId::BaselineV1 && matches!(self, Self::ReviewRepair(_))
    }
}

impl<'a, 'r> RequestMode<'a, 'r> {
    fn repair_view(self) -> Option<&'a RepairView<'r>> {
        match self {
            Self::Repair(view) | Self::CompactRepair(view) => Some(view),
            _ => None,
        }
    }

    fn without_repair_inspection(self, edit: Option<&'a RepairView<'r>>) -> Option<Self> {
        self.repair_view()?
            .offers_sibling_inspection()
            .then_some(())?;
        let edit = edit?;
        Some(match self {
            Self::CompactRepair(_) => Self::CompactRepair(edit),
            _ => Self::Repair(edit),
        })
    }
}

fn append_focused_context<'a>(focused: &mut ModelRequest<'a>, mut history: ModelRequest<'a>) {
    history
        .items
        .extend(focused.items.drain(..).filter_map(|item| match item {
            PromptItem::Instructions(text) | PromptItem::StableInstructions(text) => {
                Some(PromptItem::Feedback(text.into()))
            }
            PromptItem::AssistantReplay(_)
            | PromptItem::ToolCall(_)
            | PromptItem::ToolResult { .. } => None,
            item => Some(item),
        }));
    focused.items = history.items;
}

fn cli_source_coverage(facts: &serde_json::Value) -> SourceCoverage {
    let mut coverage = SourceCoverage::default();
    let sources = facts["current_behavior_and_cli_source"]["source"]
        .as_array()
        .into_iter()
        .flatten();
    for observation in sources.chain(std::iter::once(&facts["observed_project_guide"])) {
        if let Some(path) = observation["path"].as_str()
            && let Some(source) = observation["untrusted_source"]
                .as_str()
                .or_else(|| observation["observed_source"].as_str())
        {
            coverage.record(path, source);
        }
    }
    coverage
}

fn next_checkpoint(context: &Context<'_>, through: Option<usize>) -> Option<usize> {
    crate::context::checkpoint::checkpoint_cut(context.history, through?)
}

fn output_checkpoint_reason(
    task_room: u64,
    window_room: u64,
    minimum_task_output: u64,
    minimum_window_output: u64,
    has_task_token_limit: bool,
) -> Option<CheckpointReason> {
    let task_needs_checkpoint = has_task_token_limit && task_room < minimum_task_output;
    if window_room < minimum_window_output && (!task_needs_checkpoint || window_room <= task_room) {
        return Some(CheckpointReason::ModelWindow);
    }
    task_needs_checkpoint.then_some(CheckpointReason::TaskTokenBudget)
}

const MIN_TOOL_OUTPUT: u64 = 2_048;
const LARGE_WRITE_ARGUMENT_BYTES: usize = 32 * 1024;

fn has_settled_native_write(
    request: &crate::context::ModelRequest<'_>,
    history: &[ToolExchange],
    minimum_bytes: usize,
) -> bool {
    request.items.iter().any(|item| {
        let PromptItem::ToolCall(call) = item else {
            return false;
        };
        call.arguments.len() >= minimum_bytes
            && history.iter().any(|entry| {
                !entry.confirmed_file_edits().is_empty()
                    && entry
                        .intent
                        .replay
                        .as_ref()
                        .is_some_and(|replay| std::ptr::eq(&replay.call, *call))
            })
    })
}

#[derive(Clone, Copy)]
pub(super) struct SoftCompaction<'a> {
    pub(super) strategy: ContextStrategy,
    pub(super) last_attempt: &'a Cell<Option<usize>>,
}

enum TrialGoal {
    Continuation {
        remaining: u64,
        input_remaining: u64,
        output_remaining: u64,
    },
    Window {
        minimum_savings: u64,
    },
    ProviderRecovery,
}

impl TrialGoal {
    fn reason(&self) -> CheckpointReason {
        match self {
            Self::Continuation { .. } => CheckpointReason::TaskContinuationBudget,
            Self::Window { .. } => CheckpointReason::SoftModelWindow,
            Self::ProviderRecovery => CheckpointReason::ProviderContextLimit,
        }
    }

    fn accepts(&self, original: &PreparedRequest, candidate: &PreparedRequest) -> bool {
        let Some((before, after)) = original.token_reservation.zip(candidate.token_reservation)
        else {
            return false;
        };
        let savings = before.input.tokens.saturating_sub(after.input.tokens);
        match self {
            Self::Continuation {
                remaining,
                input_remaining,
                output_remaining,
            } => {
                savings > 0
                    && candidate.delivery_quote.map_or_else(
                        || {
                            after.input.tokens.saturating_mul(2) <= *input_remaining
                                && candidate
                                    .continuation_tokens
                                    .is_some_and(|needed| needed <= *remaining)
                        },
                        |quote| {
                            quote.fits(after, *remaining, *input_remaining, *output_remaining)
                                || (after.output_tokens >= before.output_tokens
                                    && original
                                        .delivery_quote
                                        .is_some_and(|current| quote.input() <= current.input()))
                        },
                    )
            }
            Self::Window { minimum_savings } => {
                savings >= *minimum_savings && after.output_tokens >= before.output_tokens
            }
            Self::ProviderRecovery => savings > 0 && after.output_tokens >= before.output_tokens,
        }
    }
}

impl RequestLimits<'_> {
    fn is_context_retry(self) -> bool {
        self.context_retry_ceiling.is_some() || self.rejected_input_tokens.is_some()
    }

    fn trial_goal(self, request: &PreparedRequest, history_len: usize) -> Option<TrialGoal> {
        if let Some(rejected) = self.rejected_input_tokens {
            let retry_target = rejected.saturating_mul(85) / 100;
            return (request.token_reservation?.input.tokens > retry_target)
                .then_some(TrialGoal::ProviderRecovery);
        }
        if request.checkpoint.is_some() || self.is_context_retry() {
            return None;
        }
        let input_remaining = self.directional_room.map_or(u64::MAX, |room| room.input);
        let output_remaining = self.directional_room.map_or(u64::MAX, |room| room.output);
        if let Some((quote, reservation)) = request.delivery_quote.zip(request.token_reservation)
            && !quote.fits(
                reservation,
                self.remaining_tokens,
                input_remaining,
                output_remaining,
            )
        {
            return Some(TrialGoal::Continuation {
                remaining: self.remaining_tokens,
                input_remaining,
                output_remaining,
            });
        }
        let insufficient_input = self
            .directional_room
            .zip(request.token_reservation)
            .is_some_and(|(room, reserved)| reserved.input.tokens.saturating_mul(2) > room.input);
        if request
            .continuation_tokens
            .is_some_and(|needed| needed > self.remaining_tokens)
            || (request.continuation_tokens.is_some() && insufficient_input)
        {
            return Some(TrialGoal::Continuation {
                remaining: self.remaining_tokens,
                input_remaining,
                output_remaining,
            });
        }
        let policy = self.soft_compaction?;
        let reservation = request.token_reservation?;
        let minimum_savings = policy.strategy.soft_compaction_savings(
            self.window?,
            reservation.input,
            reservation.output_tokens,
        )?;
        (policy.last_attempt.replace(Some(history_len)) != Some(history_len))
            .then_some(TrialGoal::Window { minimum_savings })
    }
}

fn prepare_with_memory(
    model: &impl ModelAdapter,
    request: &mut crate::context::ModelRequest<'_>,
    memory: Option<&super::memory::MemoryPrompt>,
    include_catalog: bool,
) -> Result<Vec<u8>, crate::model::ModelError> {
    let Some(projection) = memory.and_then(|memory| memory.projection(include_catalog)) else {
        return model.prepare(request);
    };
    request.items.push(PromptItem::TaskProjection(projection));
    let body = model.prepare(request);
    request.items.pop();
    body
}

pub(super) fn prepare_request(
    context: &mut Context<'_>,
    repair: Option<&RepairView<'_>>,
    review: Option<&ContractReview>,
    review_repair: Option<&ReviewRepair<'_>>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    if context.profile == ProfileId::Adaptive
        && repair.is_none()
        && review.is_none()
        && review_repair.is_none()
    {
        return adaptive::prepare(context, scope, model, limits);
    }
    let original = prepare_candidate(context, repair, review, review_repair, scope, model, limits)?;
    let existing_cut = original.checkpoint.map(|(through, _)| through);
    let cut = existing_cut.or(limits.checkpoint_through);
    let through = next_checkpoint(context, cut).or_else(|| {
        (context.profile == ProfileId::Adaptive
            && cut.unwrap_or_default() < context.history.len()
            && final_file_read_batch(context.history).is_some())
        .then_some(context.history.len())
    });
    let Some(through) = through else {
        return Ok(original);
    };
    let Some(goal) = limits.trial_goal(&original, context.history.len()) else {
        return Ok(original);
    };
    let trial_limits = RequestLimits {
        checkpoint_through: Some(through),
        native_history_start: context.history.len(),
        ..limits
    };
    let mut trial_context = context.clone();
    let Ok(mut trial) = prepare_candidate(
        &mut trial_context,
        repair,
        review,
        review_repair,
        scope,
        model,
        trial_limits,
    ) else {
        return Ok(original);
    };
    if !goal.accepts(&original, &trial) {
        return Ok(original);
    }
    trial.checkpoint = trial
        .checkpoint
        .map(|(through, _)| through)
        .or(trial_limits.checkpoint_through)
        .map(|through| (through, goal.reason()));
    *context = trial_context;
    Ok(trial)
}

fn prepare_candidate(
    context: &mut Context<'_>,
    repair: Option<&RepairView<'_>>,
    review: Option<&ContractReview>,
    review_repair: Option<&ReviewRepair<'_>>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let original_history = context.history;
    let original_omitted = context.omitted_tool_exchanges;
    let RequestLimits {
        memory: _,
        verified_resume,
        input_bytes,
        previous_prefix: _,
        window,
        checkpoint_through,
        checkpoint_reason: _,
        native_history_start,
        context_retry_ceiling,
        rejected_input_tokens,
        soft_compaction: _,
        has_task_token_limit,
        remaining_tokens,
        directional_room,
        output_budget,
        truncated_output,
        calibration,
        opening_input,
        nearby_window_input,
        scoped_retry_input,
        review_usage,
        first_edit_reads,
        remaining_requests,
        active_tool_rejection,
    } = limits;
    let context_retry = limits.is_context_retry();
    let recovery = active_tool_rejection.and_then(|id| {
        context
            .history
            .chunk_by(crate::context::same_batch)
            .rfind(|batch| batch[0].intent.batch_id.as_deref() == Some(id))
            .map(|batch| (id, batch))
    });
    let mut through = checkpoint_through;
    let mut native_boundary = native_history_start;
    let mut checkpoint_reason = None;
    let mut checkpoint_source_bytes = CHECKPOINT_SOURCE_BYTES;
    let adaptive = context.profile == ProfileId::Adaptive;
    let preserve_output = !model.request_policy().is_legacy();
    let preferred_output = if preserve_output {
        output_budget
    } else {
        output_budget.min(remaining_tokens)
    };
    let preserves_request_prefix = model.preserves_request_prefix();
    let repair_without_inspection = repair.and_then(RepairView::without_sibling_inspection);
    let repair = if remaining_requests <= 1 {
        repair_without_inspection.as_ref().or(repair)
    } else {
        repair
    };
    let first_edit = !adaptive && !preserves_request_prefix && context.can_focus_first_edit();
    let bounded_prepared_edit = context.profile == ProfileId::DeepSeekFlashMessagesV19
        && context.has_prepared_first_edit_source();
    let first_action = (first_edit
        && matches!(
            context.profile,
            crate::profile::ProfileId::DeepSeekFlashMessagesV13
                | crate::profile::ProfileId::DeepSeekFlashMessagesV14
                | crate::profile::ProfileId::DeepSeekFlashMessagesV15
                | crate::profile::ProfileId::DeepSeekFlashMessagesV16
                | crate::profile::ProfileId::DeepSeekFlashMessagesV17
                | crate::profile::ProfileId::DeepSeekFlashMessagesV18
                | crate::profile::ProfileId::DeepSeekFlashMessagesV19
        ))
    .then_some(match (context.profile, first_edit_reads) {
        (ProfileId::DeepSeekFlashMessagesV19, 2..) if bounded_prepared_edit => FirstAction::Edit,
        (
            profile @ (crate::profile::ProfileId::DeepSeekFlashMessagesV17
            | crate::profile::ProfileId::DeepSeekFlashMessagesV18
            | crate::profile::ProfileId::DeepSeekFlashMessagesV19),
            _,
        ) => {
            if context
                .delivery
                .is_some_and(DeliveryBudget::can_inspect_before_edit)
            {
                if matches!(
                    profile,
                    crate::profile::ProfileId::DeepSeekFlashMessagesV18
                        | crate::profile::ProfileId::DeepSeekFlashMessagesV19
                ) {
                    FirstAction::InspectVisible
                } else {
                    FirstAction::InspectUnseen
                }
            } else {
                FirstAction::Edit
            }
        }
        (crate::profile::ProfileId::DeepSeekFlashMessagesV16, 0..=1) => FirstAction::InspectNamed,
        (_, 0) => FirstAction::InspectOrEdit,
        _ => FirstAction::Edit,
    });
    let budgeted_discovery = matches!(
        context.profile,
        crate::profile::ProfileId::DeepSeekFlashMessagesV17
            | crate::profile::ProfileId::DeepSeekFlashMessagesV18
            | crate::profile::ProfileId::DeepSeekFlashMessagesV19
    );
    let scoped_delivery = matches!(
        context.profile,
        crate::profile::ProfileId::DeepSeekFlashMessagesV16
            | crate::profile::ProfileId::DeepSeekFlashMessagesV17
            | crate::profile::ProfileId::DeepSeekFlashMessagesV18
            | crate::profile::ProfileId::DeepSeekFlashMessagesV19
    )
    .then_some(context.delivery)
    .flatten();
    let action_tools = first_action.map(|action| action.tools(context.tools, scoped_delivery));
    let expand_first_edit = context.profile == ProfileId::DeepSeekFlashMessagesV19
        && (matches!(first_action, Some(FirstAction::InspectVisible))
            || (bounded_prepared_edit && matches!(first_action, Some(FirstAction::Edit))));
    // Evidence comes from the full history, independently of the replay messages we can afford.
    let (source_history, omitted) = context.source_history();
    let completion_source = || {
        (!preserves_request_prefix && scope.profile.uses_source_view())
            .then(|| SourceView::retained(source_history, omitted))
            .flatten()
    };
    let edit_presentation = |expanded_source| RequestPresentation::FirstEdit {
        source_history,
        omitted,
        low_budget: remaining_tokens
            < preferred_output.saturating_mul(if budgeted_discovery { 3 } else { 2 }),
        expanded_source,
        action: first_action.zip(action_tools.as_deref()),
    };
    let review_assertion = review
        .filter(|_| context.profile.uses_version_id())
        .and_then(|review| review.regression_assertion(context.task, context.history));
    let cli_contract = (!adaptive && !preserves_request_prefix)
        .then(|| context.cli_contract_evidence())
        .flatten();
    let cli_edit_ready = cli_contract
        .as_ref()
        .is_some_and(|facts| facts["ready_to_edit"] == true);
    let cli_dependency_path = cli_contract
        .as_ref()
        .and_then(|facts| facts["first_dependency_edit"].as_str());
    let wiring_path = cli_contract.as_ref().and_then(|facts| {
        (facts["wire_completed_dependency"] == true)
            .then(|| facts["dependency_method"]["path"].as_str())
            .flatten()
    });
    let cli_dependency = || {
        cli_dependency_path
            .map(|path| CliDependencyEdit::Implement(path.to_owned()))
            .or_else(|| wiring_path.map(|path| CliDependencyEdit::Wire(path.to_owned())))
    };
    let current_failures =
        if !adaptive && !preserves_request_prefix && context.recovery_start.is_none() {
            context.current_failures()
        } else {
            Vec::new()
        };
    let runtime_repair = context.located_runtime_failure(&current_failures);
    let verification_windows = context.verification_windows(&current_failures);
    // The solution workflow must be able to inspect counterevidence and replace
    // an invalid plan even when the diagnostic already identifies editable source.
    let verification_edit =
        !context.profile.uses_solution() && context.verification_edit_ready(&verification_windows);
    let mut verification_repair =
        (!current_failures.is_empty()).then_some(RequestMode::VerificationRepair {
            failures: &current_failures,
            edit_ready: verification_edit,
        });
    let mut full_after_verification = None;
    let review_near_limit = remaining_tokens < output_budget.saturating_mul(2);
    let retained_review = review.and_then(|review| review.retained_evidence(context.history));
    let focused_description = review.filter(|review| {
        !preserves_request_prefix
            && context.profile == ProfileId::DeepSeekFlashMessagesV19
            && context.has_named_tool_description(review)
    });
    let mut mode = match (review, repair) {
        _ if let Some(finding) = review_repair => RequestMode::ReviewRepair(finding),
        (Some(_), _) if let Some(finding) = &review_assertion => {
            RequestMode::ReviewAssertion(finding)
        }
        (Some(review), _) if let Some(evidence) = &retained_review => {
            RequestMode::RetainedReview(review, evidence)
        }
        (Some(_), _) if let Some(review) = focused_description => {
            RequestMode::CompactNamedReview(review)
        }
        (Some(review), _) => RequestMode::initial_contract_review(
            review,
            review_near_limit,
            remaining_requests == 1 || context.remaining_tool_calls == 0,
        )?,
        _ if runtime_repair.is_some()
            && let Some(projected) = verification_repair.take() =>
        {
            projected
        }
        (_, Some(view)) if view.is_assertion() && context.can_use_completion_only() => {
            RequestMode::AssertionCloseout
        }
        _ if let Some(evidence) = &cli_contract
            && evidence["wire_completed_dependency"] == true =>
        {
            RequestMode::CliContract(evidence)
        }
        (_, Some(view)) if !view.awaiting_assertion_edit() || view.awaiting_registered_edit() => {
            RequestMode::Repair(view)
        }
        _ if let Some(evidence) = &cli_contract => RequestMode::CliContract(evidence),
        _ if !adaptive && !preserves_request_prefix && context.regression_ready() => {
            RequestMode::CompactDelivery {
                example_limit: None,
            }
        }
        _ => {
            let full = RequestMode::Full {
                tighten_source_view: !adaptive
                    && ((first_edit && !expand_first_edit)
                        || (!preserves_request_prefix && context.repeats_opening_discovery())),
            };
            // A failed check may be the evidence for an accepted, still unwritten solution.
            // Admit the current edit's full source before trying the smaller repair projection.
            let checks_need_repair = !context.solution_edits_pending
                && !context.changed_paths.is_empty()
                && current_failures.len() == context.missing_criteria.len()
                && current_failures.len() < context.task.acceptance_criteria.len();
            if (checks_need_repair || verification_edit || (review_near_limit && !first_edit))
                && let Some(projected) = verification_repair.take()
            {
                // A larger discovery prompt is not useful when the next action is already an edit.
                full_after_verification = (!verification_edit).then_some(full);
                projected
            } else {
                full
            }
        }
    };
    let mut output_tokens = preferred_output;
    let review_has_edit_source =
        review_near_limit && review.is_some_and(|review| context.has_review_hunk(review));
    let review_path = review_repair
        .map(|repair| repair.path)
        .or_else(|| review_assertion.as_ref().map(|finding| finding.path));
    let review_tools = if let Some(path) = review_path {
        let mut edit = crate::tool_specs::versioned_edit_tool();
        edit.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        let mut tools = vec![edit];
        if review_repair.is_some() {
            tools.extend(
                context
                    .tools
                    .iter()
                    .filter(|tool| tool.name == "request_input")
                    .cloned(),
            );
        }
        tools
    } else if review.is_some() {
        context
            .tools
            .iter()
            .filter(|tool| {
                tool.name != "verify"
                    && (!review_has_edit_source
                        || tool.name != "read_file"
                        || review.is_some_and(|review| review.unmodified_named_path.is_some()))
                    && (!review_near_limit
                        || matches!(
                            tool.name,
                            "read_file"
                                | "edit_file"
                                | "apply_patch"
                                | "write_file"
                                | crate::tool_specs::CREATE_FILE_TOOL
                                | "request_input"
                        ))
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let compact_review_tools: Vec<_> = review
        .and_then(|review| review.unmodified_named_path.as_deref())
        .into_iter()
        .flat_map(|path| {
            review_tools.iter().filter_map(move |tool| {
                let mut tool = tool.clone();
                match tool.name {
                    "read_file" if focused_description.is_some() => return None,
                    "read_file" | "edit_file" => {
                        tool.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
                    }
                    "request_input" => {}
                    _ => return None,
                }
                Some(tool)
            })
        })
        .collect();
    let continuation_review_tools: Vec<_> = context
        .tools
        .iter()
        .filter(|tool| {
            matches!(
                tool.name,
                "read_file" | "edit_file" | "apply_patch" | "request_input"
            )
        })
        .cloned()
        .collect();
    let cli_tools: Vec<_> = if cli_contract.is_some() {
        let pending = context.pending_creation;
        let mut files = context.task.named_files();
        files.retain(|path| pending != Some(std::path::Path::new(path)));
        files.retain(|path| Some(path.as_str()) != wiring_path);
        if let Some(target) = cli_dependency_path {
            files.retain(|path| path == target);
        }
        let mut readable = files.iter().map(String::as_str).collect::<Vec<_>>();
        readable.extend(
            Context::instruction_docs(context.project_instructions)
                .into_iter()
                .filter(|path| pending != Some(std::path::Path::new(path))),
        );
        readable.sort_unstable();
        readable.dedup();
        let baseline_edit =
            (!context.profile.uses_version_id()).then(crate::tool_specs::versioned_edit_tool);
        context
            .tools
            .iter()
            .chain(baseline_edit.as_ref())
            .filter_map(|tool| {
                let mut scoped = tool.clone();
                match scoped.name {
                    "read_file" | "search" if cli_edit_ready => return None,
                    "request_input" if wiring_path.is_some() => return None,
                    "read_file" if !readable.is_empty() => {
                        scoped.parameters["properties"]["path"]["enum"] =
                            serde_json::json!(readable);
                    }
                    "edit_file" if !files.is_empty() => {
                        scoped.parameters["properties"]["path"]["enum"] = serde_json::json!(files);
                        if wiring_path.is_some() {
                            scoped.description = "Replace exact text at the given version.";
                            if let Some(fields) = scoped.parameters["properties"].as_object_mut() {
                                for field in fields.values_mut().filter_map(serde_json::Value::as_object_mut) {
                                    field.remove("description");
                                }
                            }
                        }
                    }
                    "search" if !files.is_empty() => {
                        scoped.description = "Locate a missing Rust declaration in one named file. Search for the exact prefix `fn NAME(`.";
                        scoped.parameters["properties"]["path"] = serde_json::json!({"type": "string", "enum": files});
                    }
                    "read_file" | "edit_file" | "request_input" => {}
                    _ => return None,
                }
                Some(scoped)
            })
            .collect()
    } else {
        Vec::new()
    };
    let compact_tools = context
        .delivery
        .and_then(|plan| plan.compact_tools(context.tools))
        .unwrap_or_default();
    let versioned_verification = verification_edit
        .then(|| context.versioned_verification_path(&current_failures, &verification_windows))
        .flatten();
    let mut verification_tools: Vec<_> = context
        .tools
        .iter()
        .filter(|tool| {
            !verification_edit || matches!(tool.name, "apply_patch" | "edit_file" | "request_input")
        })
        .filter(|tool| tool.name != "list_files")
        .filter(|tool| tool.name != "run_command" || !context.granted_commands.is_empty())
        .cloned()
        .collect();
    if let Some(path) = versioned_verification {
        let mut edit = crate::tool_specs::versioned_edit_tool();
        let resume_fixture = context.has_resume_fixture_window(&current_failures);
        if resume_fixture {
            edit.description =
                "Apply exact non-overlapping replacements at the displayed version_id.";
        }
        edit.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        verification_tools.retain(|tool| tool.name == "request_input" && !resume_fixture);
        verification_tools.push(edit);
    } else if let Some((_, path, _)) = runtime_repair {
        verification_tools.retain(|tool| matches!(tool.name, "read_file" | "request_input"));
        if let Some(read) = verification_tools
            .iter_mut()
            .find(|tool| tool.name == "read_file")
        {
            read.parameters["properties"]["path"]["enum"] = serde_json::json!([path]);
        }
    }
    let support_paths = if remaining_requests <= 1 || runtime_repair.is_some() {
        Vec::new()
    } else if let Some(repair) = review_repair {
        if repair.support_reads(context.history).next().is_some() {
            Vec::new()
        } else {
            repair.support_paths(context.task, context.history)
        }
    } else if verification_edit {
        context.verification_support_paths(&verification_windows)
    } else {
        Vec::new()
    };
    let support_read = context.verification_support_tool(&support_paths);
    let mut offer_support_read = support_read.is_some();
    let mut verification_tools_with_read = verification_tools.clone();
    let mut review_tools_with_read = review_tools.clone();
    if let Some(read) = support_read {
        if review_repair.is_some() {
            review_tools_with_read.push(read.clone());
        }
        verification_tools_with_read.push(read);
    }
    let review_support: Vec<_> = review_repair
        .into_iter()
        .flat_map(|repair| repair.support_reads(context.history).take(2))
        .filter_map(|(index, entry)| SourceView::from_read(index, entry))
        .collect();
    let mut review_source = review_repair
        .map(|repair| {
            repair
                .observation(context.history)
                .and_then(|(index, entry)| SourceView::from_read(index, entry))
                .ok_or((
                    RunOutcome::Blocked,
                    format!("Cannot read current regression source for {}.", repair.path),
                ))
        })
        .transpose()?;
    let mut narrow_review_source =
        review_source
            .as_ref()
            .zip(review_repair)
            .and_then(|(view, repair)| {
                view.named_rust_test(&repair.finding.message)
                    .or_else(|| view.single_rust_test())
            });
    let mut focused_review_repair = false;
    loop {
        let window_cut = through.filter(|_| {
            matches!(mode, RequestMode::Full { .. })
                || (preserve_output && !preserves_request_prefix)
        });
        let uses_window_history = window_cut.is_some();
        let window_request = |cut| {
            let native_from = if through == checkpoint_through {
                native_boundary
            } else {
                context.history.len()
            };
            context.window_request(
                scope,
                output_tokens,
                cut,
                native_from,
                checkpoint_source_bytes,
            )
        };
        let mut verification_edits = None;
        let mut input = match mode {
            RequestMode::Full { .. } if adaptive || uses_window_history => {
                window_request(through.unwrap_or_default())
            }
            RequestMode::Full {
                tighten_source_view: true,
            } if !first_edit
                && !preserves_request_prefix
                && context.can_compact_opening_discovery() =>
            {
                context.opening_discovery_request(output_tokens)
            }
            RequestMode::Full {
                tighten_source_view,
            } => {
                let presentation = match (first_edit, tighten_source_view) {
                    (true, tight) => edit_presentation(expand_first_edit && !tight),
                    (_, true) => RequestPresentation::Tight {
                        source_history,
                        omitted,
                    },
                    _ => RequestPresentation::Standard,
                };
                context.request(scope, output_tokens, preserves_request_prefix, presentation)
            }
            RequestMode::CompactDelivery { example_limit } => {
                context.compact_delivery_request(&compact_tools, output_tokens, example_limit)
            }
            RequestMode::CliContract(facts) => {
                context.cli_contract_request(facts, &cli_tools, output_tokens)
            }
            RequestMode::VerificationRepair {
                failures,
                edit_ready,
            } => {
                let request = context.verification_request(
                    failures,
                    output_tokens,
                    if offer_support_read {
                        &verification_tools_with_read
                    } else {
                        &verification_tools
                    },
                    &verification_windows,
                    edit_ready,
                );
                verification_edits = request.edits;
                request.projection
            }
            RequestMode::Repair(repair) => repair.request(context, output_tokens, false),
            RequestMode::CompactRepair(repair) => repair.request(context, output_tokens, true),
            RequestMode::Completion => {
                context.completion_request(output_tokens, completion_source())
            }
            RequestMode::VerifiedCloseout => {
                context.minimal_completion_request(output_tokens, completion_source())
            }
            RequestMode::ReviewCloseout(_, delta) => {
                context.review_closeout_request(delta, output_tokens)
            }
            RequestMode::RetainedReview(review, evidence) => {
                context.retained_review_request(review, evidence, output_tokens)
            }
            RequestMode::ReviewDecision {
                review,
                include_context: true,
            } => context.contract_review_request(
                review,
                usize::MAX,
                MIN_SOURCE_PREVIEW_BYTES,
                output_tokens,
                &[],
                true,
            ),
            RequestMode::ReviewDecision {
                review,
                include_context: false,
            } => {
                let evidence = review.complete_changed_lines().ok_or_else(|| {
                    (
                        RunOutcome::NeedsInput,
                        "The final review could not retain every changed file.".into(),
                    )
                })?;
                context.retained_review_request(review, &evidence, output_tokens)
            }
            RequestMode::AssertionCloseout => {
                super::diagnostic_repair::assertion::closeout(context, output_tokens)
            }
            RequestMode::ReviewAssertion(finding) => {
                context.regression_assertion_request(finding, output_tokens, &review_tools)
            }
            RequestMode::ReviewRepair(repair) if focused_review_repair => context
                .focused_review_repair_request(
                    repair.finding,
                    review_source.as_ref().expect("prepared review source"),
                    &review_tools,
                    output_tokens,
                ),
            RequestMode::ReviewRepair(repair) => context.review_repair_request(
                repair.finding,
                review_source.as_ref().expect("prepared review source"),
                &review_support,
                if offer_support_read {
                    &review_tools_with_read
                } else {
                    &review_tools
                },
                output_tokens,
            ),
            RequestMode::CompactNamedReview(review) => context
                .compact_named_review_request(review, output_tokens, &compact_review_tools)
                .unwrap_or_else(|| {
                    context.contract_review_request(
                        review,
                        MIN_DIFF_PREVIEW_BYTES,
                        MIN_SOURCE_PREVIEW_BYTES,
                        output_tokens,
                        &review_tools,
                        true,
                    )
                }),
            RequestMode::ContractReview {
                review,
                diff_bytes,
                observation_bytes,
                compact,
            } => context.contract_review_request(
                review,
                diff_bytes,
                observation_bytes,
                output_tokens,
                if compact {
                    &continuation_review_tools
                } else {
                    &review_tools
                },
                compact || review_near_limit,
            ),
        };
        if let Some(cut) = window_cut.filter(|_| !matches!(mode, RequestMode::Full { .. })) {
            // Preserve settled native tool batches while retaining the focused mode's
            // tool policy. Its trusted step instructions belong at the current turn.
            append_focused_context(&mut input, window_request(cut));
        }
        if verified_resume {
            // Keep definitions for native history. The wire choice and runtime
            // completion gate both prohibit new tools.
            input.tools = context.tools;
            input.allow_tools = false;
            input.items.push(PromptItem::Feedback(
                r#"Recovered the exact workspace with current passing checks. Close out that snapshot without running tools or editing. Review the retained evidence. Reply with only {"outcome":"finish","message":"..."} or {"outcome":"needs_input","message":"..."} for a concrete remaining gap."#.into(),
            ));
        }
        let tool_recovery_batch = recovery.and_then(|(id, batch)| {
            Context::append_tool_recovery(&mut input, batch);
            (input.allow_tools && !input.tools.is_empty()).then_some(id)
        });
        let allowed_actions = if adaptive {
            // The adaptive catalog is fixed by the runtime. A projected source
            // block or a provider tool_choice cannot confer an action.
            if matches!(mode, RequestMode::Full { .. }) {
                input.tools = context.tools;
            }
            Some(workflow::action_names(input.tools, input.allow_tools))
        } else if context.profile.uses_engineering_workflow() {
            context.retain_engineering_instructions(&mut input);
            if context.profile == ProfileId::BaselineV2
                && matches!(mode, RequestMode::Full { .. })
                && input.allow_tools
            {
                context.append_first_edit_focus(&mut input);
            }
            Some(workflow::assemble_tools(&mut input))
        } else {
            None
        };
        if preserve_output && !adaptive {
            input.max_output_tokens = preferred_output;
        }
        let output_budget_for_mode = input.max_output_tokens;
        let completion_only = verified_resume || mode.completion_only();
        let review_decision = !verified_resume
            && matches!(
                mode,
                RequestMode::ReviewDecision { .. } | RequestMode::RetainedReview(..)
            )
            && context.profile.uses_version_id();
        let verification_edit_ready = matches!(
            mode,
            RequestMode::VerificationRepair {
                edit_ready: true,
                ..
            } | RequestMode::ReviewRepair(_)
        );
        if let Some(projection) = limits.memory.and_then(|memory| memory.projection(true)) {
            input.items.push(PromptItem::TaskProjection(projection));
        }
        let source_view = input.items.iter().find_map(|item| match item {
            PromptItem::SourceView(view) | PromptItem::ExactEditSource { view, .. } => Some(view),
            _ => None,
        });
        let verification_edit = if verification_edit_ready {
            Some(VerificationActions {
                bind_file_versions: (versioned_verification.is_some()
                    && context.profile == ProfileId::BaselineV1)
                    || (matches!(mode, RequestMode::ReviewRepair(_))
                        && !context.profile.uses_version_id()),
                edits: if matches!(mode, RequestMode::ReviewRepair(_)) {
                    review_source.as_ref().map(SourceView::verification_edits)
                } else {
                    verification_edits
                }
                .ok_or_else(|| {
                    (
                        RunOutcome::Failed,
                        "The prepared edit has no source view.".to_owned(),
                    )
                })?,
                read_paths: if offer_support_read {
                    support_paths.clone()
                } else {
                    Vec::new()
                },
            })
        } else {
            None
        };
        let repair_only = mode.repair_view().is_some();
        let repair_inspection = mode
            .repair_view()
            .is_some_and(RepairView::offers_sibling_inspection);
        let compact_delivery = matches!(mode, RequestMode::CompactDelivery { .. });
        let cli_contract = matches!(mode, RequestMode::CliContract(_));
        let compact_named_review = matches!(mode, RequestMode::CompactNamedReview(_));
        let first_action = match mode {
            RequestMode::Full { .. } => first_action,
            _ => None,
        };
        let visible_source = || {
            if (matches!(first_action, Some(FirstAction::InspectVisible))
                || matches!(
                    mode,
                    RequestMode::VerificationRepair {
                        edit_ready: false,
                        ..
                    }
                ))
                && let Some(view) = source_view
            {
                return view.coverage();
            }
            if cli_contract
                && let Some(facts) = input.items.iter().find_map(|item| match item {
                    PromptItem::TaskProjection(facts) => Some(facts),
                    _ => None,
                })
            {
                return cli_source_coverage(facts);
            }
            SourceCoverage::default()
        };
        let presented_reads = || input.presented_reads(original_history, original_omitted);
        let omitted_read_exchanges = context.omitted_tool_exchanges
            + through.filter(|_| uses_window_history).unwrap_or_default();
        let preserves_prefix = preserves_request_prefix
            && input
                .items
                .iter()
                .any(|item| matches!(item, PromptItem::AssistantReplay(_)));
        let bytes = model.prepare(&input).map_err(|error| {
            let outcome = if error.kind == ModelErrorKind::ReplayUnavailable {
                RunOutcome::Blocked
            } else {
                RunOutcome::Failed
            };
            (outcome, error.message)
        })?;
        let checking_support_read = offer_support_read && verification_edit_ready;
        // Solution repair already omits native history. After shortening the
        // failure feedback, admit one strictly smaller request without dropping
        // the tool schema or the accepted problem contract to hit a byte ratio.
        let byte_limit = if matches!(mode, RequestMode::VerificationRepair { .. })
            && context.profile.uses_solution()
            && !preserves_request_prefix
        {
            context_retry_ceiling.unwrap_or(input_bytes)
        } else {
            input_bytes
        };
        let limit = if bytes.len() > byte_limit {
            if checking_support_read {
                offer_support_read = false;
                continue;
            }
            if let Some(edit) = mode.without_repair_inspection(repair_without_inspection.as_ref()) {
                mode = edit;
                continue;
            }
            if uses_window_history
                && context_retry
                && let Some(cut) = next_checkpoint(context, through)
            {
                through = Some(cut);
                checkpoint_reason.get_or_insert(CheckpointReason::ProviderContextLimit);
                output_tokens = preferred_output;
                continue;
            }
            RequestLimit::Bytes {
                preserves_prefix,
                cap: byte_limit,
            }
        } else {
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
            let has_large_native_write =
                || has_settled_native_write(&input, context.history, LARGE_WRITE_ARGUMENT_BYTES);
            let available_input = remaining_tokens.saturating_sub(minimum_output);
            let preferred_input = remaining_tokens.saturating_sub(output_budget_for_mode);
            let legacy_estimate = || {
                mode.estimate_input(
                    context,
                    model,
                    &bytes,
                    available_input,
                    preferred_input,
                    review_usage,
                )
            };
            let estimated = if window.is_some() || adaptive {
                Some(model.estimate_window_input(&bytes))
            } else {
                legacy_estimate()
            };
            let Some(input) = estimated else {
                if let Some(rejected) = rejected_input_tokens {
                    return Err(RequestLimit::ProviderContext { rejected }
                        .outcome(context, remaining_tokens));
                }
                return Ok(PreparedRequest {
                    checkpoint_native_from: None,
                    checkpoint: through
                        .zip(checkpoint_reason)
                        .filter(|_| uses_window_history),
                    continuation_tokens: None,
                    delivery_quote: None,
                    bytes,
                    completion_only,
                    repair_only,
                    repair_inspection,
                    compact_delivery,
                    cli_contract,
                    cli_edit_ready: cli_contract && cli_edit_ready,
                    cli_dependency: cli_contract.then(cli_dependency).flatten(),
                    verification_edit,
                    compact_named_review,
                    review_decision,
                    first_action,
                    visible_source: visible_source(),
                    presented_reads: presented_reads(),
                    omitted_read_exchanges,
                    allowed_actions,
                    token_reservation: None,
                    calibration_sample: None,
                    tool_recovery_batch: tool_recovery_batch.map(str::to_owned),
                });
            };
            let uncalibrated_input = input;
            let shape = model
                .supports_receipt_calibration()
                .then(|| {
                    mode.calibration_shape(context, preserves_request_prefix, calibration, &bytes)
                })
                .flatten();
            let projection =
                if focused_review_repair && context.profile == ProfileId::OpenAiResponsesV9 {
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
            let input = scoped_retry_input
                .filter(|_| {
                    matches!(mode, RequestMode::ReviewRepair(_))
                        && input.tokens.saturating_add(desired_output) > remaining_tokens
                })
                .and_then(|retry| retry.estimate(&bytes))
                .filter(|estimate| estimate.tokens < input.tokens)
                .unwrap_or(input);
            let input = opening_input
                .filter(|_| {
                    matches!(mode, RequestMode::Full { .. })
                        && context.is_opening_discovery()
                        && input.tokens.saturating_add(desired_output) > remaining_tokens
                })
                .and_then(|prior| prior.estimate_nearby_prompt(&bytes))
                .filter(|estimate| estimate.tokens < input.tokens)
                .unwrap_or(input);
            let input = nearby_window_input
                .zip(window)
                .filter(|(_, window)| {
                    uses_window_history
                        && !context_retry
                        && window.output_room(input) < minimum_window_output
                })
                .and_then(|(prior, window)| {
                    prior.estimate_nearby_prompt(&bytes).filter(|estimate| {
                        estimate.tokens < input.tokens
                            && window.output_room(*estimate) >= minimum_window_output
                            && remaining_tokens.saturating_sub(estimate.tokens) >= minimum_output
                    })
                })
                .unwrap_or(input);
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
            // Prefer doubling a reservation that truncated, but let a smaller
            // increase through when no safe history boundary can free that much.
            let retry_target = truncated_output
                .unwrap_or_default()
                .saturating_mul(2)
                .min(output_budget_for_mode)
                .min(task_room);
            if uses_window_history
                && let Some(reason) = output_checkpoint_reason(
                    task_room,
                    window_room,
                    minimum_output,
                    minimum_window_output.max(retry_target),
                    has_task_token_limit,
                )
                && let Some(cut) = next_checkpoint(context, through)
            {
                through = Some(cut);
                checkpoint_reason.get_or_insert(reason);
                output_tokens = preferred_output;
                continue;
            }
            // A read consumes this input and needs another input reservation plus an edit.
            if checking_support_read && affordable_output < follow_up(input.tokens) {
                offer_support_read = false;
                continue;
            }
            // An optional discovery turn must leave another input reservation and
            // enough output to edit. The target file and version are already observed.
            if affordable_output < follow_up(input.tokens)
                && let Some(edit) =
                    mode.without_repair_inspection(repair_without_inspection.as_ref())
            {
                mode = edit;
                continue;
            }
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
                mode = smaller;
                continue;
            }
            let rejected = rejected_input_tokens.filter(|rejected| input.tokens >= *rejected);
            if uses_window_history
                && rejected.is_some()
                && let Some(cut) = next_checkpoint(context, through)
            {
                through = Some(cut);
                checkpoint_reason.get_or_insert(CheckpointReason::ProviderContextLimit);
                output_tokens = preferred_output;
                continue;
            }
            if rejected.is_none()
                && input_fits
                && affordable_output >= minimum_output
                && window_room >= minimum_window_output
            {
                if output_budget_for_mode > affordable_output {
                    output_tokens = affordable_output;
                    continue;
                }
                let reservation = TokenReservation {
                    input: bounded,
                    output_tokens: output_budget_for_mode,
                };
                let reused_catalog = if !review_near_limit
                    && allowed_actions.is_some()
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
                    && (adaptive
                        || next_turn_cost <= remaining_tokens
                        || has_large_native_write()))
                .then_some(next_turn_cost);
                return Ok(PreparedRequest {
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
                    cli_dependency: cli_contract.then(cli_dependency).flatten(),
                    verification_edit,
                    compact_named_review,
                    review_decision,
                    first_action,
                    visible_source: visible_source(),
                    presented_reads: presented_reads(),
                    omitted_read_exchanges,
                    allowed_actions,
                    token_reservation: Some(reservation),
                    calibration_sample: shape.filter(|_| mode.retains_calibration_sample(context)),
                    tool_recovery_batch: tool_recovery_batch.map(str::to_owned),
                });
            }
            if let Some(rejected) = rejected {
                RequestLimit::ProviderContext { rejected }
            } else if let Some(window) = window.filter(|_| window_room < minimum_window_output) {
                RequestLimit::Window {
                    window,
                    estimated: input.tokens,
                    minimum_output: minimum_window_output,
                }
            } else if !input_fits {
                if uses_window_history && let Some(cut) = next_checkpoint(context, through) {
                    through = Some(cut);
                    checkpoint_reason.get_or_insert(CheckpointReason::TaskTokenBudget);
                    output_tokens = preferred_output;
                    continue;
                }
                RequestLimit::InputTokens {
                    estimated: bounded.tokens,
                    remaining: directional_room.map_or(u64::MAX, |room| room.input),
                }
            } else if output_room < minimum_output {
                RequestLimit::OutputTokens {
                    remaining: output_room,
                    minimum: minimum_output,
                }
            } else {
                RequestLimit::Tokens {
                    estimated: bounded.tokens,
                    minimum_output,
                }
            }
        };
        if matches!(mode, RequestMode::ReviewRepair(_))
            && let Some(focused) = narrow_review_source.take()
        {
            review_source = Some(focused);
            focused_review_repair = true;
            offer_support_read = false;
            output_tokens = preferred_output;
            continue;
        }
        if uses_window_history {
            // A lone settled write batch has no earlier batch boundary to cut.
            // Keep its receipts and the remaining context, without replaying the edit text.
            if through == checkpoint_through
                && native_boundary < context.history.len()
                && let Some(reason) = limit.replay_checkpoint_reason(context_retry)
                && has_settled_native_write(&input, &context.history[native_boundary..], 0)
            {
                native_boundary = context.history.len();
                checkpoint_reason.get_or_insert(reason);
                output_tokens = preferred_output;
                continue;
            }
            if through.unwrap_or_default() > 0 && checkpoint_source_bytes > 0 {
                // The archive is optional. Keep the latest batch, file locators and
                // check evidence, and judge each smaller source view after encoding.
                checkpoint_source_bytes = if checkpoint_source_bytes > TIGHT_CHECKPOINT_SOURCE_BYTES
                {
                    TIGHT_CHECKPOINT_SOURCE_BYTES
                } else {
                    0
                };
                output_tokens = preferred_output;
                continue;
            }
            if through.unwrap_or_default() < context.history.len()
                && let Some(reason) = limit.replay_checkpoint_reason(context_retry)
                && final_file_read_batch(context.history).is_some()
            {
                through = Some(context.history.len());
                checkpoint_reason.get_or_insert(reason);
                checkpoint_source_bytes = CHECKPOINT_SOURCE_BYTES;
                output_tokens = preferred_output;
                continue;
            }
            return Err(limit.outcome(context, remaining_tokens));
        }
        let assertion_fallback = matches!(mode, RequestMode::Full { .. })
            && matches!(limit, RequestLimit::Tokens { .. });
        let repair_fallback = repair
            .filter(|view| assertion_fallback && view.awaiting_assertion_edit())
            .map(RequestMode::Repair);
        // Shrink the presentation first so the source view can still use the full history.
        mode = mode
            .tighten_source_view(context, preserves_request_prefix)
            .or_else(|| mode.compact_delivery(context, preserves_request_prefix))
            .or_else(|| {
                if matches!(mode, RequestMode::Full { .. }) {
                    verification_repair.take()
                } else {
                    full_after_verification.take()
                }
            })
            .or_else(|| mode.reduce(context, preserves_prefix))
            .or(repair_fallback)
            .ok_or_else(|| limit.outcome(context, remaining_tokens))?;
        output_tokens = preferred_output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::ModelRequest,
        event::{Envelope, Event},
        model::{InputEstimateMethod, ModelBinding, ModelError, ModelReply},
        ports::{FileChange, FileReadDigest, ToolIntent, ToolResult, VerificationEvidence},
        profile::ProfileId,
        run::Budget,
        task::Task,
    };

    fn verification(
        criterion: &AcceptanceCriterion,
        snapshot: &Snapshot,
        code: i32,
    ) -> ToolExchange {
        let mut result = ToolResult::new(
            if code == 0 {
                ToolStatus::Ok
            } else {
                ToolStatus::Error
            },
            "fixture check",
        );
        result.verification_evidence = Some(Box::new(VerificationEvidence {
            task_revision: 1,
            criterion_id: criterion.id.clone(),
            argv: criterion.argv.clone(),
            exit_code: Some(code),
            before: snapshot.clone(),
            after: Some(snapshot.clone()),
            no_tests_executed: false,
            cargo_test: None,
            isolated_input: None,
            legacy: false,
        }));
        ToolExchange {
            intent: ToolIntent {
                execution_id: format!("check-{code}"),
                batch_id: None,
                call: ToolCall::Verify {
                    criterion_id: criterion.id.clone(),
                },
                effect: Effect::Command,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn repeated_failure_survives_different_logs_at_the_same_snapshot() {
        let check = AcceptanceCriterion {
            id: "quality".into(),
            requirement: "Pass quality checks".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let current = Snapshot {
            fingerprint: "current".into(),
            head: None,
        };
        let first = verification(&check, &current, 1);
        let mut latest = first.clone();
        latest.result.output = format!("{}\nfailed test", "时序".repeat(400));
        let history = [first.clone(), latest.clone()];
        let observed = repeated_failure(&history, &check, 1, &current, 1).unwrap();
        assert_eq!(observed.attempts, 2);
        assert!(observed.latest_untrusted_log_tail.ends_with("failed test"));
        assert!(observed.latest_untrusted_log_tail.len() <= 640);

        let other_snapshot = Snapshot {
            fingerprint: "different".into(),
            head: None,
        };
        assert!(repeated_failure(&history, &check, 1, &other_snapshot, 1).is_none());
        assert!(repeated_failure(&history, &check, 2, &current, 1).is_none());
        let other_check = AcceptanceCriterion {
            argv: vec!["different".into()],
            ..check.clone()
        };
        assert!(repeated_failure(&history, &other_check, 1, &current, 1).is_none());
        let passed = verification(&check, &current, 0);
        assert!(
            repeated_failure(
                &[first.clone(), passed, latest.clone()],
                &check,
                1,
                &current,
                1
            )
            .is_none()
        );
        let mut uncertain = latest.clone();
        uncertain.result.status = ToolStatus::Uncertain;
        assert!(
            repeated_failure(
                &[first.clone(), uncertain, latest.clone()],
                &check,
                1,
                &current,
                1
            )
            .is_none()
        );
        latest.result.verification_evidence.as_mut().unwrap().legacy = true;
        assert!(repeated_failure(&[first, latest], &check, 1, &current, 1).is_none());
    }

    #[test]
    fn responses_delivery_profiles_project_repeated_failure_without_replacing_check_evidence() {
        let check = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Pass behavior check".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let snapshot = Snapshot {
            fingerprint: "current".into(),
            head: None,
        };
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Fix the code".into(),
            constraints: vec![],
            acceptance_criteria: vec![check.clone()],
            allowed_commands: vec![],
        };
        let mut ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        ledger.history = vec![
            verification(&check, &snapshot, 1),
            verification(&check, &snapshot, 1),
        ];
        let mut run = Run {
            id: "resumed".into(),
            resumed_from: Some("prior".into()),
            task_revision: 1,
            baseline: snapshot.clone(),
            baseline_diff: None,
            model: ModelBinding::Fake {
                script: "fixture".into(),
            },
            profile: ProfileId::OpenAiResponsesV2,
            client: None,
            budget: Budget::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        let gpt = serde_json::to_value(&observed_checks(&ledger, &run, &snapshot)[0]).unwrap();
        run.profile = ProfileId::OpenAiResponsesV3;
        assert_eq!(
            serde_json::to_value(&observed_checks(&ledger, &run, &snapshot)[0]).unwrap(),
            gpt
        );
        run.profile = ProfileId::DeepSeekFlashMessagesV7;
        let flash = serde_json::to_value(&observed_checks(&ledger, &run, &snapshot)[0]).unwrap();
        assert_eq!(gpt["repeated_failure"]["attempts"], 2);
        assert!(flash.get("repeated_failure").is_none());
        assert_eq!(
            gpt["failure_before_first_recorded_edit"],
            flash["failure_before_first_recorded_edit"]
        );
        assert_eq!(gpt["matches_workspace"], true);
        assert_eq!(flash["matches_workspace"], true);
        run.profile = ProfileId::OpenAiResponsesV9;
        let failure = observed_checks(&ledger, &run, &snapshot);
        assert_eq!(failure[0].current_untrusted_log_tail, Some("fixture check"));
        let different = Snapshot {
            fingerprint: "different".into(),
            head: None,
        };
        let stale = observed_checks(&ledger, &run, &different);
        assert_eq!(stale[0].current_untrusted_log_tail, None);
        ledger.history.push(verification(&check, &snapshot, 0));
        let passing = observed_checks(&ledger, &run, &snapshot);
        assert_eq!(passing[0].current_untrusted_log_tail, None);
    }

    #[test]
    fn last_success_and_pre_edit_failure_survive_resume_as_distinct_evidence() {
        let check = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Reproduce and repair".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Preserve the proof of reproduction.".into(),
            constraints: vec![],
            acceptance_criteria: vec![check.clone()],
            allowed_commands: vec![],
        };
        let mut ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        let base = Snapshot {
            fingerprint: "base".into(),
            head: None,
        };
        let current = Snapshot {
            fingerprint: "current".into(),
            head: None,
        };
        let file = ToolExchange {
            intent: ToolIntent {
                execution_id: "edit".into(),
                batch_id: None,
                call: ToolCall::WriteFile {
                    path: "src.rs".into(),
                    contents: "fixed".into(),
                    expected_sha256: Some("old".into()),
                },
                effect: Effect::Files(vec![FileChange {
                    path: "src.rs".into(),
                    before: Some("old".into()),
                    after: "new".into(),
                    preserve_displaced: true,
                }]),
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, "changed"),
        };
        ledger.history = vec![
            verification(&check, &base, 1),
            file,
            verification(&check, &current, 0),
        ];
        let run = Run {
            id: "resumed".into(),
            resumed_from: Some("old-run".into()),
            task_revision: 1,
            baseline: current.clone(),
            baseline_diff: None,
            model: ModelBinding::Fake {
                script: "fixture".into(),
            },
            profile: ProfileId::OpenAiResponsesV2,
            client: None,
            budget: Budget::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        let checks = observed_checks(&ledger, &run, &current);
        let encoded = serde_json::to_value(&checks[0]).unwrap();
        assert_eq!(encoded["exit_code"], 0);
        assert_eq!(encoded["matches_workspace"], true);
        assert_eq!(
            encoded["failure_before_first_recorded_edit"]["exit_code"],
            1
        );
        assert_eq!(
            encoded["failure_before_first_recorded_edit"]["workspace_fingerprint"],
            "base"
        );

        ledger.history[0]
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .task_revision = 2;
        assert!(
            observed_checks(&ledger, &run, &current)[0]
                .failure_before_first_recorded_edit
                .is_none()
        );
        ledger.history.swap(0, 1);
        ledger.history[1]
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .task_revision = 1;
        assert!(
            observed_checks(&ledger, &run, &current)[0]
                .failure_before_first_recorded_edit
                .is_none()
        );
    }

    fn baseline_fixture() -> (Ledger, Run, AcceptanceCriterion) {
        let check = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Reproduce and repair".into(),
            argv: vec!["fixture".into()],
            kind: None,
            after_write: None,
        };
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Fix the code".into(),
            constraints: vec![],
            acceptance_criteria: vec![check.clone()],
            allowed_commands: vec![],
        };
        let ledger = Ledger::replay(vec![Envelope {
            schema_version: 1,
            seq: 1,
            at_ms: 0,
            task_id: task.id.clone(),
            run_id: None,
            event: Event::TaskCreated {
                task,
                initial_run_settings: None,
                documents: vec![],
            },
        }])
        .unwrap();
        let run = Run {
            id: "first".into(),
            resumed_from: None,
            task_revision: 1,
            baseline: Snapshot {
                fingerprint: "baseline".into(),
                head: Some("original-head".into()),
            },
            baseline_diff: None,
            model: ModelBinding::Fake {
                script: "fixture".into(),
            },
            profile: ProfileId::OpenAiResponsesV2,
            client: None,
            budget: Budget::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        (ledger, run, check)
    }

    #[test]
    fn compact_check_observation_does_not_treat_zero_exit_as_test_evidence() {
        use crate::{
            ports::{CargoTestEvidence, CargoTestStatus},
            task::AcceptanceKind,
        };

        let (mut ledger, mut run, mut check) = baseline_fixture();
        check.kind = Some(AcceptanceKind::CargoTest {
            name: "checks::escape".into(),
        });
        ledger.task.acceptance_criteria = vec![check.clone()];
        let mut green = verification(&check, &run.baseline, 0);
        green
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .cargo_test = Some(CargoTestEvidence {
            name: "checks::escape".into(),
            status: CargoTestStatus::Passed,
        });
        let mut ignored = green.clone();
        ignored.intent.execution_id = "current-ignored".into();
        ignored.result.status = ToolStatus::Error;
        ignored.result.output = "Target test was ignored".into();
        ignored
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .cargo_test
            .as_mut()
            .unwrap()
            .status = CargoTestStatus::NotPassed;
        ledger.history = vec![green.clone(), ignored];
        for profile in [
            ProfileId::OpenAiResponsesV9,
            ProfileId::DeepSeekFlashMessagesV19,
            ProfileId::BaselineV4,
        ] {
            run.profile = profile;
            let checks = observed_checks(&ledger, &run, &run.baseline);
            let observed = serde_json::to_value(&checks).unwrap();
            assert_eq!(observed[0]["exit_code"], 0);
            assert_eq!(observed[0]["acceptance_gap"], "failed");
            assert_eq!(observed[0]["cargo_test"]["status"], "not_passed");
            assert_eq!(observed[0]["execution_id"], "current-ignored");
            assert_eq!(
                observed[0]["current_untrusted_log_tail"],
                "Target test was ignored"
            );

            let context = Context {
                task: &ledger.task,
                project_instructions: None,
                baseline: &run.baseline,
                workspace: &run.baseline,
                changed_paths: &[],
                missing_criteria: std::slice::from_ref(&check.id),
                observed_checks: &checks,
                historical_baseline_failures: &[],
                remaining_tool_calls: 2,
                remaining_tokens: 4096,
                delivery: None,
                pending_creation: None,
                discovery_streak: 0,
                granted_commands: &[],
                user_input: "",
                trailing_user_input: "",
                profile,
                tools: &[],
                feedback: "",
                retrying_truncated_output: false,
                solution_pending: false,
                solution_edits_pending: false,
                omitted_tool_exchanges: 0,
                source_history_start: 0,
                history: &ledger.history,
                assistant_replays: &ledger.assistant_replays,
                recovery_start: None,
            };
            let scope = ReplayScope {
                binding: &run.model,
                version: 1,
                profile,
                client: "fixture",
            };
            let normal = serde_json::to_string(&context.request(
                scope,
                768,
                false,
                RequestPresentation::Standard,
            ))
            .unwrap();
            assert!(normal.contains("checks::escape") && normal.contains("not_passed"));
            // Cut only the first completed check. The later failed check must still be current.
            let checkpoint = context.window_request(scope, 768, 1, 1, CHECKPOINT_SOURCE_BYTES);
            let current = checkpoint
                .items
                .iter()
                .find_map(|item| match item {
                    PromptItem::TaskProjection(facts) => facts.get("observed_checks"),
                    _ => None,
                })
                .unwrap();
            assert_eq!(*current, observed);
            assert!(!context.can_use_completion_only());
        }

        ledger.history.push(green.clone());
        let observed = serde_json::to_value(observed_checks(&ledger, &run, &run.baseline)).unwrap();
        assert!(observed[0].get("acceptance_gap").is_none());
        assert_eq!(observed[0]["cargo_test"]["status"], "passed");

        let mut unknown = green.clone();
        unknown.result.status = ToolStatus::Error;
        unknown
            .result
            .verification_evidence
            .as_mut()
            .unwrap()
            .cargo_test
            .as_mut()
            .unwrap()
            .status = CargoTestStatus::Unknown;
        ledger.history.push(unknown);
        let observed = serde_json::to_value(observed_checks(&ledger, &run, &run.baseline)).unwrap();
        assert_eq!(observed[0]["acceptance_gap"], "failed");
        assert_eq!(observed[0]["cargo_test"]["status"], "unknown");

        ledger.history.push(green.clone());
        ledger.history.push(ToolExchange {
            intent: ToolIntent {
                execution_id: "command-after-check".into(),
                batch_id: None,
                call: ToolCall::RunCommand {
                    argv: vec!["other-command".into()],
                },
                effect: Effect::Command,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, "Later command may have side effects"),
        });
        let stale = serde_json::to_value(observed_checks(&ledger, &run, &run.baseline)).unwrap();
        assert_eq!(stale[0]["matches_workspace"], true);
        assert_eq!(stale[0]["acceptance_gap"], "workspace_changed");
        assert_eq!(stale[0]["cargo_test"]["status"], "passed");
        assert_eq!(
            completion::missing(&ledger.task, &ledger.history, &run.baseline),
            [check.id]
        );

        let mut no_proof = green;
        no_proof.intent.execution_id = "latest-missing-proof".into();
        no_proof.result = ToolResult::new(ToolStatus::Error, "Could not start verification");
        ledger.history.push(no_proof);
        let observed = serde_json::to_value(observed_checks(&ledger, &run, &run.baseline)).unwrap();
        assert!(observed[0]["exit_code"].is_null());
        assert_eq!(observed[0]["acceptance_gap"], "failed");
        assert_eq!(observed[0]["execution_id"], "latest-missing-proof");
    }

    #[test]
    fn verification_projection_retains_current_diagnostics_and_patch_precondition() {
        let (mut ledger, run, check) = baseline_fixture();
        ledger.task.goal = "Fix `src/lib.rs`".into();
        ledger.task.acceptance_criteria.push(AcceptanceCriterion {
            id: "boundary".into(),
            requirement: "Keep output within its limit.".into(),
            ..check.clone()
        });
        let mut older = verification(&check, &run.baseline, 1);
        older.result.output = "obsolete diagnostic".into();
        let mut latest = verification(&check, &run.baseline, 1);
        latest.result.output = "argv wrapper\nstdout:\ncurrent diagnostic".into();
        let mut source = ToolResult::new(ToolStatus::Ok, "src/lib.rs sha256=abc\n14 | fix_me();\n");
        source.file_read_sha256 = Some(Box::new(FileReadDigest("abc".into())));
        let read = ToolExchange {
            intent: ToolIntent {
                execution_id: "source".into(),
                batch_id: None,
                call: ToolCall::ReadFile {
                    path: "src/lib.rs".into(),
                    start_line: Some(14),
                    end_line: Some(14),
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result: source,
        };
        ledger.history = vec![older, latest, read];
        let context = Context {
            task: &ledger.task,
            project_instructions: Some("Keep the project checks."),
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[],
            missing_criteria: &[check.id],
            observed_checks: &[],
            historical_baseline_failures: &[],
            remaining_tool_calls: 6,
            remaining_tokens: 5000,
            delivery: None,
            pending_creation: None,
            discovery_streak: 0,
            user_input: "",
            trailing_user_input: "Keep the scope.",
            profile: ProfileId::BaselineV1,
            tools: &[],
            granted_commands: &[],
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &ledger.history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        let failures = context.current_failures();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["untrusted_diagnostic"], "current diagnostic");
        let mut request = context.verification_request(&failures, 1000, &[], &[], false);
        let body = serde_json::to_value(&request.projection).unwrap();

        let edits = request.edits.take().unwrap();
        // Prompt reordering and omission cannot confer or remove edit authority.
        request.projection.items.reverse();
        request.projection.items.clear();
        let edit = |path: &str, digest: &str| ToolCall::ApplyPatch {
            edits: vec![crate::ports::FileEdit {
                path: path.into(),
                expected_sha256: digest.into(),
                old: "fix_me();".into(),
                new: "fixed();".into(),
            }],
        };
        assert!(edits.validate(&edit("src/lib.rs", "abc")).is_ok());
        assert!(edits.validate(&edit("src/lib.rs", "obsolete")).is_err());
        assert!(edits.validate(&edit("other.rs", "abc")).is_err());
        assert_eq!(
            body["items"][3]["value"]["source_view"][0]["expected_sha256"],
            "abc"
        );
        let text = body.to_string();
        assert!(text.contains("14 | fix_me();"));
        assert!(text.contains("Keep the project checks.") && text.contains("Keep the scope."));
        assert!(!text.contains("obsolete diagnostic") && !text.contains("argv wrapper"));
        let syntax = [serde_json::json!({"criterion_id":"compile",
            "untrusted_diagnostic":"error: expected `;`, found expression\n --> src/lib.rs:14:4"})];
        assert_eq!(context.verification_edit_output_floor(&syntax), 768);
        assert_eq!(context.verification_edit_output_floor(&failures), 2048);
        let inspect = RequestMode::VerificationRepair {
            failures: &failures,
            edit_ready: false,
        };
        let edit = RequestMode::VerificationRepair {
            failures: &failures,
            edit_ready: true,
        };
        assert!(inspect.retains_calibration_sample(&context));
        assert!(!edit.retains_calibration_sample(&context));

        let mut calibration = InputCalibration::new(true);
        let shape = |bytes: usize, non_ascii: usize| {
            let mut wire = vec![b'a'; bytes];
            wire[..non_ascii].fill(0xc3);
            InputCalibration::new(true).measure(&wire)
        };
        let usage = |input_tokens| crate::model::Usage {
            input_tokens,
            output_tokens: 0,
        };
        for (bytes, non_ascii, tokens) in [(10328, 1794, 2586), (17249, 3132, 4489)] {
            calibration.record(shape(bytes, non_ascii), Some(usage(tokens)), None, true);
        }
        // The third request's wire size and usage are from the GLM receipt. Its text mix
        // is represented with a conservative non-ASCII allowance here.
        let next = shape(14653, 2800);
        let conservative = InputTokenEstimate {
            tokens: 14781,
            method: InputEstimateMethod::EncodedBytes,
            uncertainty_tokens: 0,
        };
        let estimate = |bank: &InputCalibration| {
            bank.choose(next, conservative, false, InputProjection::ScopedRequest)
        };
        let before = estimate(&calibration);
        assert_eq!(before.tokens, conservative.tokens);
        assert!(matches!(before.method, InputEstimateMethod::EncodedBytes));
        calibration.record(
            next.filter(|_| inspect.retains_calibration_sample(&context)),
            Some(usage(3969)),
            None,
            true,
        );
        let calibrated = estimate(&calibration);
        assert!(matches!(
            calibrated.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(calibrated.tokens > 3969 && calibrated.tokens + 768 < 14748);

        let other = Snapshot {
            fingerprint: "changed".into(),
            head: None,
        };
        let stale = Context {
            workspace: &other,
            ..context
        };
        assert!(stale.current_failures().is_empty());

        let repair = Context {
            changed_paths: &["src/lib.rs".into()],
            ..context
        };
        let located = [serde_json::json!({
            "criterion_id": "boundary",
            "untrusted_diagnostic": "limit exceeded\n --> src/lib.rs:19:1"
        })];
        let windows = repair.verification_windows(&located);
        assert_eq!(
            repair.versioned_verification_path(&located, &windows),
            Some("src/lib.rs")
        );
        assert_eq!(repair.verification_edit_output_floor(&located), 1536);
        let compact = repair.verification_request(&located, 1536, &[], &windows, true);
        let wire = serde_json::to_value(compact.projection)
            .unwrap()
            .to_string();
        assert!(wire.contains("fix_me();") && wire.contains("limit exceeded"));
        assert!(!wire.contains("obsolete diagnostic") && !wire.contains("expected_sha256"));

        let profile = ProfileId::BaselineV4;
        let tools = profile.tools(false);
        let mut engineering = Context {
            profile,
            tools: &tools,
            solution_pending: true,
            ..repair.clone()
        };
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile,
            client: WireFixture.client_id(),
        };
        let limits = RequestLimits {
            memory: None,
            verified_resume: false,
            previous_prefix: &[],
            input_bytes: usize::MAX,
            window: None,
            checkpoint_through: Some(0),
            checkpoint_reason: None,
            native_history_start: 0,
            context_retry_ceiling: None,
            rejected_input_tokens: None,
            soft_compaction: None,
            has_task_token_limit: false,
            remaining_tokens: 60_000,
            directional_room: None,
            output_budget: 4_000,
            truncated_output: None,
            calibration: &InputCalibration::new(false),
            opening_input: None,
            nearby_window_input: None,
            scoped_retry_input: None,
            review_usage: &ReviewUsage::default(),
            first_edit_reads: 0,
            remaining_requests: 5,
            active_tool_rejection: None,
        };
        let prepare = |context: &mut Context<'_>, bounds| {
            prepare_request(context, None, None, None, scope, &WireFixture, bounds)
        };
        let build = |context: &mut Context<'_>, bounds| {
            let prepared = prepare(context, bounds).unwrap();
            serde_json::from_slice::<serde_json::Value>(&prepared.bytes).unwrap()
        };
        let prepared = prepare(&mut engineering, limits).unwrap();
        let input_tokens = prepared.token_reservation.unwrap().input.tokens;
        let compact: serde_json::Value = serde_json::from_slice(&prepared.bytes).unwrap();
        let wire = compact.to_string();
        assert!(wire.contains("failed_registered_checks") && wire.contains("current diagnostic"));
        assert!(wire.contains("Keep the project checks.") && wire.contains("Keep the scope."));
        assert!(wire.contains("submit_solution"));
        assert_eq!(compact["items"][0]["kind"], "stable_instructions");
        assert_eq!(wire.matches("professional software engineer").count(), 1);
        for (available_output, truncated_output, required_output) in
            [(2_600, Some(3_000), 3_001), (1_024, None, 2_048)]
        {
            let remaining = input_tokens + available_output;
            let admission = prepare(
                &mut engineering,
                RequestLimits {
                    remaining_tokens: remaining,
                    has_task_token_limit: true,
                    truncated_output,
                    ..limits
                },
            );
            match admission {
                Err((RunOutcome::BudgetExhausted, reason)) => {
                    assert!(reason.contains(&format!("needs {required_output} output tokens")));
                }
                Ok(request) => panic!(
                    "compact solution turn reserved {} with a useful minimum of {required_output}",
                    request.token_reservation.unwrap().output_tokens
                ),
                Err((outcome, reason)) => panic!("unexpected {outcome:?}: {reason}"),
            }
        }
        let remaining = input_tokens + 3_100;
        let larger_retry = prepare(
            &mut engineering,
            RequestLimits {
                remaining_tokens: remaining,
                has_task_token_limit: true,
                truncated_output: Some(3_000),
                ..limits
            },
        )
        .unwrap();
        let reserved = larger_retry.token_reservation.unwrap();
        assert!(reserved.output_tokens >= 3_001 && reserved.total() <= remaining);
        assert!(String::from_utf8_lossy(&larger_retry.bytes).contains("failed_registered_checks"));
        let caller_cap = prepare(
            &mut engineering,
            RequestLimits {
                remaining_tokens: input_tokens + 1_024,
                directional_room: None,
                output_budget: 1_024,
                has_task_token_limit: true,
                ..limits
            },
        )
        .unwrap();
        assert_eq!(caller_cap.token_reservation.unwrap().output_tokens, 1_024);
        engineering.changed_paths = &[];
        let window = build(&mut engineering, limits);
        let standard = build(
            &mut engineering,
            RequestLimits {
                checkpoint_through: None,
                checkpoint_reason: None,
                ..limits
            },
        );
        for request in [window, standard] {
            assert_eq!(request["items"][0], compact["items"][0]);
            assert_eq!(
                request
                    .to_string()
                    .matches("professional software engineer")
                    .count(),
                1
            );
        }

        let unmodified = Context {
            changed_paths: &[],
            ..repair
        };
        let windows = unmodified.verification_windows(&located);
        assert_eq!(
            unmodified.versioned_verification_path(&located, &windows),
            None
        );
    }

    #[test]
    fn a_pending_regression_preserves_output_after_current_behavior_passes() {
        let (mut ledger, run, mut check) = baseline_fixture();
        check.id = "regression".into();
        check.after_write = Some("tests/regression.rs".into());
        let missing = vec![check.id.clone()];
        ledger.task.acceptance_criteria.push(check);
        let delivery = crate::run::delivery::DeliveryBudget::plan(&ledger, &missing, 7).unwrap();
        let passing = [ObservedCheck {
            criterion_id: "behavior",
            exit_code: Some(0),
            matches_run_baseline: false,
            matches_workspace: true,
            acceptance_gap: None,
            execution_id: None,
            cargo_test: None,
            no_tests_executed: false,
            current_untrusted_log_tail: None,
            failure_before_first_recorded_edit: None,
            repeated_failure: None,
        }];
        let mut context = Context {
            task: &ledger.task,
            project_instructions: None,
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &["src/lib.rs".into()],
            missing_criteria: &missing,
            observed_checks: &passing,
            historical_baseline_failures: &[],
            remaining_tool_calls: 7,
            remaining_tokens: 13000,
            delivery: Some(&delivery),
            pending_creation: None,
            discovery_streak: 0,
            user_input: "",
            trailing_user_input: "",
            profile: run.profile,
            tools: &[],
            granted_commands: &[],
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &[],
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        let full = RequestMode::Full {
            tighten_source_view: false,
        };
        assert_eq!(full.minimum_output(6000, &context, false), 2048);
        assert_eq!(full.minimum_output(1000, &context, false), 1000);
        let compact = full.compact_delivery(&context, false).unwrap();
        assert_eq!(compact.minimum_output(6000, &context, false), 2048);
        assert!(full.compact_delivery(&context, true).is_none());
        let offered = delivery.compact_tools(&run.profile.tools(true)).unwrap();
        assert_eq!(offered.len(), 3);
        assert!(offered.iter().all(|tool| {
            tool.parameters["properties"]["path"]["enum"]
                == serde_json::json!(["tests/regression.rs"])
        }));
        let read = |path: &str| crate::model::ToolRequest {
            call: ToolCall::ReadFile {
                path: path.into(),
                start_line: None,
                end_line: None,
            },
            provider_call: None,
        };
        assert!(
            delivery
                .validate_compact_batch(&[read("tests/regression.rs")])
                .is_ok()
        );
        assert!(
            delivery
                .validate_compact_batch(&[read("src/lib.rs")])
                .is_err()
        );
        assert!(
            delivery
                .validate_compact_batch(&[read("tests/regression.rs"), read("tests/regression.rs")])
                .is_err()
        );
        let projected =
            serde_json::to_string(&context.compact_delivery_request(&offered, 2048, None)).unwrap();
        assert!(projected.contains("tests/regression.rs"));
        assert!(projected.contains("src/lib.rs"));
        assert!(projected.contains("Fix the code"));
        assert!(!projected.contains("run_command"));
        let calibration = InputCalibration::new(true);
        let mut missing_file =
            crate::run::delivery::DeliveryBudget::plan(&ledger, &missing, 7).unwrap();
        missing_file.observe_pending_file(|_| true);
        let responses = Context {
            profile: ProfileId::OpenAiResponsesV9,
            delivery: Some(&missing_file),
            ..context
        };
        let sample = compact
            .calibration_shape(&responses, false, &calibration, projected.as_bytes())
            .unwrap();
        assert!(sample.scoped_edit && compact.retains_calibration_sample(&responses));
        let existing = Context {
            delivery: Some(&delivery),
            ..responses
        };
        assert!(!compact.retains_calibration_sample(&existing));
        let mut observed = ToolResult::new(
            ToolStatus::Ok,
            "src/runtime.rs sha256=digest\n40 | stderr is intentional\n",
        );
        observed.file_read_sha256 = Some(Box::new(crate::ports::FileReadDigest("digest".into())));
        let reference = ToolExchange {
            intent: ToolIntent {
                execution_id: "observed".into(),
                batch_id: None,
                call: read("src/runtime.rs").call,
                effect: Effect::ReadOnly,
                replay: None,
            },
            result: observed,
        };
        let history = [
            verification(&ledger.task.acceptance_criteria[0], &run.baseline, 1),
            reference.clone(),
            ToolExchange {
                intent: ToolIntent {
                    execution_id: "schema".into(),
                    call: read("src/schema.rs").call,
                    ..reference.intent.clone()
                },
                result: ToolResult {
                    output: "src/schema.rs sha256=digest\n15 | enum Event {}\n".into(),
                    ..reference.result.clone()
                },
            },
            reference,
        ];
        context.history = &history;
        assert_eq!(
            context.repair_references(0, "tests/regression.rs"),
            vec![
                ("src/runtime.rs", "40 | stderr is intentional\n"),
                ("src/schema.rs", "15 | enum Event {}\n"),
            ]
        );
        assert!(
            context
                .repair_references(3, "tests/regression.rs")
                .is_empty()
        );
        assert_eq!(context.repair_references(0, "src/runtime.rs").len(), 1);
        assert_eq!(
            RequestMode::Completion.minimum_output(6000, &context, false),
            32
        );
        let all_missing = vec!["behavior".into(), "regression".into()];
        context.missing_criteria = &all_missing;
        assert_eq!(full.minimum_output(6000, &context, false), 16);
    }

    fn apply(ledger: &mut Ledger, run_id: &str, event: Event) {
        ledger
            .apply(Envelope {
                schema_version: 1,
                seq: ledger.version + 1,
                at_ms: 0,
                task_id: ledger.task.id.clone(),
                run_id: Some(run_id.into()),
                event,
            })
            .unwrap();
    }

    fn observed_tool(ledger: &mut Ledger, run_id: &str, exchange: ToolExchange) {
        let execution_id = exchange.intent.execution_id.clone();
        apply(
            ledger,
            run_id,
            Event::ToolStarted {
                intent: exchange.intent,
            },
        );
        apply(
            ledger,
            run_id,
            Event::ToolFinished {
                execution_id,
                result: exchange.result,
                reconciled: false,
                unchanged_workspace_after_review_format: None,
            },
        );
    }

    struct WireFixture;
    impl ModelAdapter for WireFixture {
        fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
            Ok(serde_json::to_vec(request).unwrap())
        }

        fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
            Some(InputTokenEstimate {
                tokens: prepared.len() as u64,
                method: InputEstimateMethod::EncodedBytes,
                uncertainty_tokens: 0,
            })
        }

        async fn next_turn(
            &mut self,
            _: Vec<u8>,
            _: &mut impl FnMut(&str),
        ) -> Result<ModelReply, ModelError> {
            panic!("request preparation uses no model")
        }
    }

    #[test]
    fn stable_review_catalog_requires_a_better_prefix_and_full_cold_budget() {
        struct StableCatalogFixture;
        impl ModelAdapter for StableCatalogFixture {
            fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
                WireFixture.prepare(request)
            }

            fn with_stable_tool_catalog(&self, _: &[u8], _: &[ToolSpec]) -> Option<Vec<u8>> {
                Some(b"model catalog".to_vec())
            }

            fn cache_prefix_fingerprints(&self, body: &[u8]) -> Vec<String> {
                std::str::from_utf8(body)
                    .unwrap()
                    .split(' ')
                    .map(str::to_owned)
                    .collect()
            }

            async fn next_turn(
                &mut self,
                _: Vec<u8>,
                _: &mut impl FnMut(&str),
            ) -> Result<ModelReply, ModelError> {
                panic!("This test only prepares requests.")
            }
        }

        let original = b"model narrow";
        let expanded = b"model catalog";
        let prefix = ["model".into(), "catalog".into()];
        let policy = crate::model_policy::ModelContextPolicy::resolve(&ModelBinding::Responses {
            model: "gpt-6.2-sol".into(),
            endpoint: crate::model_policy::OPENAI_ENDPOINT.into(),
            api_key_env: None,
        });
        let window = policy.window.unwrap();
        let limits = RequestLimits {
            memory: None,
            verified_resume: false,
            input_bytes: expanded.len(),
            previous_prefix: &prefix,
            window: Some(window),
            checkpoint_through: None,
            checkpoint_reason: None,
            native_history_start: 0,
            context_retry_ceiling: None,
            rejected_input_tokens: None,
            soft_compaction: None,
            has_task_token_limit: true,
            remaining_tokens: expanded.len() as u64 + 512,
            directional_room: None,
            output_budget: 512,
            truncated_output: None,
            calibration: &InputCalibration::new(false),
            opening_input: None,
            nearby_window_input: None,
            scoped_retry_input: None,
            review_usage: &ReviewUsage::default(),
            first_edit_reads: 0,
            remaining_requests: 2,
            active_tool_rejection: None,
        };
        let reservation = TokenReservation {
            input: InputTokenEstimate {
                tokens: original.len() as u64,
                method: InputEstimateMethod::EncodedBytes,
                uncertainty_tokens: 0,
            },
            output_tokens: limits.output_budget,
        };
        let reuse = |bounds| {
            stable_review_catalog(&StableCatalogFixture, &[], original, reservation, bounds)
        };
        let (bytes, selected) = reuse(limits).unwrap();
        assert_eq!(bytes, expanded);
        assert_eq!(selected.total(), limits.remaining_tokens);
        assert_eq!(selected.output_tokens, reservation.output_tokens);
        let mut small_window = window;
        small_window.input_tokens = Some(original.len() as u64);
        let different = ["model".into(), "earlier".into()];
        let original_best = ["model".into(), "narrow".into()];
        for bounds in [
            RequestLimits {
                input_bytes: expanded.len() - 1,
                ..limits
            },
            RequestLimits {
                remaining_tokens: limits.remaining_tokens - 1,
                ..limits
            },
            RequestLimits {
                window: Some(small_window),
                ..limits
            },
            RequestLimits {
                context_retry_ceiling: Some(original.len() - 1),
                rejected_input_tokens: None,
                soft_compaction: None,
                ..limits
            },
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &[],
                ..limits
            },
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &different,
                ..limits
            },
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &original_best,
                ..limits
            },
        ] {
            assert!(reuse(bounds).is_none());
        }
    }

    #[test]
    fn continuation_cut_only_replaces_a_confirmed_large_write_when_it_buys_headroom() {
        use crate::model::{CallReplay, ProviderCall};

        let (ledger, mut run, _) = baseline_fixture();
        run.profile = ProfileId::BaselineV4;
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile: run.profile,
            client: WireFixture.client_id(),
        };
        let path = "src/changed.rs";
        let patch_text = "edit payload ".repeat(4_000);
        let write = ToolExchange {
            intent: ToolIntent {
                execution_id: "confirmed".into(),
                batch_id: Some("write".into()),
                call: ToolCall::WriteFile {
                    path: path.into(),
                    contents: patch_text.clone(),
                    expected_sha256: Some("before".into()),
                },
                effect: Effect::Files(vec![FileChange {
                    path: path.into(),
                    before: Some("before".into()),
                    after: "after".into(),
                    preserve_displaced: false,
                }]),
                replay: Some(CallReplay {
                    binding: run.model.clone(),
                    version: scope.version,
                    profile: scope.profile,
                    client: Some(scope.client.into()),
                    call: ProviderCall {
                        call_id: "native-write".into(),
                        name: "write_file".into(),
                        arguments: serde_json::json!({"path":path,"contents":patch_text})
                            .to_string(),
                    },
                }),
            },
            result: ToolResult::new(ToolStatus::Ok, "confirmed write"),
        };
        let read = ToolExchange {
            intent: ToolIntent {
                execution_id: "reading".into(),
                batch_id: Some("read".into()),
                call: ToolCall::ReadFile {
                    path: "src/current.rs".into(),
                    start_line: None,
                    end_line: None,
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result: ToolResult {
                file_read_sha256: Some(Box::new(FileReadDigest("current".into()))),
                ..ToolResult::new(
                    ToolStatus::Ok,
                    "src/current.rs sha256=current\n1 | fn entry_point() {}",
                )
            },
        };
        let history = [write.clone(), read.clone()];
        let context = Context {
            task: &ledger.task,
            project_instructions: None,
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[path.into()],
            missing_criteria: &["behavior".into()],
            observed_checks: &[],
            historical_baseline_failures: &[],
            remaining_tool_calls: 30,
            remaining_tokens: 300_000,
            delivery: None,
            pending_creation: None,
            discovery_streak: 0,
            user_input: "",
            trailing_user_input: "",
            granted_commands: &[],
            profile: run.profile,
            tools: &run.profile.tools(false),
            feedback: "Preserve the approved solution and verify the next change.",
            retrying_truncated_output: false,
            solution_pending: true,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        let limits = RequestLimits {
            memory: None,
            verified_resume: false,
            previous_prefix: &[],
            input_bytes: usize::MAX,
            window: None,
            checkpoint_through: Some(0),
            checkpoint_reason: None,
            native_history_start: 0,
            context_retry_ceiling: None,
            rejected_input_tokens: None,
            soft_compaction: None,
            has_task_token_limit: true,
            remaining_tokens: 300_000,
            directional_room: None,
            output_budget: 512,
            truncated_output: None,
            calibration: &InputCalibration::new(false),
            opening_input: None,
            nearby_window_input: None,
            scoped_retry_input: None,
            review_usage: &ReviewUsage::default(),
            first_edit_reads: 0,
            remaining_requests: 3,
            active_tool_rejection: None,
        };
        let build = |context: &Context<'_>, options| {
            prepare_request(
                &mut context.clone(),
                None,
                None,
                None,
                scope,
                &WireFixture,
                options,
            )
            .unwrap()
        };
        let hot = build(&context, limits);
        assert!(hot.checkpoint.is_none());
        assert!(String::from_utf8_lossy(&hot.bytes).contains("native-write"));
        let near_limit = RequestLimits {
            remaining_tokens: hot.token_reservation.unwrap().total() + 100,
            ..limits
        };
        let compact = build(&context, near_limit);
        assert_eq!(
            compact.checkpoint,
            Some((1, CheckpointReason::TaskContinuationBudget))
        );
        let wire = String::from_utf8_lossy(&compact.bytes);
        assert!(!wire.contains("native-write"));
        assert!(!wire.contains("edit payload"));
        assert!(wire.contains("confirmed write"));
        assert!(wire.contains("fn entry_point()"));
        assert!(wire.contains("Preserve the approved solution"));
        assert!(compact.continuation_tokens.unwrap() <= near_limit.remaining_tokens);

        assert_eq!(
            build(
                &context,
                RequestLimits {
                    has_task_token_limit: false,
                    ..near_limit
                }
            )
            .bytes,
            hot.bytes
        );
        assert_eq!(
            build(
                &context,
                RequestLimits {
                    remaining_requests: 1,
                    ..near_limit
                }
            )
            .bytes,
            hot.bytes
        );

        let adaptive_scope = ReplayScope {
            profile: ProfileId::Adaptive,
            ..scope
        };
        let mut adaptive_write = write.clone();
        adaptive_write.intent.replay.as_mut().unwrap().profile = ProfileId::Adaptive;
        let adaptive_history = [adaptive_write, read.clone()];
        let adaptive_context = Context {
            history: &adaptive_history,
            profile: ProfileId::Adaptive,
            solution_pending: false,
            ..context.clone()
        };
        let adaptive_request = |options| {
            prepare_request(
                &mut adaptive_context.clone(),
                None,
                None,
                None,
                adaptive_scope,
                &WireFixture,
                options,
            )
            .unwrap()
        };
        let adaptive_hot = adaptive_request(limits);
        assert!(adaptive_hot.checkpoint.is_none());

        let opening_reads = ["src/entry.rs", "src/model.rs"].map(|path| {
            let mut entry = read.clone();
            entry.intent.execution_id = path.into();
            entry.intent.call = ToolCall::ReadFile {
                path: path.into(),
                start_line: Some(1),
                end_line: Some(121),
            };
            let source: String = (1..=120)
                .map(|line| format!("{line} | // {}\n", "source evidence ".repeat(7)))
                .collect();
            entry.result.output =
                format!("{path} sha256=current\n{source}121 | fn last_anchor() {{}}\n");
            entry
        });
        let opening_context = Context {
            history: &opening_reads,
            changed_paths: &[],
            ..adaptive_context.clone()
        };
        let opening = build(&opening_context, limits);
        assert!(opening.token_reservation.unwrap().input.tokens >= 24_000);
        assert!(opening.checkpoint.is_none());
        assert_eq!(
            String::from_utf8_lossy(&opening.bytes)
                .matches("121 | fn last_anchor()")
                .count(),
            opening_reads.len()
        );

        let adaptive_near = adaptive_request(RequestLimits {
            remaining_tokens: adaptive_hot.token_reservation.unwrap().total() + 100,
            ..limits
        });
        assert_eq!(
            adaptive_near.checkpoint,
            Some((1, CheckpointReason::TaskContinuationBudget))
        );
        assert_eq!(adaptive_near.checkpoint_native_from, Some(1));
        assert!(
            adaptive_near.token_reservation.unwrap().input.tokens
                < adaptive_hot.token_reservation.unwrap().input.tokens
        );
        let wire = String::from_utf8_lossy(&adaptive_near.bytes);
        assert!(wire.contains("fn entry_point()"));
        assert!(wire.contains("expected_sha256") && wire.contains("current"));
        assert!(!wire.contains("edit payload"));
        assert_eq!(adaptive_near.allowed_actions, adaptive_hot.allowed_actions);

        let resumed = adaptive_request(RequestLimits {
            checkpoint_through: Some(1),
            checkpoint_reason: Some(CheckpointReason::DeliveryFocus),
            native_history_start: adaptive_history.len(),
            remaining_tokens: adaptive_hot.token_reservation.unwrap().total() + 100,
            ..limits
        });
        assert!(resumed.checkpoint.is_none());
        assert!(String::from_utf8_lossy(&resumed.bytes).contains("fn entry_point()"));

        let mut rejected_write = write;
        rejected_write.result.status = ToolStatus::Error;
        let rejected_history = [rejected_write, read];
        let rejected = Context {
            history: &rejected_history,
            ..context.clone()
        };
        let rejected_hot = build(&rejected, limits);
        assert_eq!(
            build(
                &rejected,
                RequestLimits {
                    remaining_tokens: rejected_hot.token_reservation.unwrap().total() + 100,
                    ..limits
                }
            )
            .bytes,
            rejected_hot.bytes
        );

        let required_instructions =
            "Keep the required API and all existing behavior. ".repeat(2_000);
        let heavy = Context {
            project_instructions: Some(&required_instructions),
            ..context
        };
        let heavy_hot = build(
            &heavy,
            RequestLimits {
                has_task_token_limit: false,
                ..limits
            },
        );
        let heavy_near = build(
            &heavy,
            RequestLimits {
                remaining_tokens: heavy_hot.token_reservation.unwrap().total() + 100,
                ..limits
            },
        );
        assert!(heavy_near.checkpoint.is_none());
        assert_eq!(heavy_near.bytes, heavy_hot.bytes);
    }

    #[test]
    fn tight_flash_request_keeps_batch_receipts_and_exact_source_before_trimming_history() {
        let (ledger, mut run, check) = baseline_fixture();
        run.profile = ProfileId::DeepSeekFlashMessagesV8;
        let mut read = ToolResult::new(
            ToolStatus::Ok,
            format!(
                "src/a.rs sha256=digest\n1 | target function\n{}",
                (2..=100)
                    .map(|line| format!("{line} | {}\n", "x".repeat(100)))
                    .collect::<String>()
            ),
        );
        read.file_read_sha256 = Some(Box::new(FileReadDigest("digest".into())));
        let search = |id: &str, output: &str| ToolExchange {
            intent: ToolIntent {
                execution_id: id.into(),
                batch_id: Some(id.into()),
                call: ToolCall::Search {
                    query: id.into(),
                    path: None,
                },
                effect: Effect::ReadOnly,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, output),
        };
        let history = [
            ToolExchange {
                intent: ToolIntent {
                    execution_id: "read".into(),
                    batch_id: None,
                    call: ToolCall::ReadFile {
                        path: "src/a.rs".into(),
                        start_line: Some(1),
                        end_line: Some(100),
                    },
                    effect: Effect::ReadOnly,
                    replay: None,
                },
                result: read,
            },
            search("prior", "old broad discovery"),
            verification(&check, &run.baseline, 1),
            search("latest", "latest tool result"),
        ];
        let mut context = Context {
            task: &ledger.task,
            project_instructions: None,
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[],
            missing_criteria: &["behavior".into()],
            observed_checks: &[],
            historical_baseline_failures: &[],
            remaining_tool_calls: 12,
            remaining_tokens: 30_000,
            delivery: None,
            pending_creation: None,
            discovery_streak: 0,
            granted_commands: &[],
            user_input: "",
            trailing_user_input: "",
            profile: run.profile,
            tools: &run.profile.tools(false),
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile: run.profile,
            client: WireFixture.client_id(),
        };
        let full = WireFixture
            .prepare(&context.request(scope, 512, false, RequestPresentation::Standard))
            .unwrap();
        let compact = WireFixture
            .prepare(&context.request(
                scope,
                512,
                false,
                RequestPresentation::Tight {
                    source_history: &history,
                    omitted: 0,
                },
            ))
            .unwrap();
        assert!(full.len() > compact.len() + 512);
        let available = compact.len() as u64 + 512;
        let result = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &[],
                input_bytes: usize::MAX,
                window: None,
                checkpoint_through: None,
                checkpoint_reason: None,
                native_history_start: 0,
                context_retry_ceiling: None,
                rejected_input_tokens: None,
                soft_compaction: None,
                has_task_token_limit: false,
                remaining_tokens: available,
                directional_room: None,
                output_budget: 512,
                truncated_output: None,
                calibration: &InputCalibration::new(false),
                opening_input: None,
                nearby_window_input: None,
                scoped_retry_input: None,
                review_usage: &ReviewUsage::default(),
                first_edit_reads: 0,
                remaining_requests: 2,
                active_tool_rejection: None,
            },
        )
        .map_err(|(_, message)| message)
        .unwrap();
        assert_eq!(result.token_reservation.unwrap().total(), available);
        assert_eq!(result.bytes, compact);
        assert_eq!(context.omitted_tool_exchanges, 0);
        let encoded = String::from_utf8(result.bytes).unwrap();
        assert!(encoded.contains("1 | target function"));
        assert!(encoded.contains("\"version_id\":1"));
        assert!(encoded.contains("fixture check"));
        assert!(encoded.contains("latest tool result"));
        assert!(!encoded.contains("old broad discovery"));
        assert!(!encoded.contains("100 |"));
    }

    #[test]
    fn tight_opening_preserves_source_and_search_instead_of_restarting_discovery() {
        let (mut ledger, mut run, _) = baseline_fixture();
        run.profile = ProfileId::BaselineV1;
        ledger.task.goal = "Fix `src/edit.rs` and add a regression.".into();
        let read = |path: &str, source: &str| {
            let mut result =
                ToolResult::new(ToolStatus::Ok, format!("{path} sha256=digest\n{source}"));
            result.file_read_sha256 = Some(Box::new(FileReadDigest("digest".into())));
            ToolExchange {
                intent: ToolIntent {
                    execution_id: path.into(),
                    batch_id: Some(path.into()),
                    effect: Effect::ReadOnly,
                    call: ToolCall::ReadFile {
                        path: path.into(),
                        start_line: None,
                        end_line: None,
                    },
                    replay: None,
                },
                result,
            }
        };
        let guide = (1..250)
            .map(|n| format!("{n} | old task index {}\n", "a".repeat(85)))
            .collect::<String>();
        let search = ToolExchange {
            intent: ToolIntent {
                execution_id: "search".into(),
                batch_id: Some("search".into()),
                effect: Effect::ReadOnly,
                call: ToolCall::Search {
                    query: "target_symbol".into(),
                    path: None,
                },
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, "Relevant match src/edit.rs:36"),
        };
        let history = [
            read("docs/tasks/README.md", &guide),
            read("src/edit.rs", "36 | fn target() {}\n"),
            search.clone(),
            search,
        ];
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile: run.profile,
            client: WireFixture.client_id(),
        };
        let mut context = Context {
            task: &ledger.task,
            project_instructions: Some("Keep the existing project API."),
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[],
            missing_criteria: &["behavior".into()],
            observed_checks: &[],
            historical_baseline_failures: &[],
            remaining_tool_calls: 12,
            remaining_tokens: 8_000,
            delivery: None,
            pending_creation: None,
            discovery_streak: 0,
            granted_commands: &[],
            user_input: "",
            trailing_user_input: "",
            profile: run.profile,
            tools: &run.profile.tools(false),
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        let calibration = InputCalibration::new(false);
        let review_usage = ReviewUsage::default();
        let settings = |input_bytes| RequestLimits {
            memory: None,
            verified_resume: false,
            previous_prefix: &[],
            input_bytes,
            window: None,
            checkpoint_through: None,
            checkpoint_reason: None,
            native_history_start: 0,
            context_retry_ceiling: None,
            rejected_input_tokens: None,
            soft_compaction: None,
            has_task_token_limit: false,
            remaining_tokens: 8_000,
            directional_room: None,
            output_budget: 1_024,
            truncated_output: None,
            calibration: &calibration,
            opening_input: None,
            nearby_window_input: None,
            scoped_retry_input: None,
            review_usage: &review_usage,
            first_edit_reads: 0,
            remaining_requests: 2,
            active_tool_rejection: None,
        };
        let request = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            settings(7_000),
        )
        .unwrap();
        let encoded = String::from_utf8(request.bytes).unwrap();
        assert!(encoded.contains("36 | fn target()"));
        assert!(encoded.contains("expected_sha256"));
        assert!(encoded.contains("Keep the existing project API."));
        assert!(encoded.contains("Relevant match src/edit.rs:36"));
        assert_eq!(encoded.matches("target_symbol").count(), 1);
        assert!(!encoded.contains("old task index"));
        assert_eq!(context.omitted_tool_exchanges, 0);
        assert!(request.token_reservation.unwrap().output_tokens >= 512);
        let cannot_fit = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            settings(encoded.len() - 30),
        );
        assert!(cannot_fit.is_err(), "Do not fall back to a fresh prompt");
        assert_eq!(context.omitted_tool_exchanges, 0);
    }

    #[test]
    fn flash_focuses_on_an_observed_edit_before_repeating_the_baseline_check() {
        let (mut ledger, mut run, behavior) = baseline_fixture();
        run.profile = ProfileId::DeepSeekFlashMessagesV19;
        ledger.task.goal = "Fix `src/a.rs` and add the regression.".into();
        ledger.task.acceptance_criteria.push(AcceptanceCriterion {
            id: "regression".into(),
            kind: None,
            after_write: Some("tests/verify.rs".into()),
            ..behavior.clone()
        });
        let discovery = |call, result| ToolExchange {
            intent: ToolIntent {
                execution_id: "discovery".into(),
                batch_id: None,
                call,
                effect: Effect::ReadOnly,
                replay: None,
            },
            result,
        };
        let mut failed = verification(&behavior, &run.baseline, 1);
        failed.result.output = format!(
            "{}\nregression fails on the baseline",
            "build line\n".repeat(200)
        );
        failed.result.artifacts.push(crate::ports::Artifact {
            id: "baseline-log".into(),
            bytes: 2_100,
            truncated: false,
        });
        let mut read = ToolResult::new(
            ToolStatus::Ok,
            "src/a.rs sha256=digest\n3 | fn target() {}\n",
        );
        read.file_read_sha256 = Some(Box::new(FileReadDigest("digest".into())));
        ledger.history = vec![
            failed,
            discovery(
                ToolCall::Search {
                    query: "target".into(),
                    path: Some("src/a.rs".into()),
                },
                ToolResult::new(ToolStatus::Ok, "1 match"),
            ),
            discovery(
                ToolCall::ListFiles {
                    path: Some("src".into()),
                },
                ToolResult::new(ToolStatus::Ok, "src/a.rs"),
            ),
            discovery(
                ToolCall::ReadFile {
                    path: "src/a.rs".into(),
                    start_line: Some(3),
                    end_line: Some(3),
                },
                read,
            ),
        ];
        let missing = ["behavior".into(), "regression".into()];
        let delivery = DeliveryBudget::plan(&ledger, &missing, 30);
        let checks = observed_checks(&ledger, &run, &run.baseline);
        let mut context = Context {
            task: &ledger.task,
            project_instructions: None,
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[],
            missing_criteria: &missing,
            observed_checks: &checks,
            historical_baseline_failures: &[],
            remaining_tool_calls: 30,
            remaining_tokens: 8_175,
            delivery: delivery.as_ref(),
            pending_creation: None,
            discovery_streak: 1,
            granted_commands: &[],
            user_input: "",
            trailing_user_input: "",
            profile: run.profile,
            tools: &run.profile.tools(false),
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &ledger.history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        assert!(!context.can_focus_first_edit());
        context.discovery_streak = 2;
        context.observed_checks = &[];
        assert!(!context.can_focus_first_edit());
        context.observed_checks = &checks;
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile: run.profile,
            client: WireFixture.client_id(),
        };
        let result = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &[],
                input_bytes: 32_000,
                window: None,
                checkpoint_through: None,
                checkpoint_reason: None,
                native_history_start: 0,
                context_retry_ceiling: None,
                rejected_input_tokens: None,
                soft_compaction: None,
                has_task_token_limit: false,
                remaining_tokens: 8_175,
                directional_room: None,
                output_budget: 6_000,
                truncated_output: None,
                calibration: &InputCalibration::new(false),
                opening_input: None,
                nearby_window_input: None,
                scoped_retry_input: None,
                review_usage: &ReviewUsage::default(),
                first_edit_reads: 0,
                remaining_requests: 2,
                active_tool_rejection: None,
            },
        )
        .unwrap();
        assert!(matches!(
            result.first_action,
            Some(FirstAction::InspectVisible)
        ));
        let request: serde_json::Value = serde_json::from_slice(&result.bytes).unwrap();
        let tools = request["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == "edit_file"));
        assert!(!tools.iter().any(|tool| tool["name"] == "verify"));
        let edit = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &[],
                input_bytes: 32_000,
                window: None,
                checkpoint_through: None,
                checkpoint_reason: None,
                native_history_start: 0,
                context_retry_ceiling: None,
                rejected_input_tokens: None,
                soft_compaction: None,
                has_task_token_limit: false,
                remaining_tokens: 8_175,
                directional_room: None,
                output_budget: 6_000,
                truncated_output: None,
                calibration: &InputCalibration::new(false),
                opening_input: None,
                nearby_window_input: None,
                scoped_retry_input: None,
                review_usage: &ReviewUsage::default(),
                first_edit_reads: 2,
                remaining_requests: 2,
                active_tool_rejection: None,
            },
        )
        .unwrap();
        assert!(matches!(edit.first_action, Some(FirstAction::Edit)));
        let request: serde_json::Value = serde_json::from_slice(&edit.bytes).unwrap();
        assert!(
            !request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "read_file")
        );
        assert!(
            String::from_utf8(edit.bytes)
                .unwrap()
                .contains("3 | fn target() {}")
        );
        let prompt = String::from_utf8(result.bytes).unwrap();
        assert!(prompt.contains("\"version_id\":4"));
        assert!(prompt.contains("3 | fn target() {}"));
        assert!(prompt.contains("failure_before_first_recorded_edit"));
        assert!(prompt.contains("regression fails on the baseline"));
        assert!(prompt.contains("baseline-log"));
        assert!(
            !prompt.contains(
                "build line\\nbuild line\\nbuild line\\n"
                    .repeat(50)
                    .as_str()
            )
        );

        context.profile = ProfileId::OpenAiResponsesV9;
        let full = context.request(scope, 6_000, false, RequestPresentation::Standard);
        let task = full
            .items
            .iter()
            .find_map(|item| match item {
                PromptItem::TaskProjection(task) => Some(task),
                _ => None,
            })
            .unwrap();
        assert_eq!(task["task"]["goal"], ledger.task.goal);
        assert!(task["task"]["acceptance_criteria"][0].get("argv").is_none());

        let signed = context.request(scope, 6_000, true, RequestPresentation::Standard);
        assert!(
            signed
                .items
                .iter()
                .any(|item| matches!(item, PromptItem::Task(_)))
        );
    }

    #[test]
    fn first_edit_reserves_output_and_keeps_scoped_source_after_message_trimming() {
        let (mut ledger, run, _) = baseline_fixture();
        let profile = ProfileId::DeepSeekFlashMessagesV10;
        ledger.task.goal = "Fix `src/a.rs` and add the regression.".into();
        ledger.task.acceptance_criteria[0].after_write = Some("tests/verify.rs".into());
        let missing = ["behavior".into()];
        let delivery = super::super::delivery::DeliveryBudget::plan(&ledger, &missing, 12);
        let exchange = |call, result| ToolExchange {
            intent: ToolIntent {
                execution_id: "discovery".into(),
                batch_id: None,
                call,
                effect: Effect::ReadOnly,
                replay: None,
            },
            result,
        };
        let search = |status, text| {
            exchange(
                ToolCall::Search {
                    query: "target".into(),
                    path: None,
                },
                ToolResult::new(status, text),
            )
        };
        let mut read = ToolResult::new(
            ToolStatus::Ok,
            "src/a.rs sha256=digest\n87 | fn target() {}\n",
        );
        read.file_read_sha256 = Some(Box::new(FileReadDigest("digest".into())));
        let mut history = vec![
            exchange(
                ToolCall::ReadFile {
                    path: "src/a.rs".into(),
                    start_line: Some(87),
                    end_line: Some(87),
                },
                read,
            ),
            search(ToolStatus::Error, "historical preview ".repeat(2000)),
        ];
        history.extend((0..5).map(|_| search(ToolStatus::Ok, "latest observation".into())));
        let mut context = Context {
            task: &ledger.task,
            project_instructions: None,
            baseline: &run.baseline,
            workspace: &run.baseline,
            changed_paths: &[],
            missing_criteria: &missing,
            observed_checks: &[],
            historical_baseline_failures: &[],
            remaining_tool_calls: 12,
            remaining_tokens: 18_000,
            delivery: delivery.as_ref(),
            pending_creation: None,
            discovery_streak: 6,
            granted_commands: &[],
            user_input: "",
            trailing_user_input: "",
            profile,
            tools: &profile.tools(false),
            feedback: "",
            retrying_truncated_output: false,
            solution_pending: false,
            solution_edits_pending: false,
            omitted_tool_exchanges: 0,
            source_history_start: 0,
            history: &history,
            assistant_replays: &ledger.assistant_replays,
            recovery_start: None,
        };
        assert!(context.can_focus_first_edit());
        context.discovery_streak = 5;
        assert!(!context.can_focus_first_edit());
        context.discovery_streak = 6;
        let scope = ReplayScope {
            binding: &run.model,
            version: 1,
            profile,
            client: WireFixture.client_id(),
        };
        let result = prepare_request(
            &mut context,
            None,
            None,
            None,
            scope,
            &WireFixture,
            RequestLimits {
                memory: None,
                verified_resume: false,
                previous_prefix: &[],
                input_bytes: 12_000,
                window: None,
                checkpoint_through: None,
                checkpoint_reason: None,
                native_history_start: 0,
                context_retry_ceiling: None,
                rejected_input_tokens: None,
                soft_compaction: None,
                has_task_token_limit: false,
                remaining_tokens: 18_000,
                directional_room: None,
                output_budget: 6000,
                truncated_output: None,
                calibration: &InputCalibration::new(false),
                opening_input: None,
                nearby_window_input: None,
                scoped_retry_input: None,
                review_usage: &ReviewUsage::default(),
                first_edit_reads: 0,
                remaining_requests: 2,
                active_tool_rejection: None,
            },
        )
        .unwrap();
        assert!(context.omitted_tool_exchanges >= 2);
        let prompt = String::from_utf8(result.bytes).unwrap();
        assert!(prompt.contains("\"version_id\":1"));
        assert!(prompt.contains("87 | fn target() {}"));
        assert!(prompt.contains("latest observation"));
        assert!(!prompt.contains("historical preview"));
        let reservation = result.token_reservation.unwrap();
        assert!(reservation.total() <= 18_000);
        assert_eq!(reservation.output_tokens, 6000);
    }

    #[test]
    fn historical_failure_is_bounded_and_only_applies_to_the_same_check_definition() {
        let (mut ledger, mut run, check) = baseline_fixture();
        apply(&mut ledger, &run.id, Event::RunStarted { run: run.clone() });
        let mut failed = verification(&check, &run.baseline, 101);
        failed.result.output = format!("{} original failure", "错".repeat(600));
        observed_tool(&mut ledger, &run.id, failed);
        observed_tool(
            &mut ledger,
            &run.id,
            verification(&check, &run.baseline, 102),
        );
        assert!(historical_baseline_failures(&ledger, &run).is_empty());

        run.task_revision = 2;
        ledger.task.revision = 2;
        let evidence = historical_baseline_failures(&ledger, &run);
        assert_eq!(evidence.len(), 1);
        assert_eq!(
            (
                evidence[0].task_revision,
                evidence[0].event_seq,
                evidence[0].exit_code
            ),
            (1, 4, 101)
        );
        assert_eq!(evidence[0].baseline, &run.baseline);
        assert!(evidence[0].untrusted_log_tail.len() <= 1536);
        assert!(
            evidence[0]
                .untrusted_log_tail
                .ends_with(" original failure")
        );
        assert_eq!(
            crate::completion::missing(&ledger.task, &ledger.history, &run.baseline),
            ["behavior"]
        );

        run.profile = ProfileId::BaselineV4;
        assert_eq!(historical_baseline_failures(&ledger, &run).len(), 1);
        ledger.task.acceptance_criteria[0].kind = Some(crate::task::AcceptanceKind::CargoTest {
            name: "new_contract".into(),
        });
        assert!(historical_baseline_failures(&ledger, &run).is_empty());
        ledger.task.acceptance_criteria[0] = check.clone();
        ledger.task.acceptance_criteria[0].after_write = Some("src/lib.rs".into());
        assert!(historical_baseline_failures(&ledger, &run).is_empty());
        ledger.task.acceptance_criteria[0] = check;
        ledger.task.acceptance_criteria[0]
            .argv
            .push("different".into());
        assert!(historical_baseline_failures(&ledger, &run).is_empty());
    }

    #[test]
    fn historical_failure_requires_authentic_baseline_and_pre_edit_timing() {
        for invalid in [
            "legacy",
            "different baseline",
            "side effects",
            "prior write",
            "prior uncertainty",
            "previous success",
            "wrong run",
        ] {
            let (mut ledger, run, check) = baseline_fixture();
            apply(&mut ledger, &run.id, Event::RunStarted { run: run.clone() });
            let mut failed = verification(&check, &run.baseline, 101);
            let proof = failed.result.verification_evidence.as_mut().unwrap();
            match invalid {
                "legacy" => proof.legacy = true,
                "different baseline" => {
                    proof.before.fingerprint = "other".into();
                    proof.after = Some(proof.before.clone());
                }
                "side effects" => proof.after.as_mut().unwrap().fingerprint = "after".into(),
                "prior write" | "prior uncertainty" => {
                    let mut edit = verification(&check, &run.baseline, 101);
                    edit.intent.effect = Effect::Files(vec![FileChange {
                        path: "src.rs".into(),
                        before: Some("old".into()),
                        after: "new".into(),
                        preserve_displaced: true,
                    }]);
                    edit.result = if invalid == "prior write" {
                        ToolResult::new(ToolStatus::Ok, "written")
                    } else {
                        ToolResult::new(ToolStatus::Uncertain, "write unknown")
                    };
                    observed_tool(&mut ledger, &run.id, edit);
                }
                "previous success" => failed = verification(&check, &run.baseline, 0),
                "wrong run" => {}
                _ => unreachable!(),
            }
            let id = if invalid == "wrong run" {
                "unexpected"
            } else {
                &run.id
            };
            observed_tool(&mut ledger, id, failed);
            assert!(ledger.baseline_failures.is_empty(), "{invalid}");
        }
    }
}
