//! Freeze source evidence and tool choices once. Each iteration projects a
//! candidate and meters its actual encoding before committing any reduction.
use super::*;
use crate::context::{SourceWindow, VerificationEdits};
mod admission;
mod catalog;
mod project;
mod reduction;
use catalog::Catalog;
use project::Projection;
type Stop = (RunOutcome, String);
type Mode<'a> = RequestMode<'a, 'a>;

struct Evidence<'a> {
    current_failures: Vec<serde_json::Value>,
    cli_contract: Option<serde_json::Value>,
    review_assertion: Option<RegressionAssertion<'a>>,
    retained_review: Option<RetainedReviewEvidence>,
    repair_without_inspection: Option<RepairView<'a>>,
    review: Option<&'a ContractReview>,
    review_repair: Option<&'a ReviewRepair<'a>>,
    focused_description: Option<&'a ContractReview>,
    runtime_repair: bool,
    verification_windows: Vec<SourceWindow>,
    verification_edit: bool,
}
struct Policy<'a> {
    scope: ReplayScope<'a>,
    limits: RequestLimits<'a>,
    original_history: &'a [ToolExchange],
    original_omitted: usize,
    source: (&'a [ToolExchange], usize),
    recovery: Option<(&'a str, &'a [ToolExchange])>,
    adaptive: bool,
    preserve_output: bool,
    preserves_request_prefix: bool,
    preferred_output: u64,
    review_near_limit: bool,
    first_edit: bool,
    expand_first_edit: bool,
    budgeted_discovery: bool,
    first_action: Option<FirstAction>,
}
struct Candidate<'a> {
    policy: Policy<'a>,
    catalog: Catalog<'a>,
    evidence: &'a Evidence<'a>,
    mode: Mode<'a>,
    repair: Option<&'a RepairView<'a>>,
    verification_repair: Option<Mode<'a>>,
    full_after_verification: Option<Mode<'a>>,
    output_tokens: u64,
    offer_support_read: bool,
    review_source: Option<SourceView<'a>>,
    narrow_review_source: Option<SourceView<'a>>,
    focused_review_repair: bool,
    through: Option<usize>,
    native_boundary: usize,
    checkpoint_source_bytes: usize,
    checkpoint_reason: Option<CheckpointReason>,
}

pub(super) fn prepare_candidate(
    context: &mut Context<'_>,
    repair: Option<&RepairView<'_>>,
    review: Option<&ContractReview>,
    review_repair: Option<&ReviewRepair<'_>>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    limits: RequestLimits<'_>,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let policy = Policy::new(context, scope, model, limits);
    let evidence = Evidence::collect(context, &policy, repair, review, review_repair);
    let mut candidate = Candidate::new(context, policy, &evidence, repair)?;
    loop {
        let projection = candidate.project(context)?;
        let bytes = model.prepare(&projection.input).map_err(|error| {
            let outcome = if error.kind == ModelErrorKind::ReplayUnavailable {
                RunOutcome::Blocked
            } else {
                RunOutcome::Failed
            };
            (outcome, error.message)
        })?;
        match candidate.admit(context, model, projection, bytes) {
            Ok(prepared) => return Ok(prepared),
            Err(adjustment) => candidate.adjust(context, adjustment)?,
        }
    }
}

fn first_action(
    context: &Context<'_>,
    first_edit: bool,
    first_edit_reads: u8,
    bounded_prepared_edit: bool,
) -> Option<FirstAction> {
    (first_edit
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
    })
}

