use std::{collections::VecDeque, future, time::Duration};

use jiguang_core::{
    context::{ModelRequest, PromptItem},
    event::{BatchStop, Envelope, Event, Ledger},
    model::{
        InputEstimateMethod, InputTokenEstimate, ModelAdapter, ModelBinding, ModelError,
        ModelErrorKind::{self, *},
        ModelReply, ModelTurn, ReplayRef, Usage,
    },
    ports::{PlannedTool, ToolCall, ToolStatus, WorkControl},
    profile::ProfileId,
    run::{Budget, Run, RunControl, RunOutcome, RunReport, run_task},
};
use tokio::time::{Instant, sleep};

use super::{Fixture, MemoryStore, done, fixture_run, native_verify, task, verify};

#[derive(Default)]
struct Script {
    steps: VecDeque<Step>,
    requests: Vec<String>,
    estimate: Option<u64>,
    prepare_error: Option<ModelErrorKind>,
    history_bytes: usize,
    signed: bool,
    calibrate: bool,
}

enum Step {
    Return(Result<ModelReply, ModelError>),
    Wait,
}

fn error(kind: ModelErrorKind, message: &str, tokens: Option<u64>) -> Step {
    Step::Return(Err(ModelError {
        kind,
        message: message.into(),
        usage: tokens.map(usage),
        retry_after_ms: None,
    }))
}

fn reply(turn: ModelTurn, tokens: Option<u64>) -> Step {
    Step::Return(Ok(ModelReply {
        turn,
        usage: tokens.map(usage),
        assistant_replay: None,
    }))
}

fn usage(input_tokens: u64) -> Usage {
    Usage {
        input_tokens,
        output_tokens: 0,
    }
}

impl Script {
    fn new(steps: impl IntoIterator<Item = Step>) -> Self {
        Self {
            steps: steps.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl ModelAdapter for Script {
    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        if let Some(kind) = self.prepare_error {
            return Err(ModelError::new(kind, "prepare failed"));
        }
        let mut bytes = serde_json::to_vec(request).unwrap();
        // An oversized history item makes the effective byte cap observable.
        if request.items.iter().any(|item| {
            matches!(
                item,
                PromptItem::Observation(_) | PromptItem::AssistantReplay(_)
            )
        }) {
            bytes.resize(bytes.len() + self.history_bytes, b' ');
        }
        Ok(bytes)
    }

    fn preserves_request_prefix(&self) -> bool {
        self.signed
    }

    fn estimate_input_tokens(&self, _: &[u8]) -> Option<InputTokenEstimate> {
        self.estimate.map(|tokens| InputTokenEstimate {
            tokens,
            method: InputEstimateMethod::EncodedBytes,
        })
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.calibrate
    }

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        self.requests.push(String::from_utf8(prepared).unwrap());
        match self.steps.pop_front().expect("unexpected model call") {
            Step::Return(result) => result,
            Step::Wait => future::pending().await,
        }
    }
}

struct Harness {
    run: Run,
    store: MemoryStore,
    ledger: Ledger,
    tools: Fixture,
    work: WorkControl,
}

impl Harness {
    fn new(budget: Budget) -> Self {
        let tools = Fixture {
            generation: 0,
            results: VecDeque::new(),
        };
        let mut store = MemoryStore::default();
        let ledger = Ledger::create(&mut store, task(), None).unwrap();
        Self {
            run: fixture_run(tools.current_snapshot(), budget),
            store,
            ledger,
            tools,
            work: WorkControl {
                cancel: Default::default(),
                deadline: None,
            },
        }
    }

