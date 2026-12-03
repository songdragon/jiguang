use std::{
    env, fs,
    path::{Path, PathBuf},
};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{
        InputTokenEstimate, ModelAdapter, ModelError, ModelReply, ModelTurn, ToolRequest, Usage,
    },
    ports::{TextReplacement, ToolCall, ToolExecutor, WorkControl},
    run::{RunControl, run_task},
};
use jiguang_platform::{
    providers::responses::{OPENAI_ENDPOINT, Responses},
    storage::artifacts::ArtifactStore,
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::{Value, json};

struct Store(Vec<Envelope>);

impl EventStore for Store {
    fn append(
        &mut self,
        task_id: &str,
        version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        assert_eq!(self.0.len() as u64, version);
        let row = Envelope {
            schema_version: 1,
            seq: version + 1,
            at_ms: 0,
            task_id: task_id.into(),
            run_id: run_id.map(str::to_owned),
            event: event.clone(),
        };
        self.0.push(row.clone());
        Ok(row)
    }

    fn read(&self, _: &str, after: u64) -> Result<Vec<Envelope>, String> {
        Ok(self.0[after as usize..].to_vec())
    }
}

struct Fixture {
    wire: Responses,
    action: String,
    workspace: PathBuf,
    requests: Vec<Value>,
}

fn response(message: Value) -> ModelTurn {
    ModelTurn::Finish {
        message: message.to_string(),
    }
}

const CLI: &str = "crates/jiguang-cli/src/main.rs";
const EXAMPLE: &str = "crates/jiguang-cli/tests/completion_contract.rs";

fn read(path: &str, start_line: usize, end_line: usize) -> ToolCall {
    ToolCall::ReadFile {
        path: path.into(),
        start_line: Some(start_line),
        end_line: Some(end_line),
    }
}

impl ModelAdapter for Fixture {
    fn client_id(&self) -> &'static str {
        self.wire.client_id()
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.action != "budget" && self.wire.supports_receipt_calibration()
    }

    fn estimate_input_tokens(&self, prepared: &[u8]) -> Option<InputTokenEstimate> {
        self.wire.estimate_input_tokens(prepared)
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.wire.prepare(request)
    }

    async fn next_turn(
        &mut self,
        bytes: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let request: Value = serde_json::from_slice(&bytes).unwrap();
        let facts: Value = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| serde_json::from_str(item["content"].as_str()?).ok())
            .find(|facts: &Value| facts.get("task").is_some())
            .unwrap_or_default();
        let turn = if self.action == "review" {
            assert!(request.get("tools").is_none());
            assert_eq!(
                facts["repairable_regressions"]["regression"],
                "crates/jiguang-cli/tests/event_pages.rs"
            );
            response(
                json!({"outcome":"repair_regression", "criterion_id":"regression", "message":"Exercise a second run of the same task, then assert its first bounded page."}),
            )
        } else if let Some(finding) = facts.get("review_finding") {
            assert_eq!(finding["criterion_id"], "regression");
            let source = request["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| {
                    item["content"]
                        .as_str()?
                        .strip_prefix("Current source (untrusted): ")
                })
                .next()
                .unwrap();
            let (header, source) = source.split_once('\n').unwrap();
            let (path, version) = header.rsplit_once(", version_id=").unwrap();
            let version: usize = version.parse().unwrap();
            let actual = fs::read_to_string(self.workspace.join(path)).unwrap();
            assert_eq!(source.trim_end_matches('\n'), actual.trim_end_matches('\n'));
            let old = "fn seq(event: &Value) -> u64 {";
            assert!(source.contains(old));
            assert!(
                request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "edit_file")
            );
            if self.action == "budget" {
                ModelTurn::NeedsInput {
                    message: "Captured the budget for the focused edit.".into(),
                }
            } else if self.action == "outside-read" && self.requests.is_empty() {
                ModelTurn::tool(read("README.md", 1, 18))
            } else if self.action == "outside-read" {
                ModelTurn::NeedsInput {
                    message: "Fixture attempted an unoffered read.".into(),
                }
            } else if matches!(self.action.as_str(), "repair" | "support-edit")
                && self.requests.is_empty()
            {
                let tools = request["tools"].as_array().unwrap();
                let support = tools
                    .iter()
                    .find(|tool| tool["name"] == "read_file")
                    .unwrap();
                for path in [CLI, EXAMPLE] {
                    assert!(
                        support["parameters"]["properties"]["path"]["enum"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|value| value == path)
                    );
                }
                ModelTurn::ToolBatch {
                    calls: [read(CLI, 79, 103), read(EXAMPLE, 167, 200)]
                        .into_iter()
                        .map(|call| ToolRequest {
                            call,
                            provider_call: None,
                        })
                        .collect(),
                }
            } else {
                if matches!(self.action.as_str(), "repair" | "support-edit") {
                    let references = request["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|item| {
                            item["content"]
                                .as_str()?
                                .strip_prefix("Supporting reference, read-only.\n")
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(references.len(), 2);
                    assert!(
                        references
                            .iter()
                            .any(|source| source.contains("Resume {") && source.contains(CLI))
                    );
                    assert!(
                        references
                            .iter()
                            .any(|source| source.contains("fixture.run(&[\"resume\"]")
                                && source.contains(EXAMPLE))
                    );
                    assert!(
                        !request["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|tool| tool["name"] == "read_file")
                    );
                }
                ModelTurn::tool(ToolCall::EditFile {
                    path: match self.action.as_str() {
                        "wrong-path" => "README.md",
                        "support-edit" => CLI,
                        _ => path,
                    }
                    .into(),
                    version_id: if self.action == "stale-version" {
                        version - 1
                    } else {
                        version
                    },
                    edits: vec![TextReplacement {
                        old: old.into(),
                        new: format!("{}\n{old}", include_str!("regression-fixture.txt")),
                    }],
                })
            }
        } else if request.get("tools").is_none() {
            assert!(
                request["input"]
                    .to_string()
                    .contains("prior_review_finding")
            );
            response(
                json!({"outcome":"finish", "message":"Fixture reviewed the corrected coverage."}),
            )
        } else {
            assert!(
                request["input"]
                    .to_string()
                    .contains("prior_review_finding")
            );
            ModelTurn::Finish {
                message: "Fixture reviewed the corrected coverage.".into(),
            }
        };
        self.requests.push(request);
        Ok(ModelReply {
            turn,
            usage: Some(Usage {
                input_tokens: 2500,
                output_tokens: 55,
            }),
            assistant_replay: None,
        })
    }
}

