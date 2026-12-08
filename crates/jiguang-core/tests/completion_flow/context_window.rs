use super::*;
use jiguang_core::{
    context::checkpoint::CheckpointReason,
    model::{InputEstimateMethod, InputTokenEstimate, MessagesThinking, MessagesVendor, Usage},
    model_policy::{
        BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, ModelContextPolicy, OPENAI_ENDPOINT,
    },
    ports::FileReadDigest,
};

struct WithReceipts {
    scripted: RecordingModel,
    usage: Usage,
    calibrate: bool,
    truncated_attempt: Option<usize>,
    context_rejection: Option<usize>,
}

impl ModelAdapter for WithReceipts {
    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.scripted.prepare(request)
    }

    fn estimate_window_input(&self, bytes: &[u8]) -> InputTokenEstimate {
        let request: Value = serde_json::from_slice(bytes).unwrap();
        let items = request["items"].as_array().unwrap();
        let text = serde_json::to_string(items).unwrap();
        InputTokenEstimate {
            tokens: (text.len() as u64).div_ceil(3),
            method: InputEstimateMethod::RenderedInput,
            uncertainty_tokens: 0,
        }
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.calibrate
    }

    async fn next_turn(
        &mut self,
        bytes: Vec<u8>,
        observer: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        if self.context_rejection == Some(self.scripted.requests.len() + 1) {
            self.scripted
                .requests
                .push(serde_json::from_slice(&bytes).unwrap());
            return Err(ModelError::new(
                ModelErrorKind::ContextLimit,
                "Context rejected.",
            ));
        }
        if self.truncated_attempt == Some(self.scripted.requests.len() + 1) {
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            let mut error = ModelError::new(ModelErrorKind::OutputLimit, "Reply was truncated.");
            error.usage = Some(Usage {
                input_tokens: self.usage.input_tokens,
                output_tokens: request["max_output_tokens"].as_u64().unwrap(),
            });
            self.scripted.requests.push(request);
            return Err(error);
        }
        let mut reply = self.scripted.next_turn(bytes, observer).await?;
        reply.usage = Some(self.usage);
        Ok(reply)
    }
}

#[derive(Default)]
struct WorkspaceFixture {
    generation: u64,
    project_guide: Option<&'static str>,
    noise_lines: Option<usize>,
}

impl WorkspaceFixture {
    fn snapshot_now(&self) -> Snapshot {
        Snapshot {
            fingerprint: self.generation.to_string(),
            head: None,
        }
    }
}

impl ToolExecutor for WorkspaceFixture {
    fn project_instructions(&self, _: &WorkControl) -> Result<Option<String>, String> {
        Ok(self.project_guide.map(str::to_owned))
    }

    async fn changes(&mut self, _: &WorkControl) -> Result<Option<Artifact>, String> {
        Ok(None)
    }

    async fn snapshot(&mut self, _: &WorkControl) -> Result<Snapshot, String> {
        Ok(self.snapshot_now())
    }

    fn prepare(&mut self, call: &ToolCall, _: &WorkControl) -> Result<Effect, ToolResult> {
        Ok(match call {
            ToolCall::WriteFile { path, .. } => Effect::Files(vec![FileChange {
                path: path.clone(),
                before: Some("old".into()),
                after: "new".into(),
                preserve_displaced: false,
            }]),
            ToolCall::Verify { .. } => Effect::Command,
            _ => Effect::ReadOnly,
        })
    }

    async fn execute(&mut self, intent: &ToolIntent, _: &WorkControl) -> ToolResult {
        match &intent.call {
            ToolCall::ReadFile { path, .. } => {
                let (digest, text) = if path == "src/main.rs" {
                    ("old", "7 | pub fn needs_fix() {}\n".to_owned())
                } else {
                    (
                        "unrelated",
                        "Unrelated exploration line.\n".repeat(self.noise_lines.unwrap_or(180)),
                    )
                };
                let mut result =
                    ToolResult::new(ToolStatus::Ok, format!("{path} sha256={digest}\n{text}"));
                result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
                result
            }
            ToolCall::WriteFile { .. } => {
                self.generation += 1;
                ToolResult::new(ToolStatus::Ok, "Wrote src/main.rs")
            }
            ToolCall::Verify { criterion_id } => {
                let snapshot = self.snapshot_now();
                let mut result =
                    ToolResult::new(ToolStatus::Ok, "Independent verification passed.");
                result.verification_evidence = Some(Box::new(VerificationEvidence {
                    task_revision: 1,
                    criterion_id: criterion_id.clone(),
                    argv: vec!["check".into()],
                    exit_code: Some(0),
                    before: snapshot.clone(),
                    after: Some(snapshot),
                    no_tests_executed: false,
                    cargo_test: None,
                    isolated_input: None,
                    legacy: false,
                }));
                result
            }
            other => panic!("Unexpected tool {other:?}"),
        }
    }