    async fn run(&mut self, model: &mut Script) -> RunReport {
        let report = run_task(
            &mut self.ledger,
            &mut self.store,
            self.run.clone(),
            model,
            &mut self.tools,
            RunControl {
                work: &self.work,
                on_event: |_: &Envelope| {},
                on_text: |_: &str| {},
            },
        )
        .await
        .unwrap();
        let events = self.store.0.iter().filter_map(|event| {
            (event.run_id.as_deref() == Some(self.run.id.as_str())).then_some(&event.event)
        });
        let attempts: Vec<_> = events
            .filter(|event| {
                matches!(
                    event,
                    Event::ModelStarted { .. } | Event::ModelFinished { .. }
                )
            })
            .collect();
        assert_eq!(attempts.len(), model.requests.len() * 2);
        assert_eq!(report.steps as usize, model.requests.len());
        for (index, pair) in attempts.chunks_exact(2).enumerate() {
            assert!(
                matches!(pair[0], Event::ModelStarted { attempt, input_bytes, .. }
                if *attempt == index as u64 + 1 && *input_bytes == model.requests[index].len())
            );
            assert!(matches!(pair[1], Event::ModelFinished { .. }));
        }
        let restored = Ledger::replay(self.store.0.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(restored.report.unwrap()).unwrap(),
            serde_json::to_value(&report).unwrap(),
        );
        report
    }

    fn events(&self) -> Vec<&Event> {
        self.store.0.iter().map(|entry| &entry.event).collect()
    }
}

#[tokio::test]
async fn measured_receipts_admit_a_regular_request_without_increasing_the_run_budget() {
    let mut fixture = Harness::new(Budget {
        tokens: 9100,
        output_tokens: 600,
        ..Budget::default()
    });
    fixture.tools.results.extend([ToolStatus::Ok; 3]);
    let reads = ["entry", "parser", "output"].into_iter().map(|query| {
        reply(
            ModelTurn::tool(ToolCall::Search {
                query: query.into(),
                path: None,
            }),
            Some(500),
        )
    });
    let tail = reply(
        ModelTurn::NeedsInput {
            message: "Proof turn".into(),
        },
        Some(500),
    );
    let mut model = Script::new(reads.chain([tail]));
    model.estimate = Some(8000);
    model.calibrate = true;
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::NeedsInput);
    assert_eq!(report.known_tokens, 2000);
    assert_eq!(report.token_budget_overrun, 0);
    assert_eq!(model.requests.len(), 4);
    assert!(model.requests[3].contains(r#""max_output_tokens":600"#));
    let reservations: Vec<_> = fixture
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::ModelStarted {
                token_reservation, ..
            } => *token_reservation,
            _ => None,
        })
        .collect();
    assert!(
        reservations[..3]
            .iter()
            .all(|r| matches!(r.input.method, InputEstimateMethod::EncodedBytes))
    );
    assert!(matches!(
        reservations[3].input.method,
        InputEstimateMethod::ReceiptCalibrated
    ));
    assert!(reservations[3].input.tokens + reservations[3].output_tokens <= 7600);
}

#[tokio::test]
async fn compatible_resumes_rebuild_input_calibration_from_measured_events() {
    let mut fixture = Harness::new(Budget {
        steps: 1,
        tokens: 8_600,
        output_tokens: 600,
        ..Budget::default()
    });
    for step in 0..9 {
        if step > 0 {
            let serialized = serde_json::to_vec(&fixture.store.0).unwrap();
            fixture.ledger = Ledger::replay(serde_json::from_slice(&serialized).unwrap()).unwrap();
            fixture.run.resumed_from = Some(std::mem::replace(
                &mut fixture.run.id,
                format!("resume-{step}"),
            ));
        }
        if step == 3 {
            fixture.run.budget.tokens = 8_400;
        }
        if step == 8 {
            fixture.run.model = ModelBinding::Fake {
                script: "different-binding".into(),
            };
        }
        let receipt = (step != 4).then_some(500);
        let turn = ModelTurn::NeedsInput {
            message: "Pause between processes".into(),
        };
        let mut model = Script::new([reply(turn, receipt)]);
        model.estimate = Some(8_000);
        model.calibrate = true;
        let report = fixture.run(&mut model).await;
        assert_eq!(report.outcome, RunOutcome::NeedsInput);
        let reservation = fixture
            .events()
            .into_iter()
            .rev()
            .find_map(|event| match event {
                Event::ModelStarted {
                    token_reservation, ..
                } => *token_reservation,
                _ => None,
            })
            .unwrap();
        if (3..=4).contains(&step) {
            assert!(matches!(
                reservation.input.method,
                InputEstimateMethod::ReceiptCalibrated
            ));
            assert_eq!(reservation.output_tokens, 600);
        } else {
            assert!(matches!(
                reservation.input.method,
                InputEstimateMethod::EncodedBytes
            ));
        }
        if step == 4 {
            assert_eq!(
                report.estimated_tokens,
                reservation.input.tokens + reservation.output_tokens
            );
        }
    }
}