impl<'a> Policy<'a> {
    fn new(
        context: &Context<'a>,
        scope: ReplayScope<'a>,
        model: &impl ModelAdapter,
        limits: RequestLimits<'a>,
    ) -> Self {
        let RequestLimits {
            remaining_tokens,
            output_budget,
            first_edit_reads,
            active_tool_rejection,
            ..
        } = limits;
        let original_history = context.history;
        let original_omitted = context.omitted_tool_exchanges;
        let recovery = active_tool_rejection.and_then(|id| {
            context
                .history
                .chunk_by(crate::context::same_batch)
                .rfind(|batch| batch[0].intent.batch_id.as_deref() == Some(id))
                .map(|batch| (id, batch))
        });
        let adaptive = context.profile == ProfileId::Adaptive;
        let preserve_output = !model.request_policy().is_legacy();
        let preferred_output = if preserve_output {
            output_budget
        } else {
            output_budget.min(remaining_tokens)
        };
        let preserves_request_prefix = model.preserves_request_prefix();
        let first_edit = !adaptive && !preserves_request_prefix && context.can_focus_first_edit();
        let bounded_prepared_edit = context.profile == ProfileId::DeepSeekFlashMessagesV19
            && context.has_prepared_first_edit_source();

        let first_action =
            first_action(context, first_edit, first_edit_reads, bounded_prepared_edit);
        let budgeted_discovery = matches!(
            context.profile,
            crate::profile::ProfileId::DeepSeekFlashMessagesV17
                | crate::profile::ProfileId::DeepSeekFlashMessagesV18
                | crate::profile::ProfileId::DeepSeekFlashMessagesV19
        );
        let expand_first_edit = context.profile == ProfileId::DeepSeekFlashMessagesV19
            && (matches!(first_action, Some(FirstAction::InspectVisible))
                || (bounded_prepared_edit && matches!(first_action, Some(FirstAction::Edit))));
        let review_near_limit = remaining_tokens < output_budget.saturating_mul(2);

        Self {
            source: context.source_history(),
            scope,
            limits,
            original_history,
            original_omitted,
            recovery,
            adaptive,
            preserve_output,
            preserves_request_prefix,
            preferred_output,
            review_near_limit,
            first_edit,
            expand_first_edit,
            budgeted_discovery,
            first_action,
        }
    }
}
impl<'a> Evidence<'a> {
    fn collect(
        context: &Context<'a>,
        policy: &Policy<'_>,
        repair: Option<&RepairView<'a>>,
        review: Option<&'a ContractReview>,
        review_repair: Option<&'a ReviewRepair<'a>>,
    ) -> Self {
        let adaptive = policy.adaptive;
        let preserves_request_prefix = policy.preserves_request_prefix;
        let repair_without_inspection = repair.and_then(RepairView::without_sibling_inspection);
        let review_assertion = review
            .filter(|_| context.profile.uses_version_id())
            .and_then(|review| review.regression_assertion(context.task, context.history));
        let cli_contract = (!adaptive && !preserves_request_prefix)
            .then(|| context.cli_contract_evidence())
            .flatten();
        let current_failures =
            if !adaptive && !preserves_request_prefix && context.recovery_start.is_none() {
                context.current_failures()
            } else {
                Vec::new()
            };
        let runtime_repair = context.located_runtime_failure(&current_failures).is_some();
        let verification_windows = context.verification_windows(&current_failures);
        // The solution workflow must be able to inspect counterevidence and replace
        // an invalid plan even when the diagnostic already identifies editable source.
        let verification_edit = !context.profile.uses_solution()
            && context.verification_edit_ready(&verification_windows);
        let retained_review = review.and_then(|review| review.retained_evidence(context.history));
        let focused_description = review.filter(|review| {
            !preserves_request_prefix
                && context.profile == ProfileId::DeepSeekFlashMessagesV19
                && context.has_named_tool_description(review)
        });

        Self {
            review,
            review_repair,
            review_assertion,
            retained_review,
            focused_description,
            cli_contract,
            current_failures,
            runtime_repair,
            verification_edit,
            verification_windows,
            repair_without_inspection,
        }
    }
    fn cli_paths(&self) -> (Option<&str>, Option<&str>) {
        let cli_contract = &self.cli_contract;
        let cli_dependency_path = cli_contract
            .as_ref()
            .and_then(|facts| facts["first_dependency_edit"].as_str());
        let wiring_path = cli_contract.as_ref().and_then(|facts| {
            (facts["wire_completed_dependency"] == true)
                .then(|| facts["dependency_method"]["path"].as_str())
                .flatten()
        });

        (cli_dependency_path, wiring_path)
    }
    fn dependency(&self) -> Option<CliDependencyEdit> {
        let (cli_dependency_path, wiring_path) = self.cli_paths();
        cli_dependency_path
            .map(|path| CliDependencyEdit::Implement(path.to_owned()))
            .or_else(|| wiring_path.map(|path| CliDependencyEdit::Wire(path.to_owned())))
    }
}

