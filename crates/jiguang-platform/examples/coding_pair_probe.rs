//! Runs either frozen agent loop through the same externally budgeted transport.
use std::{fs, path::PathBuf};

use jiguang_core::{
    event::{Envelope, Ledger},
    model::{MessagesThinking, MessagesVendor, ModelBinding},
    model_policy::BIGMODEL_MESSAGES_ENDPOINT,
    ports::{ToolExecutor, WorkControl},
    profile::ProfileId,
    run::{Budget, Run, RunControl, RunLoop, run_task_with_loop},
    task::Task,
};
use jiguang_platform::{
    providers::messages::Messages,
    storage::{artifacts::ArtifactStore, sqlite::SqliteStore},
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde::Deserialize;
use serde_json::json;

#[path = "support/approved_transport.rs"]
mod approved_transport;
use approved_transport::{Bridge, emit};

#[derive(Deserialize)]
struct Case {
    task: Task,
    grants: Vec<Vec<String>>,
    minimal: bool,
    #[serde(default)]
    profile: ProfileId,
    steps: u64,
    tools: u64,
    seconds: u64,
    tokens: u64,
    output_tokens: u64,
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("Provide a private arm directory.")?;
    let fixture: Case =
        serde_json::from_slice(&fs::read(root.join("case.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let work = WorkControl::default();
    let workspace = Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work)?;
    let _lock = workspace
        .lock()?
        .ok_or("The arm already has an active run.")?;
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    let mut ledger = Ledger::create(&mut store, fixture.task.clone(), None)?;
    let artifacts = ArtifactStore::open(workspace.state.join("pair-artifacts"))?;
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &fixture.task,
        grants: &fixture.grants,
    };
    let baseline = tools.snapshot(&work).await?;
    let binding = ModelBinding::Messages {
        vendor: MessagesVendor::Anthropic,
        model: "glm-5.4".into(),
        endpoint: BIGMODEL_MESSAGES_ENDPOINT.into(),
        api_key_env: None,
        thinking: MessagesThinking::Disabled,
    };
    let mut budget = Budget::for_model(&binding);
    budget.steps = fixture.steps;
    budget.tools = fixture.tools;
    budget.seconds = fixture.seconds;
    budget.request_seconds = 240;
    budget.task_tokens = Some(fixture.tokens);
    budget.output_tokens = fixture.output_tokens;
    let run = Run {
        id: "coding-pair".into(),
        resumed_from: None,
        task_revision: fixture.task.revision,
        baseline,
        baseline_diff: None,
        model: binding,
        profile: fixture.profile,
        client: None,
        budget,
        user_input: String::new(),
        granted_commands: fixture.grants.clone(),
        format_on_closeout: None,
        review_before_completion: !fixture.minimal,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let adapter = Messages::new(
        MessagesVendor::Anthropic,
        BIGMODEL_MESSAGES_ENDPOINT,
        "glm-5.4",
        None,
        MessagesThinking::Disabled,
        None,
    )?;
    let mut bridge = Bridge::new(adapter, &root, Some(Messages::decode_stateless_sse));
    let report = run_task_with_loop(
        &mut ledger,
        &mut store,
        run,
        &mut bridge,
        &mut tools,
        RunControl {
            work: &work,
            on_event: |event: &Envelope| {
                if let Err(error) = emit(&json!({"event":event})) {
                    eprintln!("Cannot record agent event: {error}");
                    std::process::exit(74);
                }
            },
            on_text: |_: &str| {},
        },
        if fixture.minimal {
            RunLoop::Minimal
        } else {
            RunLoop::Jiguang
        },
    )
    .await?;
    emit(&json!({"report":report})).map_err(|e| e.to_string())
}
