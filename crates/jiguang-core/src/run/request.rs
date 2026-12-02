use crate::{
    context::{Context, ObservedCheck, PromptItem},
    event::Ledger,
    model::{ModelAdapter, ModelErrorKind, ReplayScope, TokenReservation},
    ports::{Effect, Snapshot},
};

use super::{Run, RunOutcome};

pub(super) fn changed_paths(ledger: &Ledger) -> Vec<String> {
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
    if !run.profile.shows_check_history() {
        return Vec::new();
    }
    ledger
        .task
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| {
            ledger
                .history
                .iter()
                .rev()
                .filter_map(|exchange| exchange.result.verification_evidence.as_deref())
                .find_map(|evidence| {
                    let exit_code = evidence.exit_code?;
                    (evidence.criterion_id == criterion.id
                        && evidence.task_revision == run.task_revision)
                        .then_some(ObservedCheck {
                            criterion_id: &criterion.id,
                            exit_code,
                            matches_run_baseline: evidence.before == run.baseline
                                && evidence.after.as_ref() == Some(&run.baseline),
                            matches_workspace: evidence.before == *workspace
                                && evidence.after.as_ref() == Some(workspace),
                        })
                })
        })
        .collect()
}

pub(super) struct PreparedRequest {
    pub(super) bytes: Vec<u8>,
    pub(super) completion_only: bool,
    pub(super) token_reservation: Option<TokenReservation>,
}

enum RequestLimit {
    Bytes { preserves_prefix: bool },
    Tokens { estimated: u64, minimum_output: u64 },
}

impl RequestLimit {
    fn outcome(self, context: &Context<'_>, remaining_tokens: u64) -> (RunOutcome, String) {
        match self {
            Self::Bytes { preserves_prefix } => {
                let message = if preserves_prefix {
                    "context_limit: the signed request prefix and current context exceed the input budget. Resume with a larger input budget or select another model configuration."
                } else if context.recovery_start.is_some() {
                    "context_limit: the required recovery and task context exceed the input budget. Resume with a larger input budget."
                } else {
                    "context_limit: required context exceeds the input budget."
                };
                (RunOutcome::Blocked, message.into())
            }
            Self::Tokens {
                estimated,
                minimum_output,
            } => (
                RunOutcome::BudgetExhausted,
                format!(
                    "Token budget has {remaining_tokens} remaining. Required context is estimated at {estimated} input tokens and needs {minimum_output} output tokens."
                ),
            ),
        }
    }
}

pub(super) fn prepare_request(
    context: &mut Context<'_>,
    scope: ReplayScope<'_>,
    model: &impl ModelAdapter,
    input_bytes: usize,
    remaining_tokens: u64,
    output_budget: u64,
) -> Result<PreparedRequest, (RunOutcome, String)> {
    let preferred_output = output_budget.min(remaining_tokens);
    let mut output_tokens = preferred_output;
    let mut completion_only = false;
    let preserves_request_prefix = model.preserves_request_prefix();
    loop {
        let input = if completion_only {
            context.completion_request(output_tokens)
        } else {
            context.request(scope, output_tokens, preserves_request_prefix)
        };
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
        let limit = if bytes.len() > input_bytes {
            RequestLimit::Bytes { preserves_prefix }
        } else {
            let Some(input) = model.estimate_input_tokens(&bytes) else {
                return Ok(PreparedRequest {
                    bytes,
                    completion_only,
                    token_reservation: None,
                });
            };
            let affordable_output = remaining_tokens.saturating_sub(input.tokens);
            if prefer_compact_closeout(
                context,
                completion_only,
                preserves_prefix,
                output_tokens > affordable_output,
            ) {
                // Preserve output room for deciding whether the verified work meets the goal.
                completion_only = true;
                continue;
            }
            let minimum_output = preferred_output.clamp(1, if completion_only { 32 } else { 16 });
            if affordable_output >= minimum_output {
                if output_tokens > affordable_output {
                    output_tokens = affordable_output;
                    continue;
                }
                return Ok(PreparedRequest {
                    bytes,
                    completion_only,
                    token_reservation: Some(TokenReservation {
                        input,
                        output_tokens,
                    }),
                });
            }
            RequestLimit::Tokens {
                estimated: input.tokens,
                minimum_output,
            }
        };
        // Both limits shrink the same semantic request and reset the output allowance.
        if !context.reduce_request(&mut completion_only, preserves_prefix) {
            return Err(limit.outcome(context, remaining_tokens));
        }
        output_tokens = preferred_output;
    }
}

fn prefer_compact_closeout(
    context: &Context<'_>,
    completion_only: bool,
    preserves_prefix: bool,
    output_would_shrink: bool,
) -> bool {
    output_would_shrink
        && !completion_only
        && !preserves_prefix
        && context.can_use_completion_only()
}
