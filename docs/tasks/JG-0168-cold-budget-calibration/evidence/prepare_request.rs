use std::{cell::OnceCell, env, path::Path};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{
        InputTokenEstimate, ModelAdapter, ModelBinding, ModelError, ModelReply, ModelTurn,
        ToolRequest, Usage,
    },
    ports::{ToolExecutor, WorkControl},
    run::{Run, RunControl, run_task},
};
use jiguang_platform::{
    providers::{messages::Messages, responses::Responses},
    storage::{artifacts::ArtifactStore, replay::PrivateReplayStore, sqlite::SqliteStore},
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::{Value, json};

struct LocalReply<T> {
    provider: T,
    first_candidate: OnceCell<Value>,
    request_bytes: Option<usize>,
    wire_facts: Option<Value>,
}

impl<T: ModelAdapter> ModelAdapter for LocalReply<T> {
    fn client_id(&self) -> &'static str {
        self.provider.client_id()
    }

    fn estimate_input_tokens(&self, bytes: &[u8]) -> Option<InputTokenEstimate> {
        self.provider.estimate_input_tokens(bytes)
    }

    fn estimate_compact_repair_input(&self, bytes: &[u8]) -> Option<InputTokenEstimate> {
        self.provider.estimate_compact_repair_input(bytes)
    }

    fn supports_receipt_calibration(&self) -> bool {
        self.provider.supports_receipt_calibration()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        let bytes = self.provider.prepare(request)?;
        self.first_candidate.get_or_init(|| {
            let wire: Value = serde_json::from_slice(&bytes).unwrap();
            json!({
                "input_bytes": bytes.len(),
                "repeated_read_receipts": wire.to_string().matches("are already shown for this SHA-256 above").count(),
            })
        });
        if env::var_os("JIGUANG_REPLAY_TRACE").is_some() {
            let tools: Vec<_> = request.tools.iter().map(|tool| tool.name).collect();
            eprintln!("Candidate: input={} bytes; output={}; tools={tools:?}", bytes.len(), request.max_output_tokens);
        }
        Ok(bytes)
    }

    async fn next_turn(
        &mut self,
        bytes: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        assert!(self.request_bytes.replace(bytes.len()).is_none());
        self.wire_facts = Some(wire_facts(&serde_json::from_slice(&bytes).unwrap()));
        let turn = match env::var_os("JIGUANG_REPLAY_EDIT") {
            Some(path) => ModelTurn::Tool(ToolRequest {
                call: serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),
                provider_call: None,
            }),
            None => ModelTurn::NeedsInput {
                message: "Captured the next request locally.".into(),
            },
        };
        Ok(ModelReply {
            turn,
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
            }),
            assistant_replay: None,
        })
    }
}

