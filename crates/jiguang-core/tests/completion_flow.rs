use std::collections::VecDeque;

use jiguang_core::{
    completion,
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{
        ModelAdapter, ModelBinding, ModelError, ModelErrorKind, ModelReply, ModelTurn,
        ProviderCall, ToolRequest,
    },
    ports::{
        Artifact, Effect, FileChange, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult,
        ToolStatus, VerificationEvidence, WorkControl,
    },
    run::{Budget, Run, RunControl, RunOutcome, RunReport, run_task},
    task::{AcceptanceCriterion, Task},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

#[path = "completion_flow/context_window.rs"]
mod context_window;
#[path = "completion_flow/early_checks.rs"]
mod early_checks;
#[path = "completion_flow/model_failures.rs"]
mod model_failures;

#[derive(Default)]
struct MemoryStore(Vec<Envelope>);

impl EventStore for MemoryStore {
    fn append(
        &mut self,
        task_id: &str,
        version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        assert_eq!(version, self.0.len() as u64);
        let entry = Envelope {
            schema_version: 1,
            task_id: task_id.into(),
            seq: version + 1,
            at_ms: 0,
            run_id: run_id.map(str::to_owned),
            event: event.clone(),
        };
        self.0.push(entry.clone());
        Ok(entry)
    }

    fn read(&self, _: &str, after: u64) -> Result<Vec<Envelope>, String> {
        Ok(self.0[after as usize..].to_vec())
    }
}

struct RecordingModel {
    turns: VecDeque<ModelTurn>,
    requests: Vec<Value>,
}

impl ModelAdapter for RecordingModel {
    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        Ok(serde_json::to_vec(request).unwrap())
    }

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        self.requests
            .push(serde_json::from_slice(&prepared).unwrap());
        let turn = self
            .turns
            .pop_front()
            .ok_or_else(|| ModelError::new(ModelErrorKind::Permanent, "No response left"))?;
        Ok(ModelReply {
            turn,
            usage: None,
            assistant_replay: None,
        })
    }
}

struct Fixture {
    generation: u64,
    results: VecDeque<ToolStatus>,
}

impl Fixture {
    fn current_snapshot(&self) -> Snapshot {
        Snapshot {
            fingerprint: self.generation.to_string(),
            head: None,
        }
    }
}

impl ToolExecutor for Fixture {
    async fn changes(&mut self, _: &WorkControl) -> Result<Option<Artifact>, String> {
        Ok(None)
    }

    async fn review_changes(&mut self, _: &WorkControl) -> Result<String, String> {
        Ok(format!("working-tree generation {}", self.generation))
    }

    async fn snapshot(&mut self, _: &WorkControl) -> Result<Snapshot, String> {
        Ok(self.current_snapshot())
    }

    fn prepare(&mut self, call: &ToolCall, _: &WorkControl) -> Result<Effect, ToolResult> {
        Ok(match call {
            ToolCall::Verify { .. } => Effect::Command,
            ToolCall::WriteFile {
                path,
                contents,
                expected_sha256,
            } => Effect::Files(vec![FileChange {
                path: path.clone(),
                before: expected_sha256.clone(),
                after: contents.clone(),
                preserve_displaced: false,
            }]),
            _ => Effect::ReadOnly,
        })
    }

    async fn execute(&mut self, intent: &ToolIntent, _: &WorkControl) -> ToolResult {
        let status = self.results.pop_front().expect("unexpected tool execution");
        let mut result = ToolResult::new(status, "Fixture observation.");
        match &intent.call {
            ToolCall::WriteFile { .. } if status == ToolStatus::Ok => self.generation += 1,
            ToolCall::Verify { criterion_id }
                if matches!(status, ToolStatus::Ok | ToolStatus::Error) =>
            {
                let snapshot = self.current_snapshot();
                result.verification_evidence = Some(Box::new(VerificationEvidence {
                    task_revision: 1,
                    criterion_id: criterion_id.clone(),
                    argv: vec!["check".into()],
                    exit_code: Some(i32::from(status != ToolStatus::Ok)),
                    before: snapshot.clone(),
                    after: Some(snapshot),
                    no_tests_executed: false,
                    legacy: false,
                }));
            }
            _ => {}
        }
        result
    }

    fn reconcile(&mut self, _: &ToolIntent) -> ToolResult {
        panic!("unexpected reconciliation")
    }
}

fn task() -> Task {
    Task {
        id: "test-task".into(),
        revision: 1,
        goal: "Fix the fixture".into(),
        constraints: vec![],
        acceptance_criteria: vec![AcceptanceCriterion {
            id: "check-1".into(),
            requirement: "The fixture passes verification".into(),
            argv: vec!["check".into()],
            kind: None,
            after_write: None,
        }],
        allowed_commands: vec![],
    }
}

