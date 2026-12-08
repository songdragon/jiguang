//! Runs the frozen core with SQLite and real local tools. The parent owns all network I/O.
use std::{
    fs,
    path::{Path, PathBuf},
};

use jiguang_core::{
    event::{Envelope, Event, EventStore, Ledger},
    model::{MessagesThinking, MessagesVendor, ModelAdapter, ModelBinding},
    model_policy::{BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, OPENAI_ENDPOINT},
    ports::{
        Effect, FileReadDigest, ToolCall, ToolExecutor, ToolIntent, ToolResult, ToolStatus,
        WorkControl,
    },
    profile::ProfileId,
    run::{Budget, Run, RunControl, run_task},
    task::Task,
};
use jiguang_platform::{
    providers::{messages::Messages, responses::Responses},
    storage::{
        artifacts::{ArtifactStore, sha256},
        replay::PrivateReplayStore,
        sqlite::SqliteStore,
    },
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde::Deserialize;
use serde_json::json;

#[path = "support/approved_transport.rs"]
mod approved_transport;
use approved_transport::{Bridge, emit};

#[derive(Deserialize)]
struct Fixture {
    model: String,
    #[serde(default)]
    profile: ProfileId,
    task: Task,
    seed_paths: Vec<String>,
    steps: u64,
    tools: u64,
    request_seconds: u64,
    through_pressure: bool,
    stop_after_write: bool,
    resume: bool,
}

fn record_read(
    ledger: &mut Ledger,
    store: &mut SqliteStore,
    path: &str,
    text: &str,
    label: &str,
) -> Result<(), String> {
    let digest = sha256(text.as_bytes());
    let numbered: String = text
        .lines()
        .enumerate()
        .map(|(i, line)| format!("{} | {line}\n", i + 1))
        .collect();
    let mut result = ToolResult::new(
        ToolStatus::Ok,
        format!("{path} sha256={digest}\n{numbered}"),
    );
    result.file_read_sha256 = Some(Box::new(FileReadDigest(digest)));
    let intent = ToolIntent {
        execution_id: label.to_owned(),
        batch_id: None,
        call: ToolCall::ReadFile {
            path: path.into(),
            start_line: None,
            end_line: None,
        },
        effect: Effect::ReadOnly,
        replay: None,
    };
    ledger.record(store, Event::ToolStarted { intent }, &mut |_| {})?;
    ledger.record(
        store,
        Event::ToolFinished {
            execution_id: label.to_owned(),
            result,
            reconciled: false,
            unchanged_workspace_after_review_format: None,
        },
        &mut |_| {},
    )
}

async fn run(
    root: &Path,
    fixture: Fixture,
    binding: ModelBinding,
    mut bridge: impl ModelAdapter,
) -> Result<(), String> {
    let work = WorkControl::default();
    let workspace = Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work)?;
    let _lock = workspace
        .lock()?
        .ok_or("Fixture workspace is already running.")?;
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    let mut ledger = if fixture.resume {
        Ledger::replay(store.read(&fixture.task.id, 0)?)?
    } else {
        let mut ledger = Ledger::create(&mut store, fixture.task.clone(), None)?;
        if fixture.through_pressure {
            let before =
                fs::read_to_string(root.join("previous-source")).map_err(|e| e.to_string())?;
            record_read(
                &mut ledger,
                &mut store,
                "src/lib.rs",
                &before,
                "seed-old-source",
            )?;
        }
        for (index, path) in fixture.seed_paths.iter().enumerate() {
            let text = fs::read_to_string(workspace.root.join(path)).map_err(|e| e.to_string())?;
            record_read(
                &mut ledger,
                &mut store,
                path,
                &text,
                &format!("seed-{index}"),
            )?;
        }
        ledger
    };
    let artifacts = ArtifactStore::open(workspace.state.join("probe-artifacts"))?;
    let task = ledger.task.clone();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    let baseline = tools.snapshot(&work).await?;
    if !fixture.through_pressure && !fixture.resume {
        let call = ToolCall::Verify {
            criterion_id: "fixture-present".into(),
        };
        let intent = ToolIntent {
            execution_id: "seed-integrity-check".into(),
            batch_id: None,
            effect: tools
                .prepare(&call, &work)
                .map_err(|result| result.output)?,
            call,
            replay: None,
        };
        ledger.record(
            &mut store,
            Event::ToolStarted {
                intent: intent.clone(),
            },
            &mut |_| {},
        )?;
        let result = tools.execute(&intent, &work).await;
        if result.status != ToolStatus::Ok {
            return Err(result.output);
        }
        ledger.record(
            &mut store,
            Event::ToolFinished {
                execution_id: intent.execution_id,
                result,
                reconciled: false,
                unchanged_workspace_after_review_format: None,
            },
            &mut |_| {},
        )?;
    }

    let mut budget = Budget::for_model(&binding);
    budget.steps = fixture.steps;
    budget.tools = fixture.tools;
    budget.seconds = 1_800;
    budget.request_seconds = fixture.request_seconds;
    budget.output_tokens = 4_000;
    if fixture.through_pressure {
        budget.model_policy = budget
            .model_policy
            .map(|p| p.with_configured_window(96_000));
    }
    let run = Run {
        id: if fixture.resume {
            "probe-recovery".into()
        } else {
            "probe-first".into()
        },
        resumed_from: ledger.run.as_ref().map(|run| run.id.clone()),
        task_revision: ledger.task.revision,
        baseline,
        baseline_diff: None,
        model: binding,
        profile: fixture.profile,
        client: None,
        budget,
        user_input: if fixture.resume {
            "Resume the interrupted task. The edit was committed in the last run. Do not write again. Call verify with criterion_id threshold, then finish once it passes.".into()
        } else {
            String::new()
        },
        granted_commands: Vec::new(),
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let report = run_task(&mut ledger, &mut store, run, &mut bridge, &mut tools, RunControl {
        work: &work,
        on_event: |event: &Envelope| {
            if let Err(error) = emit(&json!({"event": event})) {
                eprintln!("Cannot record probe event: {error}");
                std::process::exit(74);
            }
            if fixture.stop_after_write && matches!(&event.event, Event::ToolFinished { result, .. } if result.status == ToolStatus::Ok) {
                // The SQLite append committed before the observer was invoked.
                std::process::exit(86);
            }
        },
        on_text: |_: &str| {},
    }).await?;
    emit(&json!({"report": report})).map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("Provide a fixture directory.")?;
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(root.join("fixture.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let replay = root.join("native-replay");
    let model = fixture.model.clone();
    if model == "gpt-6.2-sol" {
        let binding = ModelBinding::Responses {
            model: model.clone(),
            endpoint: OPENAI_ENDPOINT.into(),
            api_key_env: None,
        };
        let adapter = Responses::new(OPENAI_ENDPOINT, &model, None)?
            .with_replay(PrivateReplayStore::open(replay.clone())?);
        let bridge = Bridge::new(adapter, &replay, Some(Responses::decode_recorded_sse));
        return run(&root, fixture, binding, bridge).await;
    }
    let (vendor, endpoint, thinking) = match model.as_str() {
        "deepseek-flash" => (
            MessagesVendor::DeepSeek,
            DEEPSEEK_MESSAGES_ENDPOINT,
            MessagesThinking::Enabled,
        ),
        "glm-5.4" => (
            MessagesVendor::Anthropic,
            BIGMODEL_MESSAGES_ENDPOINT,
            MessagesThinking::Disabled,
        ),
        _ => return Err("Model is outside the B manifest.".into()),
    };
    let store = if thinking.is_disabled() {
        None
    } else {
        Some(PrivateReplayStore::open(replay.clone())?)
    };
    let binding = ModelBinding::Messages {
        vendor,
        model: model.clone(),
        endpoint: endpoint.into(),
        api_key_env: None,
        thinking,
    };
    let adapter = Messages::new(vendor, endpoint, &model, None, thinking, store)?;
    let bridge = Bridge::new(adapter, &replay, Some(Messages::decode_recorded_sse));
    run(&root, fixture, binding, bridge).await
}
