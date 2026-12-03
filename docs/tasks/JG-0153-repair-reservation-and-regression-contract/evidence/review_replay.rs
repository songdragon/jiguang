use std::{env, fs, path::PathBuf};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{InputTokenEstimate, ModelAdapter, ModelError, ModelReply, ModelTurn, Usage},
    ports::{ToolExecutor, WorkControl},
    run::{RunControl, run_task},
};
use jiguang_platform::{
    providers::responses::{OPENAI_ENDPOINT, Responses},
    storage::artifacts::ArtifactStore,
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::{Value, json};

struct ReplayStore(Vec<Envelope>);

impl EventStore for ReplayStore {
    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        assert_eq!(self.0.len() as u64, expected_version);
        let envelope = Envelope {
            schema_version: 1,
            seq: expected_version + 1,
            at_ms: 0,
            task_id: task_id.into(),
            run_id: run_id.map(str::to_owned),
            event: event.clone(),
        };
        self.0.push(envelope.clone());
        Ok(envelope)
    }

    fn read(&self, _: &str, after: u64) -> Result<Vec<Envelope>, String> {
        Ok(self.0[after as usize..].to_vec())
    }
}

struct ReviewFixture {
    transport: Responses,
    request: Option<Value>,
    workspace_mutation: Option<PathBuf>,
    verdict: String,
}

// Use the official adapter's serializer and input estimation. The response is local.
impl ModelAdapter for ReviewFixture {
    fn client_id(&self) -> &'static str {
        self.transport.client_id()
    }

    fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        self.transport.estimate_input_tokens(prepared)
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.transport.supports_receipt_calibration()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.transport.prepare(request)
    }

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        assert!(
            self.request.is_none(),
            "expected at most one review request"
        );
        self.request = Some(serde_json::from_slice(&prepared).unwrap());
        if let Some(path) = self.workspace_mutation.take() {
            fs::write(path, "externally changed during review\n").unwrap();
        }
        Ok(ModelReply {
            turn: ModelTurn::Finish {
                message: json!({"outcome": self.verdict, "message": "Fixture decision."})
                    .to_string(),
            },
            usage: Some(Usage {
                input_tokens: 2500,
                output_tokens: 60,
            }),
            assistant_replay: None,
        })
    }
}

#[tokio::main]
async fn main() {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let [root, state, events, allowance, verdict, destination] = arguments.as_slice() else {
        panic!("expected workspace, state, events, allowance, verdict and request output");
    };
    let work = WorkControl::default();
    let workspace = Workspace::discover(
        PathBuf::from(root).as_path(),
        Some(PathBuf::from(state).as_path()),
        &work,
    )
    .unwrap();
    let mut store = ReplayStore(
        fs::read_to_string(events)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
    );
    let mut ledger = Ledger::replay(store.0.clone()).unwrap();
    let task = ledger.task.clone();
    let artifacts = ArtifactStore::open(workspace.state.join(&task.id).join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    let snapshot = tools.snapshot(&work).await.unwrap();
    let previous = ledger.report.as_ref().unwrap();
    assert_eq!(previous.workspace_snapshot.as_ref(), Some(&snapshot));
    assert!(previous.missing_criteria.is_empty());
    let mut run = ledger.run.clone().unwrap();
    run.resumed_from = Some(run.id);
    run.id = "review-replay".into();
    run.baseline = snapshot;
    run.budget.tokens = allowance.parse().unwrap();
    run.budget.steps = 1;
    run.format_on_closeout = None;
    let mut model = ReviewFixture {
        transport: Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap(),
        request: None,
        workspace_mutation: (verdict == "stale").then(|| workspace.root.join("README.md")),
        verdict: if verdict == "stale" {
            "finish"
        } else {
            verdict
        }
        .into(),
    };
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &work,
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    fs::write(destination, serde_json::to_vec(&model.request).unwrap()).unwrap();
    let model_events = store
        .read(&task.id, 0)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.run_id.as_deref() == Some("review-replay")
                && matches!(
                    row.event,
                    Event::ModelStarted { .. } | Event::CompletionEvaluated { .. }
                )
        })
        .collect::<Vec<_>>();
    println!("{}", json!({"report": report, "events": model_events}));
}
