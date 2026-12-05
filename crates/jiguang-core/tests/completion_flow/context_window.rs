use super::*;
use jiguang_core::{
    model::{InputEstimateMethod, InputTokenEstimate, Usage},
    model_policy::{ModelContextPolicy, OPENAI_ENDPOINT},
    ports::FileReadDigest,
};

struct WithReceipts {
    scripted: RecordingModel,
    usage: Usage,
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
        }
    }

    async fn next_turn(
        &mut self,
        bytes: Vec<u8>,
        observer: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let mut reply = self.scripted.next_turn(bytes, observer).await?;
        reply.usage = Some(self.usage);
        Ok(reply)
    }
}

#[derive(Default)]
struct WorkspaceFixture {
    generation: u64,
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
                    ("unrelated", "Unrelated exploration line.\n".repeat(180))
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
    let mut store = MemoryStore::default();
    let mut task = task();
    task.goal = "Fix src/main.rs".into();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut tools = WorkspaceFixture::default();
    let binding = sol();
    let budget = Budget {
        model_policy: Some(ModelContextPolicy::resolve(&binding).with_configured_window(3_600)),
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
    let first_checkpoint = store
        .0
        .iter()
        .find(|entry| matches!(entry.event, Event::ContextCheckpointed { .. }))
        .unwrap();
    let next = &store.0[first_checkpoint.seq as usize];
    assert!(matches!(next.event, Event::ModelStarted { .. }));
    let prompt = model.scripted.requests[4].to_string();
    assert!(prompt.contains("context_checkpoint"), "{prompt}");
    assert!(prompt.contains("pub fn needs_fix()"), "{prompt}");
    assert!(prompt.contains("Fix src/main.rs"));

    let mut ledger = Ledger::replay(store.0.clone()).unwrap();
    let mut resumed = fixture_run(tools.snapshot_now(), budget);
    resumed.id = "resumed-window".into();
    resumed.resumed_from = Some(run.id);
    resumed.model = binding;
    let mut verifier = fixture_model([verify(), done()], 100);
    let report = execute(resumed, &mut ledger, &mut store, &mut verifier, &mut tools).await;
    assert_eq!(report.outcome, RunOutcome::Completed, "{}", report.message);
    assert_eq!(tools.generation, 1);
    let proof = report.verified_checks[0].evidence.as_ref().unwrap();
    assert_eq!(proof.before.fingerprint, "1");
    assert!(
        !verifier.scripted.requests[0]
            .to_string()
            .contains("pub fn needs_fix()")
    );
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

#[tokio::test]
async fn three_official_bindings_accept_requests_above_the_old_transport_cap() {
    use jiguang_core::{
        model::{MessagesThinking, MessagesVendor},
        model_policy::{BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT},
    };

    let bindings = [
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
    ];
    for binding in bindings {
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