impl<'a> Candidate<'a> {
    fn new(
        context: &Context<'a>,
        policy: Policy<'a>,
        evidence: &'a Evidence<'a>,
        repair: Option<&'a RepairView<'a>>,
    ) -> Result<Self, Stop> {
        let remaining_requests = policy.limits.remaining_requests;
        let repair_without_inspection = &evidence.repair_without_inspection;
        let review_repair = evidence.review_repair;
        let repair = if remaining_requests <= 1 {
            repair_without_inspection.as_ref().or(repair)
        } else {
            repair
        };
        let verification_repair =
            (!evidence.current_failures.is_empty()).then_some(RequestMode::VerificationRepair {
                failures: &evidence.current_failures,
                edit_ready: evidence.verification_edit,
            });
        let review_source = review_repair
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
        let narrow_review_source =
            review_source
                .as_ref()
                .zip(review_repair)
                .and_then(|(view, repair)| {
                    view.named_rust_test(&repair.finding.message)
                        .or_else(|| view.single_rust_test())
                });

        let catalog = Catalog::new(context, &policy, evidence);
        let mut candidate = Self {
            output_tokens: policy.preferred_output,
            offer_support_read: catalog.offer_support_read,
            through: policy.limits.checkpoint_through,
            native_boundary: policy.limits.native_history_start,
            checkpoint_reason: None,
            checkpoint_source_bytes: CHECKPOINT_SOURCE_BYTES,
            mode: RequestMode::Full {
                tighten_source_view: false,
            },
            full_after_verification: None,
            policy,
            evidence,
            catalog,
            repair,
            verification_repair,
            review_source,
            narrow_review_source,
            focused_review_repair: false,
        };
        candidate.mode = candidate.initial_mode(context)?;
        Ok(candidate)
    }
    fn initial_mode(&mut self, context: &Context<'_>) -> Result<Mode<'a>, Stop> {
        let e = self.evidence;
        if let Some(repair) = e.review_repair {
            return Ok(RequestMode::ReviewRepair(repair));
        }
        if let Some(review) = e.review {
            if let Some(assertion) = &e.review_assertion {
                return Ok(RequestMode::ReviewAssertion(assertion));
            }
            if let Some(evidence) = &e.retained_review {
                return Ok(RequestMode::RetainedReview(review, evidence));
            }
            if e.focused_description.is_some() {
                return Ok(RequestMode::CompactNamedReview(review));
            }
            return RequestMode::initial_contract_review(
                review,
                self.policy.review_near_limit,
                self.policy.limits.remaining_requests == 1 || context.remaining_tool_calls == 0,
            );
        }
        if e.runtime_repair
            && let Some(mode) = self.verification_repair.take()
        {
            return Ok(mode);
        }
        Ok(self.edit_mode(context))
    }

    fn edit_mode(&mut self, context: &Context<'_>) -> Mode<'a> {
        let cli_contract = &self.evidence.cli_contract;
        if let Some(view) = self.repair {
            if view.is_assertion() && context.can_use_completion_only() {
                return RequestMode::AssertionCloseout;
            }
            if let Some(evidence) = cli_contract
                && evidence["wire_completed_dependency"] == true
            {
                return RequestMode::CliContract(evidence);
            }
            if !view.awaiting_assertion_edit() || view.awaiting_registered_edit() {
                return RequestMode::Repair(view);
            }
        }
        if let Some(evidence) = cli_contract {
            return RequestMode::CliContract(evidence);
        }
        if !self.policy.adaptive
            && !self.policy.preserves_request_prefix
            && context.regression_ready()
        {
            return RequestMode::CompactDelivery {
                example_limit: None,
            };
        }
        self.default_mode(context)
    }
    fn default_mode(&mut self, context: &Context<'_>) -> Mode<'a> {
        let Policy {
            adaptive,
            first_edit,
            expand_first_edit,
            preserves_request_prefix,
            review_near_limit,
            ..
        } = self.policy;
        let current_failures = &self.evidence.current_failures;
        let verification_edit = self.evidence.verification_edit;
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
            && let Some(projected) = self.verification_repair.take()
        {
            // A larger discovery prompt is not useful when the next action is already an edit.
            self.full_after_verification = (!verification_edit).then_some(full);
            projected
        } else {
            full
        }
    }
    fn window_cut(&self) -> Option<usize> {
        self.through.filter(|_| {
            matches!(self.mode, RequestMode::Full { .. })
                || (self.policy.preserve_output && !self.policy.preserves_request_prefix)
        })
    }
}

/// Only the reduction phase mutates the next attempt.
enum Adjustment<'a> {
    Cut(usize, CheckpointReason),
    RemoveRead,
    Switch(Mode<'a>),
    Output(u64),
    Limit {
        limit: RequestLimit,
        preserves_prefix: bool,
        native_write: bool,
    },
    Stop(Stop),
}