fn wire_facts(wire: &Value) -> Value {
    let tools: Vec<_> = wire["tools"].as_array().into_iter().flatten()
        .map(|tool| json!({
            "name": tool["name"],
            "paths": tool.get("input_schema").unwrap_or(&tool["parameters"])["properties"]["path"]["enum"],
        }))
        .collect();
    let items = wire["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["content"].as_str())
        .chain(
            wire["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|message| {
                    message["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|block| block["text"].as_str())
                }),
        );
    let decoded: Vec<Value> = items.clone()
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect();
    let numbered_edit_scope = wire["tools"].as_array().into_iter().flatten()
        .find(|tool| tool["name"] == "edit_line_ranges")
        .map(|tool| tool.get("input_schema").unwrap_or(&tool["parameters"]).clone());
    let sources = decoded
        .iter()
        .filter_map(|item| item["source_view"].as_array())
        .flatten();
    let cli = decoded
        .iter()
        .find_map(|item| item.get("current_behavior_and_cli_source"));
    let focused = decoded.iter().filter_map(|item| {
        Some((item.get("source_observation")?.as_object()?, item.get("path")?))
    });
    let source_rows: Vec<_> = sources.chain(cli.into_iter().flat_map(|item| item["source"].as_array().into_iter().flatten()))
        .filter_map(|row| Some((row.as_object()?, row.get("path")?)))
        .chain(focused)
        .map(|(row, path)| {
            let text = row.get("source").or_else(|| row.get("untrusted_source")).and_then(Value::as_str).unwrap_or_default();
            let lines: Vec<usize> = text.lines().filter_map(|row| row.split_once(" | ")?.0.parse().ok()).collect();
            json!({"path":path,"version_id":row.get("version_id"),
                   "line_coverage": lines,
                   "shows_caller":text.contains("preview(line, 512)"),
                   "shows_definition":text.contains("fn preview("), "shows_cli_argument":text.contains("Status {"),
                   "shows_store_read":text.contains("fn read("),
                   "shows_storage_boundary":text.contains("fn read(") && text.contains("fn db_error("),
                   "shows_storage_declaration":text.contains("pub struct SqliteStore")})
        })
        .collect();
    json!({
        "tools": tools, "source": source_rows,
        "numbered_edit_scope": numbered_edit_scope,
        "implementation_path": decoded.iter().find_map(|item| item.get("implementation_path")),
        "cli_ready": cli.is_some_and(|item| item["ready_to_edit"] == true),
        "thinking": wire["thinking"]["type"],
        "complete_diff_bytes": items.clone().find_map(|text| {
            text.strip_prefix("Complete working-tree diff (untrusted):\n").map(str::len)
        }),
        "verified_check_count": decoded.iter().find_map(|item| {
            item["verified_checks"].as_array().map(Vec::len)
        }),
        "repeated_read_receipts": wire.to_string().matches("are already shown for this SHA-256 above").count(),
        "includes_local_compatibility_guidance": wire.to_string().contains("Keep shared helper signatures"),
        "has_current_edit_version_guidance": wire.to_string().contains("is current for every shown range"),
        "has_cli_tool_result_fields": wire.to_string().contains("select the tool_started row by intent.call.tool"),
        "includes_new_method_body_guidance": wire.to_string().contains("Include each new method's working body"),
        "allows_unwired_public_method": wire.to_string().contains("before its CLI caller exists"),
        "requires_new_method_calls": wire.to_string().contains("and any calls to it in this edit"),
        "has_read_only_dependency_caller": cli.is_some_and(|facts| {
            facts["dependency_caller"].as_str()
                .is_some_and(|source| source.contains("store.read(&id, after)"))
        }),
        "has_shared_arity_repair": wire.to_string().contains("Same arity error at"),
        "has_changed_arity_caller": wire.to_string().contains("preview(line, 512, Some(query))"),
        "has_separate_helper_guidance": wire.to_string().contains("give it a separate helper"),
        "has_edit_parameter_feedback": wire.to_string().contains("Invalid parameters for edit_file."),
        "has_baseline_assertion_tail": decoded.iter().any(|item| {
            item["failed_registered_checks"].as_array().is_some_and(|checks| checks.iter().any(|check| {
                check["diagnostic_truncated"] == true
                    && check["untrusted_diagnostic"].as_str().is_some_and(|log| log.contains("AssertionError: "))
            }))
        }),
        "has_verify_fixture": items.clone().any(|text| {
            text.contains("CLI reports missing required argument")
                && text.contains("--verify") && text.contains("--accept")
                && text.contains("status --events") && text.contains("criterion_id")
        }),
        "has_unchanged_tool_docs": items.clone().any(|text| {
            text.contains("Other named files with no recorded edits")
                && text.contains("crates/jiguang-core/src/tool_specs.rs")
        }),
        "has_fixture_helpers": items.clone().any(|text| {
            text.contains("[Editable source]") && text.contains("fn collect_durable_previews(")
        }),
        "has_two_run_fixture_contract": items.clone().any(|text| {
            text.contains("task_status_args")
                && text.contains("run_started")
                && text.contains("resume_args")
        }),
        "has_scoped_result_assertion": items.clone().any(|text| {
            text.contains("tool_finished.execution_id") && text.contains("assert result.output")
        }),
        "has_wiring_anchors": items.clone().any(|text| {
            text.contains("Current dependency signature (untrusted):\npub fn event_page(")
                && text.contains("Action::Status {")
                && text.contains("async fn status(")
                && text.contains("if events {")
        }),
        "has_tool_description_anchor": items.clone().any(|text| {
            text.contains("Current tool declaration, crates/jiguang-core/src/tool_specs.rs")
                && text.contains("(\"search\", \"Search tracked")
        }),
        "has_current_failure": decoded.iter().any(|item| {
            item["failed_behavior_output_untrusted"].is_string() ||
            item["current_behavior_and_cli_source"]["failure"].is_string()
        }),
        "has_project_instructions": decoded.iter().any(|item| item["project_instructions"].is_string()),
    })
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
        first_candidate: OnceCell::new(),
        request_bytes: None,
        wire_facts: None,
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
    let rows = store.read(&task.id, start).unwrap();
    let reservation = rows.iter()
        .find_map(|row| match row.event {
            Event::ModelStarted {
                token_reservation, ..
            } => token_reservation,
            _ => None,
        });
    let error_messages: Vec<_> = rows.iter().filter_map(|row| match &row.event {
        Event::ModelFinished { error: Some(error), .. } => Some(&error.message),
        _ => None,
    }).collect();
    println!(
        "{}",
        json!({
            "remaining": remaining, "outcome": report.outcome, "message": report.message,
            "first_candidate": model.first_candidate.get(),
            "fixture_request_bytes": model.request_bytes, "reservation": reservation,
            "model_error_messages": error_messages,
            "wire_facts": model.wire_facts,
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
    if let Some(limit) = env::args().nth(2) {
        run.budget.steps = run.budget.steps.min(limit.parse().unwrap());
    }
    run.budget.tools -= before.tools;
    if let Some(tokens) = env::args().nth(3) {
        run.budget.tokens = tokens.parse().unwrap();
    }
    if let Some(tools) = env::args().nth(4) {
        run.budget.tools = tools.parse().unwrap();
    }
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
        } => {
            let private_replay = (!thinking.is_disabled()).then(|| {
                let task_state = workspace.state.join(&task);
                std::fs::create_dir_all(&task_state).unwrap();
                PrivateReplayStore::open(task_state.join("private-model-replay")).unwrap()
            });
            let transport =
                Messages::new(vendor, &endpoint, &model, None, thinking, private_replay).unwrap();
            replay(transport, &mut ledger, &mut store, run, &workspace, &work).await;
        }
        _ => panic!("The archived case requires an unsupported replay transport."),
    }
}
