use std::collections::VecDeque;

use jiguang_core::{
    context::Context,
    event::{Envelope, Event, EventStore, Ledger},
    model::{ModelAdapter, ModelBinding, ModelError, ModelErrorKind, ModelReply, ModelTurn},
    ports::{
        Artifact, Effect, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult, ToolStatus,
    },
    run::{Budget, Run, RunControl, RunOutcome, RunReport, run_task},
    task::{AcceptanceCriterion, Task},
};
use tokio_util::sync::CancellationToken;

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
    requests: Vec<(usize, String)>,
}

impl ModelAdapter for RecordingModel {
    fn request_size(&self, context: &Context<'_>, _: u64) -> Result<usize, ModelError> {
        Ok(serde_json::to_vec(context).unwrap().len())
    }

    async fn next_turn(
        &mut self,
        context: &Context<'_>,
        _: u64,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        self.requests
            .push((context.history.len(), context.feedback.into()));
        let turn = self
            .turns
            .pop_front()
            .ok_or_else(|| ModelError::new(ModelErrorKind::Permanent, "No response left"))?;
        Ok(ModelReply { turn, usage: None })
    }
}

struct Fixture {
    generation: u64,
    results: VecDeque<ToolStatus>,
}

impl ToolExecutor for Fixture {
    fn changes(&mut self) -> Result<Option<Artifact>, String> {
        Ok(None)
    }

    fn snapshot(&mut self) -> Result<Snapshot, String> {
        Ok(Snapshot {
            fingerprint: self.generation.to_string(),
            head: None,
        })
    }

    fn prepare(&mut self, _: &ToolCall) -> Result<Effect, ToolResult> {
        Ok(Effect::ReadOnly)
    }

    async fn execute(&mut self, intent: &ToolIntent, _: &CancellationToken) -> ToolResult {
        let status = self.results.pop_front().expect("unexpected tool execution");
        let mut result = ToolResult::new(status, "Fixture observation.");
        match &intent.call {
            ToolCall::WriteFile { .. } if status == ToolStatus::Ok => self.generation += 1,
            ToolCall::Verify { .. } if status == ToolStatus::Ok => {
                result.verification = self.snapshot().ok()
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
        }],
        allowed_commands: vec![],
    }
}

fn verify() -> ModelTurn {
    ModelTurn::Tool {
        call: ToolCall::Verify {
            criterion_id: "check-1".into(),
        },
    }
}

fn done() -> ModelTurn {
    ModelTurn::Finish {
        message: "Done".into(),
    }
}

async fn replay(
    task: Task,
    turns: impl IntoIterator<Item = ModelTurn>,
    results: impl IntoIterator<Item = ToolStatus>,
    max_steps: u64,
) -> (RunReport, RecordingModel) {
    let mut store = MemoryStore::default();
    let mut ledger = Ledger::create(&mut store, task).unwrap();
    let mut model = RecordingModel {
        turns: turns.into_iter().collect(),
        requests: Vec::new(),
    };
    let mut tools = Fixture {
        generation: 0,
        results: results.into_iter().collect(),
    };
    let run = Run {
        id: "deadbeef".into(),
        resumed_from: None,
        task_revision: 1,
        baseline: tools.snapshot().unwrap(),
        baseline_diff: None,
        model: ModelBinding::Fake {
            script: "fixture".into(),
        },
        budget: Budget {
            steps: max_steps,
            ..Budget::default()
        },
        user_input: String::new(),
        granted_commands: vec![],
        acknowledge_uncertain: false,
    };
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            cancel: &CancellationToken::new(),
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    assert_eq!(
        Ledger::replay(store.0).unwrap().report.unwrap().outcome,
        report.outcome
    );
    (report, model)
}

#[tokio::test]
async fn feeds_back_missing_evidence_and_completes_after_check() {
    let (report, model) = replay(task(), [done(), verify(), done()], [ToolStatus::Ok], 3).await;
    assert_eq!(report.outcome, RunOutcome::Completed);
    assert!(model.requests[1].1.contains("check-1"));
    assert_eq!(model.requests[2].0, 1);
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
    let write = ModelTurn::Tool {
        call: ToolCall::WriteFile {
            path: "fixture.rs".into(),
            contents: "changed".into(),
            expected_sha256: None,
        },
    };
    let (report, model) = replay(
        task(),
        [verify(), write, done()],
        [ToolStatus::Ok, ToolStatus::Ok],
        3,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::Blocked);
    assert_eq!(report.missing_criteria, ["check-1"]);
    assert_eq!(model.requests[2].0, 2);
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
    let read = ModelTurn::Tool {
        call: ToolCall::ReadFile {
            path: "fixture.rs".into(),
            start_line: None,
            end_line: None,
        },
    };
    let (report, _) = replay(
        task(),
        [read.clone(), read.clone(), read.clone(), read],
        [ToolStatus::Ok; 4],
        8,
    )
    .await;
    assert_eq!(report.outcome, RunOutcome::ProgressStalled);
}