fn verify() -> ModelTurn {
    ModelTurn::tool(ToolCall::Verify {
        criterion_id: "check-1".into(),
    })
}

fn native_verify(id: &str) -> ModelTurn {
    ModelTurn::Tool(ToolRequest {
        call: ToolCall::Verify {
            criterion_id: "check-1".into(),
        },
        provider_call: Some(ProviderCall {
            call_id: id.into(),
            name: "verify".into(),
            arguments: r#"{"criterion_id":"check-1"}"#.into(),
        }),
    })
}

fn done() -> ModelTurn {
    ModelTurn::Finish {
        message: "Done".into(),
    }
}

#[tokio::test]
async fn contract_review_can_repair_and_verify_on_a_new_snapshot() {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
    let mut tools = Fixture {
        generation: 0,
        results: [ToolStatus::Ok, ToolStatus::Ok, ToolStatus::Ok].into(),
    };
    let mut run = fixture_run(tools.current_snapshot(), Budget::default());
    run.review_before_completion = true;
    let fix = ModelTurn::tool(ToolCall::WriteFile {
        path: "fixture.rs".into(),
        contents: "corrected".into(),
        expected_sha256: None,
    });
    let mut model = RecordingModel {
        turns: [verify(), fix, done()].into(),
        requests: Vec::new(),
    };
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl::default(),
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert_eq!(report.outcome, RunOutcome::Completed);
    let proof = report.verified_checks[0].evidence.as_ref().unwrap();
    assert_eq!(proof.before.fingerprint, "1");
    for (request, generation) in [(1, 0), (2, 1)] {
        let prompt = model.requests[request].to_string();
        assert!(prompt.contains("Fix the fixture"));
        assert!(prompt.contains(&format!("working-tree generation {generation}")));
        assert!(prompt.contains("concrete counterexample"));
    }
    let audit_requests: Vec<_> = store
        .0
        .iter()
        .filter_map(|event| match &event.event {
            Event::ModelStarted {
                attempt,
                contract_review: true,
                ..
            } => Some(*attempt),
            _ => None,
        })
        .collect();
    assert_eq!(audit_requests, [2, 3]);
}

#[tokio::test]
async fn contract_review_does_not_complete_when_the_request_limit_prevents_review() {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task(), None).unwrap();
    let mut tools = Fixture {
        generation: 0,
        results: [ToolStatus::Ok].into(),
    };
    let budget = Budget {
        steps: 1,
        ..Budget::default()
    };
    let mut run = fixture_run(tools.current_snapshot(), budget);
    run.review_before_completion = true;
    let mut model = RecordingModel {
        turns: [verify()].into(),
        requests: Vec::new(),
    };
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl::default(),
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert!(report.missing_criteria.is_empty());
    assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
    assert!(report.message.contains("Model request limit reached (1/1)"));
    assert!(report.message.contains("200000 task-budget tokens remain"));
}

#[tokio::test]
async fn replays_legacy_single_tool_verification_with_snapshot_evidence() {
    let original_task = task();
    let mut events = vec![Envelope {
        schema_version: 1,
        task_id: original_task.id.clone(),
        seq: 1,
        at_ms: 0,
        run_id: None,
        event: Event::TaskCreated {
            task: original_task.clone(),
            initial_run_settings: None,
        },
    }];
    let (report, _, _) = replay_with(
        original_task,
        [verify(), done()],
        [ToolStatus::Ok],
        Budget::default(),
        &CancellationToken::new(),
        |event| {
            let mut legacy = event.clone();
            match &mut legacy.event {
                Event::ToolBatchAccepted { .. } => return,
                Event::ToolStarted { intent } => intent.batch_id = None,
                Event::ToolFinished { result, .. } => {
                    result.verification = result.verification_evidence.take().unwrap().after;
                }
                _ => {}
            }
            legacy.seq = events.len() as u64 + 1;
            events.push(legacy);
        },
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Completed);

    let ledger = Ledger::replay(events).unwrap();
    let [exchange] = ledger.history.as_slice() else {
        panic!("Expected one legacy tool result");
    };
    let proof = exchange.result.verification_evidence.as_ref().unwrap();
    assert!(proof.legacy && ledger.pending.is_none());
    assert_eq!(proof.argv, ["check"]);
    assert_eq!(proof.exit_code, Some(0));
    let snapshot = report.workspace_snapshot.unwrap();
    assert!(completion::missing(&ledger.task, &ledger.history, &snapshot).is_empty());
}