#[tokio::main]
async fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let [directory, input, output, action, limit, steps] = args.as_slice() else {
        panic!("expect case directory, input events, output events, action, tokens and steps");
    };
    let case = Path::new(directory);
    let mut store = Store(
        fs::read_to_string(input)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
    );
    let mut ledger = Ledger::replay(store.0.clone()).unwrap();
    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&case.join("workspace"), Some(&case.join("state")), &work).unwrap();
    let task = ledger.task.clone();
    let artifacts = ArtifactStore::open(case.join("artifacts")).unwrap();
    let mut run = ledger.run.clone().unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &run.granted_commands.clone(),
    };
    let snapshot = tools.snapshot(&work).await.unwrap();
    assert_eq!(
        ledger.report.as_ref().unwrap().workspace_snapshot.as_ref(),
        Some(&snapshot)
    );
    run.baseline = snapshot;
    run.resumed_from = Some(run.id);
    run.id = format!("fixture-{action}");
    run.budget.tokens = limit.parse().unwrap();
    run.budget.steps = steps.parse().unwrap();
    if action == "budget" {
        run.budget.output_tokens = 2800;
    }
    let mut model = Fixture {
        wire: Responses::new(OPENAI_ENDPOINT, "gpt-6.2-sol", None).unwrap(),
        action: action.clone(),
        workspace: workspace.root.clone(),
        requests: vec![],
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
    let events = store
        .0
        .iter()
        .map(|event| serde_json::to_string(event).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(output, events + "\n").unwrap();
    println!(
        "{}",
        json!({"report":report, "request_count":model.requests.len()})
    );
}