#[tokio::test]
async fn resumes_the_last_invalid_reply_feedback_only_on_the_same_snapshot() {
    let mut fixture = Harness::new(Budget {
        steps: 1,
        ..Budget::default()
    });
    let marker = "Use the actual invocation shown in the verified source.";
    for (index, changed) in [false, false, true].into_iter().enumerate() {
        if index > 0 {
            fixture.ledger = Ledger::replay(
                serde_json::from_value(serde_json::to_value(&fixture.store.0).unwrap()).unwrap(),
            )
            .unwrap();
            fixture.run.resumed_from = Some(std::mem::replace(
                &mut fixture.run.id,
                format!("retry-{index}"),
            ));
        }
        if changed {
            fixture.tools.generation += 1;
            fixture.run.baseline = fixture.tools.current_snapshot();
        }
        let mut model = Script::new([error(InvalidOutput, marker, Some(100))]);
        let report = fixture.run(&mut model).await;
        assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
        assert_eq!(model.requests[0].contains(marker), index == 1);
    }
}

#[tokio::test]
async fn verified_closeout_is_selected_before_clamping_the_output() {
    let mut fixture = Harness::new(Budget {
        tokens: 200,
        output_tokens: 100,
        ..Budget::default()
    });
    fixture.run.model = ModelBinding::Messages {
        vendor: jiguang_core::model::MessagesVendor::DeepSeek,
        model: "deepseek-flash".into(),
        endpoint: "https://fixture.invalid".into(),
        api_key_env: None,
        thinking: jiguang_core::model::MessagesThinking::Enabled,
    };
    fixture.run.profile = ProfileId::DeepSeekFlashMessagesV7;
    fixture.tools.results.push_back(ToolStatus::Ok);
    let mut model = Script::new([
        reply(verify(), Some(40)),
        reply(
            ModelTurn::Finish {
                message: r#"{"outcome":"finish","message":"Verified."}"#.into(),
            },
            Some(40),
        ),
    ]);
    model.estimate = Some(127);
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!(report.verified_checks.len(), 1);
    assert!(model.requests[1].contains(r#""kind":"verified_closeout""#));
    assert!(model.requests[1].contains(r#""max_output_tokens":33"#));
}

#[tokio::test]
async fn context_shrink_survives_a_successful_reply() {
    let mut fixture = Harness::new(Budget {
        input_bytes: 96_000,
        ..Budget::default()
    });
    fixture.tools.results.extend([ToolStatus::Error; 2]);
    let mut model = Script::new([
        reply(verify(), None),
        error(ContextLimit, "first", None),
        reply(verify(), None),
        error(ContextLimit, "second", None),
    ]);
    model.history_bytes = 12_001;
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.message, "context_limit: second");
    assert_eq!(report.tools, 2);
    let rejected = model.requests[1].len();
    assert!(rejected > model.history_bytes && rejected < 48_000);
    let retry_cap = rejected - rejected.div_ceil(4);
    assert!(model.requests[2].len() <= retry_cap);
    let after_success = &model.requests[3];
    assert!(after_success.len() <= retry_cap);
    assert!(after_success.contains(r#""omitted_tool_exchanges":2"#));
}

#[tokio::test(start_paused = true)]
async fn context_shrink_preserves_the_retry_count_and_feedback() {
    let mut fixture = Harness::new(Budget::default());
    fixture.tools.results.push_back(ToolStatus::Error);
    let mut model = Script::new([
        reply(verify(), None),
        error(Retryable, "first", None),
        error(ContextLimit, "shrink", None),
        error(Retryable, "second", None),
        error(Retryable, "third", None),
    ]);
    model.history_bytes = 12_001;
    let start = Instant::now();
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Failed);
    assert_eq!(report.message, "third");
    assert!(model.requests[3].contains("Previous model attempt failed: first"));
    assert!(model.requests[4].contains("Previous model attempt failed: second"));
    assert_eq!(start.elapsed(), Duration::from_millis(750));
}

#[tokio::test(start_paused = true)]
async fn a_rejected_finish_still_resets_the_model_retry_count() {
    let mut fixture = Harness::new(Budget::default());
    fixture.run.model = ModelBinding::DeepSeek {
        model: "deepseek-v4-pro".into(),
        endpoint: "https://fixture.invalid".into(),
        api_key_env: None,
    };
    fixture.run.profile = ProfileId::DeepSeekV4ProV1;
    let mut model = Script::new([
        error(Retryable, "temporary", None),
        error(InvalidOutput, "malformed", None),
        reply(done(), None),
        error(Timeout, "timeout", None),
        error(Retryable, "retry", None),
        error(Retryable, "terminal", None),
    ]);
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Failed);
    assert_eq!(report.message, "terminal");
    assert!(model.requests[2].contains(
        "Previous model attempt failed: malformed Re-read the tool schema. For root discovery, call list_files with {}."
    ));
    assert!(model.requests[3].contains("Completion rejected."));
    assert!(model.requests[4].contains("Previous model attempt failed: timeout"));
    assert!(!model.requests[4].contains("Re-read the tool schema."));
    assert_eq!(
        fixture
            .events()
            .iter()
            .filter(|event| { matches!(event, Event::CompletionEvaluated { .. }) })
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn invalid_output_preserves_reported_usage_and_recovery_context() {
    let mut fixture = Harness::new(Budget {
        output_tokens: 32,
        ..Budget::default()
    });
    // Resume an accepted batch that was interrupted before any tool could start.
    fixture
        .ledger
        .record(
            &mut fixture.store,
            Event::ToolBatchAccepted {
                batch_id: "interrupted".into(),
                calls: vec![PlannedTool {
                    execution_id: "unstarted".into(),
                    call: ToolCall::ReadFile {
                        path: "fixture.rs".into(),
                        start_line: None,
                        end_line: None,
                    },
                    replay: None,
                }],
                assistant_replay: None,
            },
            &mut |_| {},
        )
        .unwrap();
    let mut model = Script::new([
        reply(ModelTurn::ToolBatch { calls: vec![] }, Some(15)),
        error(Permanent, "end", None),
    ]);
    model.estimate = Some(20);
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Failed);
    assert_eq!(
        (
            report.known_tokens,
            report.estimated_tokens,
            report.unmeasured_requests
        ),
        (15, 52, 1)
    );
    assert!(model.requests[1].contains("Use the recovered tool history below."));
    assert!(fixture.events().iter().any(|event| {
        matches!(event, Event::ModelFinished { usage: Some(recorded), error: Some(model_error), .. }
            if *recorded == usage(15) && model_error.kind == InvalidOutput
                && model_error.usage == Some(usage(15))
                && model_error.message == "Model returned an empty or oversized tool batch.")
    }));
}

#[tokio::test(start_paused = true)]
async fn hard_overrun_stops_dispatch_and_exact_usage_allows_the_tool() {
    for (step, expected, message, overrun, accepted) in [
        (
            reply(verify(), Some(110)),
            RunOutcome::BudgetExhausted,
            "Reported usage exceeded the token budget by 10.",
            10,
            false,
        ),
        (
            error(ReplayUnavailable, "replay", Some(110)),
            RunOutcome::BudgetExhausted,
            "Reported usage exceeded the token budget by 10.",
            10,
            false,
        ),
        (
            reply(verify(), Some(100)),
            RunOutcome::BudgetExhausted,
            "Task token budget exhausted. 0 tokens remain, below the 16-token request minimum.",
            0,
            true,
        ),
        (
            error(Permanent, "terminal", Some(100)),
            RunOutcome::Failed,
            "terminal",
            0,
            false,
        ),
    ] {
        let mut fixture = Harness::new(Budget {
            tokens: 100,
            output_tokens: 32,
            ..Budget::default()
        });
        if accepted {
            fixture.tools.results.push_back(ToolStatus::Ok);
        }
        let report = fixture.run(&mut Script::new([step])).await;
        assert_eq!(
            (
                report.outcome,
                report.message.as_str(),
                report.token_budget_overrun
            ),
            (expected, message, overrun)
        );
        assert_eq!(report.known_tokens, 100 + overrun);
        assert_eq!(report.tools, u64::from(accepted));
        assert_eq!(report.verified_checks.len(), usize::from(accepted));
        let events = fixture.events();
        assert_eq!(
            events
                .iter()
                .any(|event| matches!(event, Event::ToolBatchAccepted { .. })),
            accepted
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            Event::ToolBatchSkipped {
                reason: BatchStop::BudgetExhausted,
                ..
            }
        )));
    }
}

#[tokio::test(start_paused = true)]
async fn reserved_usage_exhausts_the_next_round_without_a_hard_overrun() {
    let mut fixture = Harness::new(Budget {
        tokens: 100,
        output_tokens: 32,
        ..Budget::default()
    });
    let mut model = Script::new([error(Retryable, "temporary", None)]);
    model.estimate = Some(58);
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
    assert_eq!(
        report.message,
        "Task token budget exhausted. 10 tokens remain, below the 16-token request minimum."
    );
    assert_eq!(
        (
            report.estimated_tokens,
            report.unmeasured_requests,
            report.token_budget_overrun
        ),
        (90, 1, 0)
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_distinguishes_an_in_flight_request_from_backoff() {
    for (step, expected_kind, message) in [
        (Step::Wait, Cancelled, "Model request cancelled."),
        (
            error(Retryable, "temporary", None),
            Retryable,
            "Run cancelled.",
        ),
    ] {
        let mut fixture = Harness::new(Budget {
            output_tokens: 32,
            ..Budget::default()
        });
        let cancel = fixture.work.cancel.clone();
        let cancellation = tokio::spawn(async move {
            sleep(Duration::from_millis(10)).await;
            cancel.cancel();
        });
        let mut model = Script::new([step]);
        model.estimate = Some(20);
        let report = fixture.run(&mut model).await;
        cancellation.await.unwrap();
        assert_eq!(report.outcome, RunOutcome::Cancelled);
        assert_eq!(report.message, message);
        assert_eq!(
            (report.estimated_tokens, report.unmeasured_requests),
            (52, 1)
        );
        assert!(fixture.events().iter().any(|event| {
            matches!(event, Event::ModelFinished { usage: None, error: Some(error), .. }
                if error.kind == expected_kind)
        }));
    }
}

#[tokio::test(start_paused = true)]
async fn deadline_caps_backoff_and_settles_an_exhausted_request_timeout() {
    let mut fixture = Harness::new(Budget::default());
    let start = Instant::now();
    fixture.work.deadline = Some(start + Duration::from_millis(100));
    let report = fixture
        .run(&mut Script::new([error(Retryable, "temporary", None)]))
        .await;
    assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
    assert_eq!(report.message, "Run time budget exhausted.");
    assert_eq!(start.elapsed(), Duration::from_millis(100));

    let mut fixture = Harness::new(Budget {
        seconds: 2,
        output_tokens: 32,
        ..Budget::default()
    });
    let mut model = Script::new([
        error(Timeout, "first", None),
        error(Timeout, "second", None),
        Step::Wait,
    ]);
    model.estimate = Some(20);
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
    assert_eq!(report.message, "Run time budget exhausted.");
    assert_eq!(
        (report.estimated_tokens, report.unmeasured_requests),
        (156, 3)
    );
    assert!(fixture.events().iter().any(|event| {
        matches!(event, Event::ModelFinished { usage: None, error: Some(error), .. }
            if error.kind == Timeout && error.message == "Model request timed out.")
    }));
}

#[tokio::test(start_paused = true)]
async fn provider_retry_waits_within_budget_and_can_be_cancelled() {
    for (cancel_after, expected) in [
        (None, RunOutcome::NeedsInput),
        (Some(Duration::from_secs(1)), RunOutcome::Cancelled),
    ] {
        let mut fixture = Harness::new(Budget::default());
        let start = Instant::now();
        if let Some(wait) = cancel_after {
            let cancel = fixture.work.cancel.clone();
            tokio::spawn(async move {
                sleep(wait).await;
                cancel.cancel();
            });
        }
        let mut model = Script::new([
            Step::Return(Err(
                ModelError::new(Retryable, "limited").with_retry_after_ms(Some(3000))
            )),
            reply(
                ModelTurn::NeedsInput {
                    message: "next".into(),
                },
                None,
            ),
        ]);
        let report = fixture.run(&mut model).await;
        assert_eq!(report.outcome, expected);
        assert_eq!(
            start.elapsed(),
            cancel_after.unwrap_or(Duration::from_secs(3))
        );
        assert_eq!(report.steps, if cancel_after.is_some() { 1 } else { 2 });
        assert_eq!(report.tools, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn provider_retry_is_skipped_when_the_run_cannot_make_another_request() {
    for (steps, message) in [
        (
            1,
            "Model request limit reached (1/1). 200000 task-budget tokens remain.",
        ),
        (
            2,
            "Provider retry delay exceeds the remaining run time budget.",
        ),
    ] {
        let mut fixture = Harness::new(Budget {
            steps,
            seconds: 1,
            ..Budget::default()
        });
        let start = Instant::now();
        let mut model = Script::new([Step::Return(Err(
            ModelError::new(Retryable, "limited").with_retry_after_ms(Some(u64::MAX))
        ))]);
        let report = fixture.run(&mut model).await;
        assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
        assert_eq!(report.message, message);
        assert_eq!(report.steps, 1);
        assert_eq!(report.unmeasured_requests, 1);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}

#[tokio::test(start_paused = true)]
async fn step_limit_is_only_used_when_the_failure_returns_to_the_loop() {
    for (steps, kind, expected, message) in [
        (
            2,
            Retryable,
            RunOutcome::BudgetExhausted,
            "Model request limit reached (2/2). 200000 task-budget tokens remain.",
        ),
        (3, Retryable, RunOutcome::Failed, "last"),
        (1, Permanent, RunOutcome::Failed, "last"),
        (1, ReplayUnavailable, RunOutcome::Blocked, "last"),
    ] {
        let mut fixture = Harness::new(Budget {
            steps,
            ..Budget::default()
        });
        let mut model = Script::new(
            (1..steps)
                .map(|_| error(Retryable, "previous", None))
                .chain([error(kind, "last", None)]),
        );
        let report = fixture.run(&mut model).await;
        assert_eq!(report.steps, steps);
        assert_eq!(report.outcome, expected);
        assert_eq!(report.message, message);
    }
}

#[tokio::test]
async fn preparation_errors_do_not_start_or_retry_a_model_call() {
    for (kind, expected) in [
        (ContextLimit, RunOutcome::Failed),
        (ReplayUnavailable, RunOutcome::Blocked),
    ] {
        let mut fixture = Harness::new(Budget::default());
        let mut model = Script {
            prepare_error: Some(kind),
            ..Script::default()
        };
        let report = fixture.run(&mut model).await;
        assert_eq!(report.outcome, expected);
        assert_eq!(report.message, "prepare failed");
        assert_eq!(report.steps, 0);
    }
}

#[tokio::test]
async fn a_signed_prefix_that_no_longer_fits_blocks_before_the_next_call() {
    let mut fixture = Harness::new(Budget {
        input_bytes: 24_000,
        ..Budget::default()
    });
    fixture.tools.results.push_back(ToolStatus::Error);
    let mut model = Script::new([
        Step::Return(Ok(ModelReply {
            turn: native_verify("signed-check"),
            usage: None,
            assistant_replay: Some(ReplayRef("fixture-signature".into())),
        })),
        error(ContextLimit, "service limit", None),
    ]);
    model.signed = true;
    model.history_bytes = 12_001;
    let report = fixture.run(&mut model).await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    let rejected_bytes = model.requests[1].len();
    let cap = 12_000.min(rejected_bytes - rejected_bytes.div_ceil(4));
    assert_eq!(
        report.message,
        format!(
            "input_byte_limit ({cap} bytes): The signed request prefix and current context exceed this limit. Resume with a larger input budget or select another model configuration."
        )
    );
    assert_eq!(report.steps, 2);
    assert!(model.requests[1].contains("fixture-signature"));
}
