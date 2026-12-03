use std::time::Duration;

use crate::model::{ModelError, ModelErrorKind};

use super::RunOutcome;

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum FailureAction {
    ShrinkInput {
        next_input_bytes: usize,
    },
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
    input_bytes: usize,
    initial_input_bytes: usize,
    request_bytes: usize,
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
        ContextLimit if input_bytes == initial_input_bytes => FailureAction::ShrinkInput {
            // The configured cap may be much larger than the rejected request.
            next_input_bytes: (input_bytes / 2).min(request_bytes - request_bytes.div_ceil(4)),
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
                decide_model_failure(error, 100, 100, 100, 0, ""),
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
                        100,
                        100,
                        100,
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
                decide_model_failure(
                    ModelError::new(kind, "detail"),
                    100,
                    100,
                    100,
                    2,
                    " Use valid arguments."
                ),
                FailureAction::Stop {
                    outcome: RunOutcome::Failed,
                    message: "detail".into()
                },
            );
        }
    }

    #[test]
    fn context_limit_shrinks_the_initial_cap_even_after_retry_exhaustion() {
        assert_eq!(
            decide_model_failure(ModelError::new(ContextLimit, "detail"), 101, 101, 81, 2, ""),
            FailureAction::ShrinkInput {
                next_input_bytes: 50
            },
        );
        assert_eq!(
            decide_model_failure(ModelError::new(ContextLimit, "detail"), 50, 101, 47, 0, ""),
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
                decide_model_failure(ModelError::new(kind, "detail"), 100, 100, 100, 0, ""),
                FailureAction::Stop {
                    outcome,
                    message: "detail".into()
                },
            );
        }
    }
}