async fn replay(
    task: Task,
    turns: impl IntoIterator<Item = ModelTurn>,
    results: impl IntoIterator<Item = ToolStatus>,
    max_steps: u64,
) -> (RunReport, RecordingModel) {
    let budget = Budget {
        steps: max_steps,
        ..Budget::default()
    };
    let (report, model, _) = replay_with(
        task,
        turns,
        results,
        budget,
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    (report, model)
}

async fn replay_with(
    task: Task,
    turns: impl IntoIterator<Item = ModelTurn>,
    results: impl IntoIterator<Item = ToolStatus>,
    budget: Budget,
    cancel: &CancellationToken,
    on_event: impl FnMut(&Envelope),
) -> (RunReport, RecordingModel, Ledger) {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task, None).unwrap();
    let mut model = RecordingModel {
        turns: turns.into_iter().collect(),
        requests: Vec::new(),
    };
    let mut tools = Fixture {
        generation: 0,
        results: results.into_iter().collect(),
    };
    let run = fixture_run(tools.current_snapshot(), budget);
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &WorkControl {
                cancel: cancel.clone(),
                deadline: None,
            },
            on_event,
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    let replayed = Ledger::replay(store.0).unwrap();
    assert_eq!(replayed.report.as_ref().unwrap().outcome, report.outcome);
    assert_eq!(replayed.history, ledger.history);
    (report, model, replayed)
}

fn fixture_run(baseline: Snapshot, budget: Budget) -> Run {
    Run {
        id: "deadbeef".into(),
        resumed_from: None,
        task_revision: 1,
        baseline,
        baseline_diff: None,
        model: ModelBinding::Fake {
            script: "fixture".into(),
        },
        profile: Default::default(),
        client: None,
        budget,
        user_input: String::new(),
        granted_commands: vec![],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    }
}

fn batch(turns: impl IntoIterator<Item = ModelTurn>) -> ModelTurn {
    let calls = turns
        .into_iter()
        .map(|turn| {
            let ModelTurn::Tool(call) = turn else {
                panic!("expected a tool call")
            };
            call
        })
        .collect();
    ModelTurn::ToolBatch { calls }
}

fn native_read(id: &str) -> ModelTurn {
    ModelTurn::Tool(ToolRequest {
        call: ToolCall::ReadFile {
            path: "fixture.rs".into(),
            start_line: None,
            end_line: None,
        },
        provider_call: Some(ProviderCall {
            call_id: id.into(),
            name: "read_file".into(),
            arguments: r#"{"path":"fixture.rs"}"#.into(),
        }),
    })
}

#[tokio::test]
async fn cancellation_during_settlement_prevents_completing_the_run() {
    let cancel = CancellationToken::new();
    let (report, _, ledger) = replay_with(
        task(),
        [native_verify("verified"), done()],
        [ToolStatus::Ok],
        Budget::default(),
        &cancel,
        |envelope| {
            if let Event::CompletionEvaluated { missing, .. } = &envelope.event {
                assert!(missing.is_empty());
                cancel.cancel();
            }
        },
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Cancelled);
    assert!(report.workspace_snapshot.is_none());
    assert!(report.verified_checks.is_empty());
    assert!(ledger.pending.is_none());
    assert!(ledger.pending_batch.is_none());
}