    fn reconcile(&mut self, _: &ToolIntent) -> ToolResult {
        panic!("The write had already been committed.");
    }
}

fn read(path: &str) -> ModelTurn {
    ModelTurn::tool(ToolCall::ReadFile {
        path: path.into(),
        start_line: None,
        end_line: None,
    })
}

fn fixture_model(turns: impl IntoIterator<Item = ModelTurn>, input_tokens: u64) -> WithReceipts {
    WithReceipts {
        scripted: RecordingModel {
            turns: turns.into_iter().collect(),
            requests: Vec::new(),
        },
        usage: Usage {
            input_tokens,
            output_tokens: 20,
        },
        calibrate: false,
        truncated_attempt: None,
        context_rejection: None,
    }
}

fn sol() -> ModelBinding {
    ModelBinding::Responses {
        model: "gpt-6.2-sol".into(),
        endpoint: OPENAI_ENDPOINT.into(),
        api_key_env: None,
    }
}

async fn execute(
    run: Run,
    ledger: &mut Ledger,
    store: &mut MemoryStore,
    model: &mut WithReceipts,
    tools: &mut impl ToolExecutor,
) -> RunReport {
    run_task(
        ledger,
        store,
        run,
        model,
        tools,
        RunControl {
            work: &WorkControl::default(),
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn cut_keeps_exact_source_and_restores_a_written_task_without_repeating_the_write() {
    write_and_resume(Some(3_600), None, Some(CheckpointReason::ModelWindow)).await;
}

#[tokio::test]
async fn cumulative_token_pressure_preserves_a_write_and_its_verification() {
    write_and_resume(None, Some(3_900), Some(CheckpointReason::TaskTokenBudget)).await;
}

#[tokio::test]
async fn simultaneous_window_and_task_pressure_uses_a_safe_checkpoint() {
    write_and_resume(
        Some(3_600),
        Some(3_900),
        Some(CheckpointReason::ModelWindow),
    )
    .await;
}

#[tokio::test]
async fn sufficient_window_without_a_task_cap_keeps_full_history() {
    write_and_resume(None, None, None).await;
}

async fn write_and_resume(
    window_tokens: Option<u64>,
    task_tokens: Option<u64>,
    expected_reason: Option<CheckpointReason>,
) {
    const RULE: &str = "Preserve API behavior.";
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture {
        project_guide: Some(RULE),
        ..Default::default()
    };
    let binding = sol();
    let policy = ModelContextPolicy::resolve(&binding);
    let budget = Budget {
        model_policy: Some(match window_tokens {
            Some(tokens) => policy.with_configured_window(tokens),
            None => policy,
        }),
        task_tokens,
        output_tokens: 256,
        ..Budget::for_model(&binding)
    };
    let mut run = fixture_run(tools.snapshot_now(), budget.clone());
    run.model = binding.clone();
    let mut model = fixture_model(
        [
            read("src/main.rs"),
            read("noise/one"),
            read("noise/two"),
            read("noise/three"),
            ModelTurn::tool(ToolCall::WriteFile {
                path: "src/main.rs".into(),
                contents: "fixed".into(),
                expected_sha256: Some("old".into()),
            }),
            ModelTurn::NeedsInput {
                message: "Pause after the write.".into(),
            },
        ],
        100,
    );
    let report = execute(run.clone(), &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::NeedsInput, "{}", report.message);
    let first_checkpoint = store.0.iter().find_map(|entry| match &entry.event {
        Event::ContextCheckpointed { checkpoint } => Some((entry.seq, checkpoint.reason)),
        _ => None,
    });
    assert_eq!(first_checkpoint.map(|(_, reason)| reason), expected_reason);
    if let Some((sequence, _)) = first_checkpoint {
        let next = &store.0[sequence as usize];
        assert!(matches!(next.event, Event::ModelStarted { .. }));
    }
    let prompt = model.scripted.requests[4].to_string();
    assert_eq!(
        prompt.contains("context_checkpoint"),
        expected_reason.is_some()
    );
    assert!(prompt.contains("pub fn needs_fix()"), "{prompt}");
    assert!(prompt.contains("Fix src/main.rs"));
    assert_eq!(prompt.matches(RULE).count(), 1);

    let mut ledger = Ledger::replay(store.0.clone()).unwrap();
    let mut resumed = fixture_run(tools.snapshot_now(), budget);
    resumed.id = "resumed-window".into();
    resumed.resumed_from = Some(run.id);
    resumed.model = binding;
    let mut verifier = fixture_model([verify(), done()], 100);
    let report = execute(resumed, &mut ledger, &mut store, &mut verifier, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
    assert_eq!(tools.generation, 1);
    assert!(
        verifier
            .scripted
            .requests
            .iter()
            .all(|request| { request.to_string().matches(RULE).count() == 1 })
    );
    let proof = report.verified_checks[0].evidence.as_ref().unwrap();
    assert_eq!(proof.before.fingerprint, "1");
    if expected_reason.is_some() {
        assert!(
            !verifier.scripted.requests[0]
                .to_string()
                .contains("pub fn needs_fix()")
        );
    }
    if let Some(limit) = task_tokens {
        assert_reserved_within_task(&store, limit, 8);
    }
}

fn assert_reserved_within_task(store: &MemoryStore, limit: u64, expected_requests: usize) {
    let mut accounted = 0;
    let mut requests = 0;
    for entry in &store.0 {
        match &entry.event {
            Event::ModelStarted {
                token_reservation, ..
            } => {
                let reservation = token_reservation.unwrap();
                assert!(accounted + reservation.input.tokens + reservation.output_tokens <= limit);
                requests += 1;
            }
            Event::ModelFinished { usage, .. } => accounted += usage.unwrap().total(),
            _ => {}
        }
    }
    assert_eq!(requests, expected_requests);
    assert_eq!(accounted, expected_requests as u64 * 120);
}

#[tokio::test]
async fn infeasible_budget_does_not_commit_a_speculative_checkpoint() {
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let binding = sol();
    let mut run = fixture_run(
        tools.snapshot_now(),
        Budget {
            task_tokens: Some(2_100),
            output_tokens: 256,
            ..Budget::for_model(&binding)
        },
    );
    run.model = binding;
    let mut model = fixture_model([read("src/main.rs"), read("noise/unavoidable")], 100);
    let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(
        report.outcome,
        RunOutcome::BudgetExhausted,
        "{}",
        report.message
    );
    assert_eq!(tools.generation, 0);
    assert_reserved_within_task(&store, 2_100, 2);
    assert!(
        !store
            .0
            .iter()
            .any(|entry| matches!(entry.event, Event::ContextCheckpointed { .. }))
    );
}

#[tokio::test]
async fn cancellation_after_task_checkpoint_resumes_without_an_extra_reservation() {
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let binding = sol();
    let limit = 3_900;
    let mut run = fixture_run(
        tools.snapshot_now(),
        Budget {
            task_tokens: Some(limit),
            output_tokens: 256,
            ..Budget::for_model(&binding)
        },
    );
    run.model = binding;
    let mut model = fixture_model(
        [
            read("src/main.rs"),
            read("noise/one"),
            read("noise/two"),
            read("noise/three"),
            ModelTurn::tool(ToolCall::WriteFile {
                path: "src/main.rs".into(),
                contents: "fixed".into(),
                expected_sha256: Some("old".into()),
            }),
            verify(),
            done(),
        ],
        100,
    );
    let work = WorkControl::default();
    let report = run_task(
        &mut ledger,
        &mut store,
        run.clone(),
        &mut model,
        &mut tools,
        RunControl {
            work: &work,
            on_event: |entry: &Envelope| {
                if matches!(entry.event, Event::ContextCheckpointed { .. }) {
                    work.cancel.cancel();
                }
            },
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert_eq!(report.outcome, RunOutcome::Cancelled);
    assert_reserved_within_task(&store, limit, 3);

    let interrupted_at = store.0.len();
    let mut ledger = Ledger::replay(store.0.clone()).unwrap();
    let mut resumed = run;
    resumed.resumed_from = Some(resumed.id.clone());
    resumed.id = "resumed-after-checkpoint".into();
    let report = execute(resumed, &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
    assert_eq!(tools.generation, 1);
    assert_reserved_within_task(&store, limit, 7);
    let first_transition = store.0[interrupted_at..]
        .iter()
        .find(|entry| {
            matches!(
                entry.event,
                Event::ModelStarted { .. } | Event::ContextCheckpointed { .. }
            )
        })
        .unwrap();
    assert!(matches!(first_transition.event, Event::ModelStarted { .. }));
    assert!(
        model.scripted.requests[3]
            .to_string()
            .contains("context_checkpoint")
    );
}

#[tokio::test]
async fn a_pending_solution_keeps_output_to_produce_a_tool_call() {
    let mut task = task();
    let mut second_check = task.acceptance_criteria[0].clone();
    second_check.id = "check-2".into();
    task.acceptance_criteria.push(second_check);
    let binding = sol();
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task.clone(), None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let mut run = fixture_run(tools.snapshot_now(), Budget::for_model(&binding));
    run.model = binding;
    run.profile = jiguang_core::profile::ProfileId::BaselineV4;
    let mut model = fixture_model(
        [ModelTurn::NeedsInput {
            message: "capture".into(),
        }],
        100,
    );
    let report = execute(run.clone(), &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::NeedsInput);
    let input_tokens = store
        .0
        .iter()
        .find_map(|entry| match &entry.event {
            Event::ModelStarted {
                token_reservation, ..
            } => Some(token_reservation.unwrap().input.tokens),
            _ => None,
        })
        .unwrap();

    // The same request could physically send a 100-token reply, but it owes a solution action.
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    run.budget.task_tokens = Some(input_tokens + 100);
    let mut model = fixture_model([], 100);
    let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(
        report.outcome,
        RunOutcome::BudgetExhausted,
        "{}",
        report.message
    );
    assert!(report.message.contains("needs 2048 output tokens"));
    assert!(model.scripted.requests.is_empty());
    assert_reserved_within_task(&store, input_tokens + 100, 0);
}

#[tokio::test]
async fn task_budget_is_opt_in_and_carries_usage_over_resume() {
    for task_tokens in [None, Some(250_000)] {
        let mut store = MemoryStore::default();
        let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
        let mut tools = WorkspaceFixture::default();
        let binding = sol();
        let budget = Budget {
            task_tokens,
            output_tokens: 256,
            ..Budget::for_model(&binding)
        };
        let mut run = fixture_run(tools.snapshot_now(), budget.clone());
        run.model = binding.clone();
        let mut model = fixture_model(
            [ModelTurn::NeedsInput {
                message: "pause".into(),
            }],
            230_000,
        );
        let first = execute(run.clone(), &mut ledger, &mut store, &mut model, &mut tools).await;
        assert_eq!(first.outcome, RunOutcome::NeedsInput);
        let mut ledger = Ledger::replay(store.0.clone()).unwrap();
        let mut resumed = fixture_run(tools.snapshot_now(), budget);
        resumed.id = "resumed-metered".into();
        resumed.resumed_from = Some(run.id);
        resumed.model = binding;
        let mut model = fixture_model(
            [ModelTurn::NeedsInput {
                message: "second".into(),
            }],
            30_000,
        );
        let report = execute(resumed, &mut ledger, &mut store, &mut model, &mut tools).await;
        let expected = if task_tokens.is_some() {
            RunOutcome::BudgetExhausted
        } else {
            RunOutcome::NeedsInput
        };
        assert_eq!(report.outcome, expected);
    }
}

fn official_bindings() -> [ModelBinding; 3] {
    [
        sol(),
        ModelBinding::Messages {
            vendor: MessagesVendor::DeepSeek,
            model: "deepseek-flash".into(),
            endpoint: DEEPSEEK_MESSAGES_ENDPOINT.into(),
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        },
        ModelBinding::Messages {
            vendor: MessagesVendor::Anthropic,
            model: "glm-5.4".into(),
            endpoint: BIGMODEL_MESSAGES_ENDPOINT.into(),
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        },
    ]
}

#[tokio::test]
async fn a_large_settled_read_batch_preserves_grounding_under_window_pressure() {
    for binding in official_bindings() {
        for provider_rejects in [false, true] {
            let policy = ModelContextPolicy::resolve(&binding);
            let expected_reason = if provider_rejects {
                CheckpointReason::ProviderContextLimit
            } else {
                CheckpointReason::ModelWindow
            };
            let budget = Budget {
                model_policy: Some(if provider_rejects {
                    policy
                } else {
                    policy.with_configured_window(3_600)
                }),
                output_tokens: 256,
                ..Budget::for_model(&binding)
            };
            let mut store = MemoryStore::default();
            let mut specification = task();
            specification.goal = "Fix src/main.rs without changing its public signature.".into();
            let mut ledger = Ledger::create(&mut store, specification, None).unwrap();
            let mut tools = WorkspaceFixture::default();
            let mut run = fixture_run(tools.snapshot_now(), budget.clone());
            run.model = binding.clone();
            let calls = ["src/main.rs", "noise/1.rs", "noise/2.rs", "noise/3.rs"]
                .into_iter()
                .enumerate()
                .map(|(index, path)| ToolRequest {
                    call: ToolCall::ReadFile {
                        path: path.into(),
                        start_line: Some(1),
                        end_line: Some(100),
                    },
                    provider_call: Some(ProviderCall {
                        call_id: format!("oversized-read-{index}"),
                        name: "read_file".into(),
                        arguments: serde_json::json!({"path":path,"start_line":1,"end_line":100})
                            .to_string(),
                    }),
                })
                .collect();
            let mut model = fixture_model(
                [
                    ModelTurn::ToolBatch { calls },
                    ModelTurn::NeedsInput {
                        message: "Continue from the prior inspection.".into(),
                    },
                ],
                100,
            );
            if provider_rejects {
                model.context_rejection = Some(2);
            }
            let report =
                execute(run.clone(), &mut ledger, &mut store, &mut model, &mut tools).await;
            assert_eq!(
                report.outcome,
                RunOutcome::NeedsInput,
                "{binding:?}: {}",
                report.message
            );
            assert_eq!(ledger.history.len(), 4);
            if provider_rejects {
                let admitted = reservations(&store);
                assert_eq!(admitted.len(), 3);
                assert!(admitted[2].input.tokens < admitted[1].input.tokens);
            }
            assert!(store.0.iter().any(|event| matches!(&event.event,
                Event::ContextCheckpointed { checkpoint } if checkpoint.reason == expected_reason
                    && checkpoint.through_exchange == 4 && checkpoint.native_history_start == 4)));
            let context = model.scripted.requests.last().unwrap().to_string();
            assert!(context.contains("pub fn needs_fix()"), "{context}");
            for exchange in &ledger.history {
                assert!(
                    context.contains(&exchange.intent.execution_id),
                    "Missing receipt in {context}"
                );
            }
            assert!(!context.contains("oversized-read-0"));

            let mut ledger = Ledger::replay(store.0.clone()).unwrap();
            let mut resumed = fixture_run(tools.snapshot_now(), budget);
            resumed.id = "after-read-checkpoint".into();
            resumed.resumed_from = Some(run.id);
            resumed.model = binding.clone();
            let mut model = fixture_model(
                [
                    ModelTurn::tool(ToolCall::WriteFile {
                        path: "src/main.rs".into(),
                        contents: "fixed".into(),
                        expected_sha256: Some("old".into()),
                    }),
                    verify(),
                    done(),
                ],
                100,
            );
            let report = execute(resumed, &mut ledger, &mut store, &mut model, &mut tools).await;
            assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
            assert_eq!(tools.generation, 1);
            assert_eq!(ledger.history.len(), 6);
            assert_eq!(report.verified_checks.len(), 1);
            let first = model.scripted.requests[0].to_string();
            assert!(first.contains("pub fn needs_fix()"));
            assert!(first.contains(&ledger.history[0].intent.execution_id));
        }
    }
}

#[tokio::test]
async fn a_settled_native_write_can_be_replayed_as_a_receipt_without_retiring_its_batch() {
    let marker = "NATIVE_WRITE_BODY_ONLY";
    let contents = marker.repeat(3_000);
    for binding in official_bindings() {
        for (window_tokens, task_tokens, reason) in [
            (Some(16_000), None, Some(CheckpointReason::ModelWindow)),
            (None, Some(16_000), Some(CheckpointReason::TaskTokenBudget)),
            (None, None, None),
        ] {
            let policy = ModelContextPolicy::resolve(&binding);
            let budget = Budget {
                model_policy: Some(window_tokens.map_or_else(
                    || policy.clone(),
                    |tokens| policy.clone().with_configured_window(tokens),
                )),
                task_tokens,
                output_tokens: 256,
                ..Budget::for_model(&binding)
            };
            let mut store = MemoryStore::default();
            let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
            let mut tools = WorkspaceFixture::default();
            let mut run = fixture_run(tools.snapshot_now(), budget.clone());
            run.model = binding.clone();
            let write = ModelTurn::Tool(ToolRequest {
                call: ToolCall::WriteFile {
                    path: "src/main.rs".into(),
                    contents: contents.clone(),
                    expected_sha256: None,
                },
                provider_call: Some(ProviderCall {
                    call_id: "native-write".into(),
                    name: "create_file".into(),
                    arguments: serde_json::json!({"path":"src/main.rs", "contents":contents})
                        .to_string(),
                }),
            });
            let mut model = fixture_model(
                [
                    write,
                    ModelTurn::NeedsInput {
                        message: "Pause after the write.".into(),
                    },
                ],
                100,
            );
            let report =
                execute(run.clone(), &mut ledger, &mut store, &mut model, &mut tools).await;
            assert_eq!(report.outcome, RunOutcome::NeedsInput, "{}", report.message);
            assert_eq!(ledger.history.len(), 1);
            assert!(
                ledger.history[0]
                    .intent
                    .replay
                    .as_ref()
                    .unwrap()
                    .call
                    .arguments
                    .contains(marker)
            );
            let sent = model.scripted.requests[1].to_string();
            assert_eq!(sent.contains(marker), reason.is_none());
            assert!(sent.contains("Wrote src/main.rs"));
            let mut ledger = Ledger::replay(store.0.clone()).unwrap();
            let checkpoints: Vec<_> = store
                .0
                .iter()
                .filter_map(|event| match &event.event {
                    Event::ContextCheckpointed { checkpoint } => Some((
                        checkpoint.through_exchange,
                        checkpoint.native_history_start,
                        checkpoint.reason,
                    )),
                    _ => None,
                })
                .collect();
            assert_eq!(
                checkpoints,
                reason
                    .map(|reason| (0, 1, reason))
                    .into_iter()
                    .collect::<Vec<_>>()
            );

            let mut resumed = fixture_run(tools.snapshot_now(), budget);
            resumed.id = "after-native-receipt".into();
            resumed.resumed_from = Some(run.id);
            resumed.model = binding.clone();
            let mut model = fixture_model([native_verify("verify-after-resume"), done()], 100);
            let report = execute(resumed, &mut ledger, &mut store, &mut model, &mut tools).await;
            assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
            assert_eq!(tools.generation, 1);
            assert_eq!(
                model.scripted.requests[0].to_string().contains(marker),
                reason.is_none()
            );
            assert!(
                model.scripted.requests[1]
                    .to_string()
                    .contains("verify-after-resume")
            );
            assert_eq!(
                report.verified_checks[0]
                    .evidence
                    .as_ref()
                    .unwrap()
                    .before
                    .fingerprint,
                "1"
            );
            if let Some(limit) = task_tokens {
                assert_reserved_within_task(&store, limit, 4);
            }
        }
    }
}

#[tokio::test]
async fn three_official_bindings_accept_requests_above_the_old_transport_cap() {
    for binding in official_bindings() {
        let mut store = MemoryStore::default();
        let mut task = task();
        task.constraints
            .push("Preserve the existing interface. ".repeat(4_000));
        let mut ledger = Ledger::create(&mut store, task, None).unwrap();
        let mut tools = WorkspaceFixture::default();
        let mut run = fixture_run(tools.snapshot_now(), Budget::for_model(&binding));
        run.model = binding;
        let mut model = fixture_model(
            [ModelTurn::NeedsInput {
                message: "End of capture.".into(),
            }],
            45_000,
        );
        let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
        assert_eq!(report.outcome, RunOutcome::NeedsInput, "{}", report.message);
        assert!(
            store
                .0
                .iter()
                .any(|entry| matches!(entry.event, Event::ModelStarted {
            input_bytes, ..
        } if input_bytes > Budget::default().input_bytes))
        );
    }
}

async fn window_calibration_case(
    binding: &ModelBinding,
    window_tokens: Option<u64>,
    metered_input: Option<u64>,
    output_tokens: u64,
    truncated_attempt: Option<usize>,
) -> (MemoryStore, WithReceipts) {
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    task.constraints
        .push("Preserve the existing interface. ".repeat(450));
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let policy = ModelContextPolicy::resolve(binding);
    let budget = Budget {
        model_policy: Some(match window_tokens {
            Some(tokens) => policy.with_configured_window(tokens),
            None => policy,
        }),
        output_tokens,
        ..Budget::for_model(binding)
    };
    assert!(budget.task_tokens.is_none());
    let mut run = fixture_run(tools.snapshot_now(), budget);
    run.model = binding.clone();
    let mut model = fixture_model(
        [
            read("src/main.rs"),
            read("noise/one"),
            read("noise/two"),
            read("noise/three"),
            ModelTurn::tool(ToolCall::WriteFile {
                path: "src/main.rs".into(),
                contents: "fixed".into(),
                expected_sha256: Some("old".into()),
            }),
            verify(),
            done(),
        ],
        metered_input.unwrap_or(3_000),
    );
    model.calibrate = metered_input.is_some();
    model.truncated_attempt = truncated_attempt;
    let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
    assert_eq!(tools.generation, 1);
    assert_eq!(report.verified_checks.len(), 1);
    (store, model)
}

fn reservations(store: &MemoryStore) -> Vec<jiguang_core::model::TokenReservation> {
    store
        .0
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::ModelStarted {
                token_reservation, ..
            } => *token_reservation,
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn soft_window_checkpoint_requires_savings_and_keeps_the_latest_source() {
    for binding in official_bindings() {
        let policy = ModelContextPolicy::resolve(&binding);
        let mut window_tokens = None;
        let mut reference = 0;
        for should_compact in [false, true] {
            let mut tools = WorkspaceFixture {
                noise_lines: Some(560),
                ..WorkspaceFixture::default()
            };
            let budget = Budget {
                model_policy: Some(window_tokens.map_or_else(
                    || policy.clone(),
                    |limit| policy.clone().with_configured_window(limit),
                )),
                output_tokens: 256,
                ..Budget::for_model(&binding)
            };
            let mut store = MemoryStore::default();
            let mut task = task();
            task.goal = "Fix src/main.rs without changing its public signature.".into();
            let mut ledger = Ledger::create(&mut store, task, None).unwrap();
            let mut run = fixture_run(tools.snapshot_now(), budget);
            run.model = binding.clone();
            let noisy_calls = (0..4)
                .map(|index| ToolRequest {
                    call: ToolCall::ReadFile {
                        path: format!("noise/{index}.rs"),
                        start_line: None,
                        end_line: None,
                    },
                    provider_call: None,
                })
                .collect();
            let mut model = fixture_model(
                [
                    ModelTurn::ToolBatch { calls: noisy_calls },
                    read("src/main.rs"),
                    ModelTurn::tool(ToolCall::WriteFile {
                        path: "src/main.rs".into(),
                        contents: "fixed".into(),
                        expected_sha256: Some("old".into()),
                    }),
                    verify(),
                    done(),
                ],
                100,
            );
            let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
            assert_eq!(
                report.outcome,
                RunOutcome::Completed,
                "{binding:?}: {}",
                report.message
            );
            assert_eq!(tools.generation, 1);
            assert_eq!(report.verified_checks.len(), 1);
            let count = store.0.iter().filter(|entry| matches!(&entry.event,
                Event::ContextCheckpointed { checkpoint } if checkpoint.reason == CheckpointReason::SoftModelWindow
            )).count();
            assert_eq!(count, usize::from(should_compact), "{binding:?}");
            let measured = reservations(&store)[2];
            if should_compact {
                assert!(reference - measured.input.tokens >= 8_192);
                let edit_context = model.scripted.requests[2].to_string();
                assert!(edit_context.contains("pub fn needs_fix()"));
                assert!(edit_context.contains(&ledger.history[4].intent.execution_id));
            } else {
                reference = measured.input.tokens;
                window_tokens = Some((measured.input.tokens + measured.output_tokens) * 108 / 100);
            }
        }
    }
}

async fn short_window_transition(
    binding: &ModelBinding,
    window_tokens: Option<u64>,
    actual_input: u64,
    trusts_receipts: bool,
    read_path: &str,
) -> (RunReport, MemoryStore, WithReceipts) {
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    task.constraints
        .push("Preserve the existing interface. ".repeat(450));
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let mut budget = Budget {
        output_tokens: 256,
        ..Budget::for_model(binding)
    };
    if let Some(tokens) = window_tokens {
        budget.model_policy = budget
            .model_policy
            .map(|policy| policy.with_configured_window(tokens));
    }
    let mut run = fixture_run(tools.snapshot_now(), budget);
    run.model = binding.clone();
    let mut model = fixture_model(
        [
            read(read_path),
            ModelTurn::tool(ToolCall::WriteFile {
                path: "src/main.rs".into(),
                contents: "fixed".into(),
                expected_sha256: Some("old".into()),
            }),
            verify(),
            done(),
        ],
        actual_input,
    );
    model.calibrate = trusts_receipts;
    let report = execute(run, &mut ledger, &mut store, &mut model, &mut tools).await;
    (report, store, model)
}

#[tokio::test]
async fn one_nearby_receipt_preserves_source_before_the_first_window_limited_edit() {
    for binding in official_bindings() {
        let (_, baseline, _) =
            short_window_transition(&binding, None, 3_000, false, "src/main.rs").await;
        let baseline = reservations(&baseline);
        let limit = ((baseline[0].input.tokens + 256) * 100).div_ceil(99);
        assert!(baseline[1].input.tokens + 256 + limit / 100 > limit);
        let (report, store, model) =
            short_window_transition(&binding, Some(limit), 3_000, true, "src/main.rs").await;
        assert_eq!(
            report.outcome,
            RunOutcome::Completed,
            "{binding:?}: {}",
            report.message
        );
        let admitted = reservations(&store);
        assert!(matches!(
            admitted[0].input.method,
            InputEstimateMethod::RenderedInput
        ));
        assert!(matches!(
            admitted[1].input.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(admitted[1].input.tokens + admitted[1].output_tokens + limit / 100 <= limit);
        let request = model.scripted.requests[1].to_string();
        assert!(request.contains("pub fn needs_fix()"));
        assert!(!request.contains("context_checkpoint"));
        assert_eq!(report.verified_checks.len(), 1);

        for (actual, supported, path) in [
            (3_000, false, "src/main.rs"),
            (baseline[0].input.tokens + 1, true, "src/main.rs"),
            (3_000, true, "noise/one"),
        ] {
            let (control, _, model) =
                short_window_transition(&binding, Some(limit), actual, supported, path).await;
            assert_eq!(
                control.outcome,
                RunOutcome::Blocked,
                "{binding:?}: {}",
                control.message
            );
            assert_eq!(model.scripted.requests.len(), 1, "{binding:?}, {path}");
        }
    }
}

#[tokio::test]
async fn window_preserves_history_when_a_useful_write_fits_below_preferred_output() {
    for binding in official_bindings() {
        let preferred = Budget::for_model(&binding).output_tokens;
        let (reference, _) = window_calibration_case(&binding, None, None, preferred, None).await;
        let write = reservations(&reference)[4];
        assert!(write.output_tokens > 4_096);
        for room in [4_096, 1_024] {
            let limit = ((write.input.tokens + room) * 100).div_ceil(99);
            let margin = limit / 100;
            let (store, model) =
                window_calibration_case(&binding, Some(limit), None, preferred, None).await;
            let admitted = reservations(&store)[4];
            let request = model.scripted.requests[4].to_string();
            assert!(
                admitted.input.tokens + admitted.output_tokens + margin <= limit,
                "{binding:?}"
            );
            if room == 4_096 {
                assert!(!request.contains("context_checkpoint"), "{binding:?}");
                assert!(request.contains("noise/one"), "{binding:?}");
                assert_eq!(admitted.input.tokens, write.input.tokens, "{binding:?}");
                assert_eq!(admitted.output_tokens, limit - margin - write.input.tokens);
            } else {
                assert!(request.contains("context_checkpoint"), "{binding:?}");
                assert!(admitted.input.tokens < write.input.tokens, "{binding:?}");
                assert!(admitted.output_tokens >= 2_048, "{binding:?}");
            }
        }
    }
}

#[tokio::test]
async fn window_makes_more_output_room_after_a_retained_request_is_truncated() {
    let binding = sol();
    let preferred = Budget::for_model(&binding).output_tokens;
    let (reference, _) = window_calibration_case(&binding, None, None, preferred, None).await;
    let write = reservations(&reference)[4];
    for room in [3_072, 4_096] {
        let limit = ((write.input.tokens + room) * 100).div_ceil(99);
        let (store, model) =
            window_calibration_case(&binding, Some(limit), None, preferred, Some(5)).await;
        let attempts = reservations(&store);
        assert!(
            !model.scripted.requests[4]
                .to_string()
                .contains("context_checkpoint")
        );
        assert!(
            model.scripted.requests[5]
                .to_string()
                .contains("context_checkpoint")
        );
        assert!(attempts[5].output_tokens > attempts[4].output_tokens);
        assert_eq!(
            attempts[5].output_tokens >= attempts[4].output_tokens * 2,
            room == 3_072
        );
        assert!(attempts[5].input.tokens + attempts[5].output_tokens + limit / 100 <= limit);
    }
}

#[tokio::test]
async fn trusted_receipts_avoid_an_early_cut_with_no_cumulative_token_limit() {
    for binding in official_bindings() {
        let (reference, _) = window_calibration_case(&binding, None, Some(3_000), 256, None).await;
        let reference = reservations(&reference);
        let fourth = reference[3].input.tokens;
        let limit = fourth + fourth / 50 + 256;

        for metered_input in [None, Some(5_000)] {
            let (control, model) =
                window_calibration_case(&binding, Some(limit), metered_input, 256, None).await;
            assert!(control.0.iter().any(|entry| matches!(
                &entry.event,
                Event::ContextCheckpointed { checkpoint } if checkpoint.reason == CheckpointReason::ModelWindow
            )));
            assert!(
                model.scripted.requests[4]
                    .to_string()
                    .contains("context_checkpoint")
            );
        }

        let (calibrated, model) =
            window_calibration_case(&binding, Some(limit), Some(3_000), 256, None).await;
        let admitted = reservations(&calibrated);
        assert!(matches!(
            admitted[3].input.method,
            InputEstimateMethod::RenderedInput
        ));
        assert!(matches!(
            admitted[4].input.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        let margin = (limit / 100).min(8192);
        assert!(reference[4].input.tokens + reference[4].output_tokens + margin > limit);
        assert!(admitted[4].input.tokens + admitted[4].output_tokens + margin <= limit);
        assert!(model.scripted.requests[4].to_string().contains("noise/one"));
        assert!(
            !model.scripted.requests[4]
                .to_string()
                .contains("context_checkpoint")
        );
    }
}
