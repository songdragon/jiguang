use std::{env, fs, path::Path};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, EventStore, Ledger},
    model::{
        InputTokenEstimate, ModelAdapter, ModelBinding, ModelError, ModelReply, ModelTurn, Usage,
    },
    ports::{ToolExecutor, WorkControl},
    run::{Run, RunControl, run_task},
};
use jiguang_platform::{
    providers::messages::Messages,
    storage::{artifacts::ArtifactStore, replay::PrivateReplayStore, sqlite::SqliteStore},
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::{Value, json};

struct CapturedMessages {
    provider: Messages,
    receipts: Vec<Usage>,
    requests: Vec<Value>,
    reject_scoped_reply: bool,
}

impl ModelAdapter for CapturedMessages {
    fn client_id(&self) -> &'static str {
        self.provider.client_id()
    }

    fn estimate_input_tokens(&self, wire: &[u8]) -> Option<InputTokenEstimate> {
        self.provider.estimate_input_tokens(wire)
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.provider.supports_receipt_calibration()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.provider.prepare(request)
    }

    async fn next_turn(
        &mut self,
        wire: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let index = self.requests.len();
        let request: Value = serde_json::from_slice(&wire).unwrap();
        let summary = String::from_utf8(wire).unwrap();
        let tool_names: Vec<_> = request["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tool| tool["name"].clone())
            .collect();
        self.requests.push(json!({
            "input_bytes": summary.len(),
            "max_output_tokens": request["max_tokens"],
            "thinking": request["thinking"]["type"],
            "tools": tool_names,
            "has_rejection_feedback": summary.contains("Submit one edit_file call"),
            "has_scoped_version": summary.contains("Current source (untrusted): crates/jiguang-cli/tests/search_preview.rs, version_id="),
            "has_review_finding": summary.contains("Independent fault injection found three gaps"),
            "has_full_diff": summary.contains("Complete working-tree diff (untrusted)"),
            "has_verified_checks": summary.contains("verified_checks"),
        }));
        // A decoded Finish triggers the same scoped-reply validation and feedback as
        // the archived rejection. The original GLM reply body was not recorded.
        let turn = match (self.reject_scoped_reply, index) {
            (true, 0) => ModelTurn::Finish {
                message: "Fixture reply outside repair shape.".into(),
            },
            (true, _) => ModelTurn::NeedsInput {
                message: "Captured the scoped retry locally.".into(),
            },
            (false, _) => ModelTurn::Finish {
                message:
                    r#"{"outcome":"finish","message":"Fixture verdict on the archived patch."}"#
                        .into(),
            },
        };
        Ok(ModelReply {
            turn,
            usage: Some(self.receipts[index]),
            assistant_replay: None,
        })
    }
}

#[tokio::main]
async fn main() {
    let case = env::args().nth(1).unwrap();
    let case = Path::new(&case);
    let mut run: Run = serde_json::from_slice(&fs::read(case.join("run.json")).unwrap()).unwrap();
    let receipts: Vec<Usage> =
        serde_json::from_slice(&fs::read(case.join("receipts.json")).unwrap()).unwrap();
    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&case.join("workspace"), Some(&case.join("state")), &work).unwrap();
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap();
    let task_id = store.latest_task().unwrap();
    let mut ledger = Ledger::replay(store.read(&task_id, 0).unwrap()).unwrap();
    let task = ledger.task.clone();
    let task_state = workspace.state.join(&task.id);
    let artifacts = ArtifactStore::open(task_state.join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    assert_eq!(tools.snapshot(&work).await.unwrap(), run.baseline);
    let ModelBinding::Messages {
        vendor,
        model,
        endpoint,
        thinking,
        ..
    } = &run.model
    else {
        panic!("Replay requires Messages.");
    };
    let private_replay = (!thinking.is_disabled())
        .then(|| PrivateReplayStore::open(task_state.join("private-model-replay")).unwrap());
    let mut fixture = CapturedMessages {
        provider: Messages::new(*vendor, endpoint, model, None, *thinking, private_replay).unwrap(),
        receipts,
        requests: Vec::new(),
        reject_scoped_reply: run.repair_regression.is_some(),
    };
    run.id = "scoped-budget-replay".into();
    let start = ledger.version;
    let report = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut fixture,
        &mut tools,
        RunControl {
            work: &work,
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap();
    let events: Vec<Value> = store
        .read(&task.id, start)
        .unwrap()
        .iter()
        .map(|row| serde_json::to_value(row).unwrap())
        .collect();
    let reservations: Vec<_> = events
        .iter()
        .filter(|row| row["kind"] == "model_started")
        .map(|row| &row["token_reservation"])
        .collect();
    println!(
        "{}",
        json!({"outcome": report.outcome, "message": report.message,
        "requests": fixture.requests, "reservations": reservations})
    );
}
