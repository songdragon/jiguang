use crate::{
    context::{Context, ObservedCheck, PreEditFailure, PromptItem, RepeatedFailure},
    event::Ledger,
    model::{ModelAdapter, ModelErrorKind, ReplayScope, TokenReservation},
    ports::{Effect, Snapshot, ToolCall, ToolExchange, ToolStatus},
    profile::ProfileId,
    task::AcceptanceCriterion,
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
    let show_repeated_failures = run.profile == ProfileId::OpenAiResponsesV2;
    let prior_edits = if show_repeated_failures || run.profile == ProfileId::DeepSeekFlashMessagesV7
    {
        pre_edit_history(&ledger.history)
    } else {
        &[]
    };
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
                            failure_before_first_recorded_edit: first_failure(
                                prior_edits,
                                criterion,
                                run.task_revision,
                            ),
                            repeated_failure: if show_repeated_failures && exit_code != 0 {
                                repeated_failure(
                                    &ledger.history,
                                    criterion,
                                    run.task_revision,
                                    workspace,
                                    exit_code,
                                )
                            } else {
                                None
                            },
                        })
                })
        })
        .collect()
}

fn pre_edit_history(history: &[ToolExchange]) -> &[ToolExchange] {
    let end = history.iter().position(may_change_workspace);
    &history[..end.unwrap_or(history.len())]
}

fn may_change_workspace(entry: &ToolExchange) -> bool {
    match entry.result.status {
        ToolStatus::Skipped => return false,
        ToolStatus::Uncertain => return true,
        _ => {}
    }
    match &entry.intent.effect {
        Effect::ReadOnly => false,
        Effect::Files(changes) => changes
            .iter()
            .any(|change| change.before.as_deref() != Some(change.after.as_str())),
        Effect::Command => entry
            .result
            .verification_evidence
            .as_ref()
            .is_none_or(|proof| proof.after.as_ref() != Some(&proof.before)),
    }
}

fn repeated_failure<'a>(
    history: &'a [ToolExchange],
    criterion: &AcceptanceCriterion,
    revision: u64,
    current: &Snapshot,
    exit_code: i32,
) -> Option<RepeatedFailure<'a>> {
    let mut failed = history.iter().rev()
        .take_while(|entry| !may_change_workspace(entry))
        .filter(|entry| entry.result.status != ToolStatus::Skipped
            && matches!(&entry.intent.call, ToolCall::Verify{criterion_id} if *criterion_id == criterion.id))
        .take_while(|entry| entry.result.status == ToolStatus::Error
            && entry.intent.effect == Effect::Command
            && entry.result.verification_evidence.as_deref().is_some_and(|proof| {
                !proof.legacy
                    && proof.criterion_id == criterion.id && proof.task_revision == revision
                    && proof.argv == criterion.argv && proof.exit_code == Some(exit_code)
                    && proof.before == *current && proof.after.as_ref() == Some(current)
            }));
    let latest = &failed.next()?.result.output;
    let attempts = 1 + failed.count();
    if attempts < 2 {
        return None;
    }
    let mut start = latest.len().saturating_sub(640);
    while !latest.is_char_boundary(start) {
        start += 1;
    }
    Some(RepeatedFailure {
        attempts,
        latest_untrusted_log_tail: &latest[start..],
    })
}

fn first_failure<'a>(
    history: &'a [ToolExchange],
    criterion: &AcceptanceCriterion,
    task_revision: u64,
) -> Option<PreEditFailure<'a>> {
    history.iter().find_map(|entry| {
        let proof = entry.result.verification_evidence.as_deref()?;
        let code = proof.exit_code.filter(|code| *code != 0)?;
        (entry.result.status == ToolStatus::Error
            && entry.intent.effect == Effect::Command
            && matches!(&entry.intent.call, ToolCall::Verify { criterion_id } if *criterion_id == criterion.id)
            && proof.criterion_id == criterion.id
            && proof.task_revision == task_revision
            && proof.argv == criterion.argv
            && proof.after.as_ref() == Some(&proof.before))
            .then_some(PreEditFailure { exit_code: code, workspace_fingerprint: &proof.before.fingerprint })
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::{Envelope, Event},
        model::ModelBinding,
        ports::{FileChange, ToolIntent, ToolResult, VerificationEvidence},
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
    fn only_gpt_v2_projects_repeated_failure_without_replacing_check_evidence() {
        let check = AcceptanceCriterion {
            id: "quality".into(),
            requirement: "Pass quality checks".into(),
            argv: vec!["fixture".into()],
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
            acknowledge_uncertain: false,
        };
        let gpt = serde_json::to_value(&observed_checks(&ledger, &run, &snapshot)[0]).unwrap();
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
    }

    #[test]
    fn last_success_and_pre_edit_failure_survive_resume_as_distinct_evidence() {
        let check = AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Reproduce and repair".into(),
            argv: vec!["fixture".into()],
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
}