#[tokio::test]
async fn failed_item_skips_remaining_calls_and_replays_the_complete_group() {
    let (report, model) = replay(
        task(),
        [
            batch([
                native_verify("verified"),
                native_read("failed"),
                native_verify("skipped"),
            ]),
            done(),
        ],
        [ToolStatus::Ok, ToolStatus::Error],
        2,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!(report.tools, 2);
    let items = model.requests[1]["items"].as_array().unwrap();
    for (index, (id, status)) in [
        ("verified", "ok"),
        ("failed", "error"),
        ("skipped", "skipped"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(items[index + 2]["kind"], "tool_call");
        assert_eq!(items[index + 2]["value"]["call_id"], *id);
        assert_eq!(items[index + 5]["kind"], "tool_result");
        assert_eq!(items[index + 5]["value"]["call_id"], *id);
        assert_eq!(items[index + 5]["value"]["result"]["status"], *status);
    }
    assert_eq!(items.len(), 9);
    assert!(
        items[8]["value"]
            .as_str()
            .unwrap()
            .contains("checks have passed")
    );
}

#[tokio::test]
async fn budget_or_cancellation_stops_between_batch_items() {
    for cancelled in [false, true] {
        let cancel = CancellationToken::new();
        let budget = Budget {
            tools: if cancelled { 2 } else { 1 },
            ..Budget::default()
        };
        let (report, model, ledger) = replay_with(
            task(),
            [batch([native_read("first"), native_read("second")])],
            [ToolStatus::Ok],
            budget,
            &cancel,
            |envelope| {
                if cancelled && matches!(envelope.event, Event::ToolFinished { .. }) {
                    cancel.cancel();
                }
            },
        )
        .await;
        assert_eq!(
            report.outcome,
            if cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::BudgetExhausted
            }
        );
        assert_eq!((report.tools, model.requests.len()), (1, 1));
        assert!(ledger.pending_batch.is_none());
        let statuses: Vec<_> = ledger
            .history
            .iter()
            .map(|entry| entry.result.status)
            .collect();
        assert_eq!(statuses, [ToolStatus::Ok, ToolStatus::Skipped]);
    }
}

#[tokio::test]
async fn approval_pause_preserves_requested_command_and_skips_later_tools() {
    let command = ModelTurn::tool(ToolCall::RunCommand {
        argv: vec!["ls".into()],
    });
    let (report, _, ledger) = replay_with(
        task(),
        [batch([command, verify()])],
        [ToolStatus::NeedsApproval],
        Budget::default(),
        &CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!((report.outcome, report.tools), (RunOutcome::NeedsInput, 1));
    assert!(matches!(
        ledger.pending_approval().unwrap().intent.call,
        ToolCall::RunCommand { .. }
    ));
    assert_eq!(ledger.history[1].result.status, ToolStatus::Skipped);
}

#[tokio::test]
async fn feeds_back_missing_evidence_and_completes_after_check() {
    let (report, model) = replay(task(), [done(), verify(), done()], [ToolStatus::Ok], 3).await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    let items = model.requests[1]["items"].as_array().unwrap();
    assert_eq!(items[0]["kind"], "instructions");
    assert_eq!(items[1]["value"]["task"]["goal"], "Fix the fixture");
    assert_eq!(items[2]["kind"], "feedback");
    assert!(items[2]["value"].as_str().unwrap().contains("check-1"));
    let items = model.requests[2]["items"].as_array().unwrap();
    assert_eq!(items[2]["kind"], "observation");
    assert_eq!(items[2]["value"]["call"]["tool"], "verify");
}

#[tokio::test]
async fn blocks_duplicate_provider_call_effects_and_replays_the_original_pair() {
    let (report, model) = replay(
        task(),
        [native_verify("call_1"), native_verify("call_1"), done()],
        [ToolStatus::Ok],
        4,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert_eq!((report.steps, report.tools), (3, 1));
    let items = model.requests[2]["items"].as_array().unwrap();
    assert_eq!(items[2]["kind"], "tool_call");
    assert_eq!(items[3]["kind"], "tool_result");
    assert_eq!(items[3]["value"]["call_id"], items[2]["value"]["call_id"]);
    assert_eq!(items[3]["value"]["result"]["status"], "ok");
    assert!(items[4]["value"].as_str().unwrap().contains("reused"));
}

#[tokio::test]
async fn end_turn_without_evidence_is_blocked_after_repair_rounds() {
    let (report, _) = replay(task(), [done(), done(), done()], [], 8).await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.steps, 3);
    assert_eq!(report.missing_criteria, ["check-1"]);
}

#[tokio::test]
async fn snapshot_change_invalidates_earlier_verification() {
    let write = ModelTurn::tool(ToolCall::WriteFile {
        path: "fixture.rs".into(),
        contents: "changed".into(),
        expected_sha256: None,
    });
    let (report, model) = replay(
        task(),
        [verify(), write, done()],
        [ToolStatus::Ok, ToolStatus::Ok],
        3,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.missing_criteria, ["check-1"]);
    assert_eq!(model.requests[2]["items"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn latest_verification_failure_supersedes_a_pass() {
    let (report, _) = replay(
        task(),
        [verify(), verify(), done()],
        [ToolStatus::Ok, ToolStatus::Error],
        3,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.missing_criteria, ["check-1"]);
}

#[tokio::test]
async fn step_limit_stops_even_with_passing_evidence() {
    let (report, model) = replay(task(), [verify(), done()], [ToolStatus::Ok], 1).await;
    assert_eq!(report.outcome, RunOutcome::BudgetExhausted);
    assert_eq!(model.requests.len(), 1);
    assert!(report.missing_criteria.is_empty());
}

#[tokio::test]
async fn requires_an_acceptance_criterion_before_calling_the_model() {
    let mut task = task();
    task.acceptance_criteria.clear();
    let (report, model) = replay(task, [], [], 1).await;
    assert_eq!(report.outcome, RunOutcome::NeedsInput);
    assert!(model.requests.is_empty());
}

#[tokio::test]
async fn identical_observations_stop_a_stalled_run() {
    let read = ModelTurn::tool(ToolCall::ReadFile {
        path: "fixture.rs".into(),
        start_line: None,
        end_line: None,
    });
    let (report, _) = replay(
        task(),
        [read.clone(), read.clone(), read.clone(), read],
        [ToolStatus::Ok; 4],
        8,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::ProgressStalled);
}
