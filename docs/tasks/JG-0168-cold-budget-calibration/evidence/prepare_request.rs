use std::{env, path::Path};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{
        InputTokenEstimate, ModelAdapter, ModelBinding, ModelError, ModelReply, ModelTurn, Usage,
    },
    ports::{ToolExecutor, WorkControl},
    run::{Run, RunControl, run_task},
};
use jiguang_platform::{
    providers::{messages::Messages, responses::Responses},
    storage::{artifacts::ArtifactStore, sqlite::SqliteStore},
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::json;

struct LocalReply<T> {
    provider: T,
    request_bytes: Option<usize>,
}

impl<T: ModelAdapter> ModelAdapter for LocalReply<T> {
    fn client_id(&self) -> &'static str {
        self.provider.client_id()
    }

    fn estimate_input_tokens(&self, bytes: &[u8]) -> Option<InputTokenEstimate> {
        self.provider.estimate_input_tokens(bytes)
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.provider.supports_receipt_calibration()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.provider.prepare(request)
    }

    async fn next_turn(
        &mut self,
        bytes: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        assert!(self.request_bytes.replace(bytes.len()).is_none());
        Ok(ModelReply {
            turn: ModelTurn::NeedsInput {
                message: "Captured the next request locally.".into(),
            },
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
            }),
            assistant_replay: None,
        })
    }
}

async fn replay(
    transport: impl ModelAdapter,
    ledger: &mut Ledger,
    store: &mut SqliteStore,
    run: Run,
    workspace: &Workspace,
    work: &WorkControl,
) {
    let mut model = LocalReply {
        provider: transport,
        request_bytes: None,
    };
    let task = ledger.task.clone();
    let artifacts = ArtifactStore::open(workspace.state.join(&task.id).join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    assert_eq!(tools.snapshot(work).await.unwrap(), run.baseline);
    let start = ledger.version;
    let remaining = run.budget.tokens;
    let report = run_task(
        ledger,
        store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work,
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    let reservation = store
        .read(&task.id, start)
        .unwrap()
        .iter()
        .find_map(|row| match row.event {
            Event::ModelStarted {
                token_reservation, ..
            } => token_reservation,
            _ => None,
        });
    println!(
        "{}",
        json!({
            "remaining": remaining, "outcome": report.outcome, "message": report.message,
            "fixture_request_bytes": model.request_bytes, "reservation": reservation,
        })
    );
}

#[tokio::main]
async fn main() {
    let case = env::args().nth(1).unwrap();
    let case = Path::new(&case);
    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&case.join("workspace"), Some(&case.join("state")), &work).unwrap();
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap();
    let task = store.latest_task().unwrap();
    let mut ledger = Ledger::replay(store.read(&task, 0).unwrap()).unwrap();
    assert!(ledger.pending.is_none() && ledger.pending_batch.is_none());
    let before = ledger.report.as_ref().unwrap();
    let mut run = ledger.run.clone().unwrap();
    run.resumed_from = Some(std::mem::replace(&mut run.id, "reservation-replay".into()));
    run.baseline = before.workspace_snapshot.clone().unwrap();
    run.budget.tokens -= before.known_tokens + before.estimated_tokens;
    run.budget.steps -= before.steps;
    run.budget.tools -= before.tools;
    match run.model.clone() {
        ModelBinding::Responses {
            model, endpoint, ..
        } => {
            let transport = Responses::new(&endpoint, &model, None).unwrap();
            replay(transport, &mut ledger, &mut store, run, &workspace, &work).await;
        }
        ModelBinding::Messages {
            vendor,
            model,
            endpoint,
            thinking,
            ..
        } if thinking.is_disabled() => {
            let transport = Messages::new(vendor, &endpoint, &model, None, thinking, None).unwrap();
            replay(transport, &mut ledger, &mut store, run, &workspace, &work).await;
        }
        _ => panic!("The archived case requires an unsupported replay transport."),
    }
}
