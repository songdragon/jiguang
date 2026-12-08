use std::time::Duration;

use crate::{
    event::ContextLimitRecovery,
    model::{ModelError, ModelErrorKind},
};

use super::RunOutcome;

pub(super) fn context_retry_input_cap(configured_cap: usize, rejected_input_bytes: usize) -> usize {
    // The configured cap may be much larger than the rejected request.
    (configured_cap / 2).min(rejected_input_bytes - rejected_input_bytes.div_ceil(4))
}

pub(super) struct ContextRetry {
    pub(super) byte_cap: usize,
    pub(super) byte_ceiling: Option<usize>,
    pub(super) rejected_input_tokens: Option<u64>,
}

impl ContextRetry {
    fn new(cap: usize, rejected_bytes: usize, rejected_tokens: Option<u64>) -> Self {
        match rejected_tokens {
            Some(tokens) => Self {
                byte_cap: cap,
                byte_ceiling: None,
                rejected_input_tokens: Some(tokens),
            },
            None => Self {
                byte_cap: context_retry_input_cap(cap, rejected_bytes),
                byte_ceiling: Some(rejected_bytes.saturating_sub(1)),
                rejected_input_tokens: None,
            },
        }
    }

    pub(super) fn pending(
        recovery: Option<&ContextLimitRecovery>,
        cap: usize,
    ) -> Result<Option<Self>, String> {
        match recovery {
            Some(ContextLimitRecovery::Retry {
                rejected_input_bytes,
                rejected_input_tokens,
            }) => Ok(Some(Self::new(
                cap,
                *rejected_input_bytes,
                *rejected_input_tokens,
            ))),
            Some(ContextLimitRecovery::Blocked { message }) => Err(message.clone()),
            Some(ContextLimitRecovery::InFlight) => Err(
                "context_limit: The recovery request was started but has no recorded result."
                    .into(),
            ),
            None => Ok(None),
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum FailureAction {
    Retry {
        next_retry_count: u64,
        backoff: Duration,
        feedback: String,
    },
    Stop {
        outcome: RunOutcome,
        message: String,
    },
}

/// Classify a model failure after recording and checking its token usage.
pub(super) fn decide_model_failure(
    error: ModelError,
    retry_count: u64,
    invalid_output_hint: &str,
) -> FailureAction {
    use ModelErrorKind::{
        Cancelled, ContextLimit, InvalidOutput, OutputLimit, Permanent, ReplayUnavailable,
        Retryable, Timeout,
    };

    let ModelError {
        kind,
        message,
        retry_after_ms,
        ..
    } = error;
    match kind {
        Cancelled => FailureAction::Stop {
            outcome: RunOutcome::Cancelled,
            message,
        },
        ReplayUnavailable => FailureAction::Stop {
            outcome: RunOutcome::Blocked,
            message,
        },
        ContextLimit => FailureAction::Stop {
            outcome: RunOutcome::Blocked,
            message: format!("context_limit: {message}"),
        },
        Retryable | InvalidOutput | OutputLimit | Timeout if retry_count < 2 => {
            let next_retry_count = retry_count + 1;
            let hint = if kind == InvalidOutput {
                invalid_output_hint
            } else {
                ""
            };
            FailureAction::Retry {
                next_retry_count,
                backoff: Duration::from_millis(
                    (250 * next_retry_count).max(retry_after_ms.unwrap_or_default()),
                ),
                feedback: format!("Previous model attempt failed: {message}{hint}"),
            }
        }
        Permanent | Retryable | InvalidOutput | OutputLimit | Timeout => FailureAction::Stop {
            outcome: RunOutcome::Failed,
            message,
        },
    }
}

pub(super) fn retry_delay(
    backoff: Duration,
    provider_delay_ms: Option<u64>,
    remaining_time: Duration,
    can_attempt_again: bool,
) -> Result<Option<Duration>, &'static str> {
    if let Some(delay) = provider_delay_ms {
        if !can_attempt_again {
            return Ok(None);
        }
        if Duration::from_millis(delay) >= remaining_time {
            return Err("Provider retry delay exceeds the remaining run time budget.");
        }
    }
    Ok(Some(backoff.min(remaining_time)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModelErrorKind::{
        Cancelled, ContextLimit, InvalidOutput, Permanent, ReplayUnavailable, Retryable, Timeout,
    };

    #[test]
    fn provider_delay_extends_local_backoff_and_old_errors_still_replay() {
        let old = r#"{"kind":"retryable","message":"limited","usage":null}"#;
        let restored: ModelError = serde_json::from_str(old).unwrap();
        assert_eq!(restored.retry_after_ms, None);
        assert_eq!(serde_json::to_string(&restored).unwrap(), old);
        for (hint, expected) in [(100, 250), (2000, 2000)] {
            let error = restored.clone().with_retry_after_ms(Some(hint));
            let stored = serde_json::to_string(&error).unwrap();
            assert_eq!(serde_json::from_str::<ModelError>(&stored).unwrap(), error);
            assert_eq!(
                decide_model_failure(error, 0, ""),
                FailureAction::Retry {
                    next_retry_count: 1,
                    backoff: Duration::from_millis(expected),
                    feedback: "Previous model attempt failed: limited".into(),
                }
            );
        }
    }

    #[test]
    fn retryable_errors_use_two_backoffs_and_only_invalid_output_gets_the_hint() {
        for (kind, feedback) in [
            (Retryable, "Previous model attempt failed: detail"),
            (
                InvalidOutput,
                "Previous model attempt failed: detail Use valid arguments.",
            ),
            (Timeout, "Previous model attempt failed: detail"),
        ] {
            for (retry_count, backoff) in [(0, 250), (1, 500)] {
                assert_eq!(
                    decide_model_failure(
                        ModelError::new(kind, "detail"),
                        retry_count,
                        " Use valid arguments."
                    ),
                    FailureAction::Retry {
                        next_retry_count: retry_count + 1,
                        backoff: Duration::from_millis(backoff),
                        feedback: feedback.into(),
                    },
                );
            }
            assert_eq!(
                decide_model_failure(ModelError::new(kind, "detail"), 2, " Use valid arguments."),
                FailureAction::Stop {
                    outcome: RunOutcome::Failed,
                    message: "detail".into()
                },
            );
        }
    }

    #[test]
    fn context_retry_keeps_transport_cap_when_estimate_exists() {
        let token_retry = ContextRetry::new(101, 81, Some(78));
        assert_eq!(token_retry.byte_cap, 101);
        assert_eq!(token_retry.byte_ceiling, None);
        assert_eq!(token_retry.rejected_input_tokens, Some(78));
        let old_retry = ContextRetry::new(101, 81, None);
        assert_eq!(old_retry.byte_cap, 50);
        assert_eq!(old_retry.byte_ceiling, Some(80));
        assert_eq!(
            decide_model_failure(ModelError::new(ContextLimit, "detail"), 0, ""),
            FailureAction::Stop {
                outcome: RunOutcome::Blocked,
                message: "context_limit: detail".into()
            },
        );
    }

    #[test]
    fn terminal_errors_keep_their_original_message() {
        for (kind, outcome) in [
            (Cancelled, RunOutcome::Cancelled),
            (ReplayUnavailable, RunOutcome::Blocked),
            (Permanent, RunOutcome::Failed),
        ] {
            assert_eq!(
                decide_model_failure(ModelError::new(kind, "detail"), 0, ""),
                FailureAction::Stop {
                    outcome,
                    message: "detail".into()
                },
            );
        }
    }
}
