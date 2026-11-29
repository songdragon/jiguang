use std::{
    env,
    fs::File,
    io::{self, IsTerminal},
    path::Path,
    process::Command,
};

use jiguang_core::{
    completion,
    event::{EventStore, Ledger},
    model::{ModelAdapter, ModelBinding, ModelTurn},
    ports::{ToolCall, ToolExecutor},
    run::{Budget, Run, RunControl, RunOutcome, RunReport, run_task},
    task::{AcceptanceCriterion, Task},
};
use jiguang_platform::{
    providers::{
        fake::ScriptedModel,
        responses::{OPENAI_ENDPOINT, Responses},
    },
    storage::{
        artifacts::{ArtifactStore, sha256},
        sqlite::SqliteStore,
    },
    tools::WorkspaceTools,
    workspace::Workspace,
};
use tokio_util::sync::CancellationToken;

use crate::{Action, BudgetOptions, Cli, CommandArgs, ModelOptions, render};

pub(crate) async fn dispatch(cli: Cli) -> Result<Option<RunOutcome>, String> {
    if let Action::Demo { early_stop } = cli.action {
        return demo(early_stop).await.map(Some);
    }
    let from = match cli.workspace {
        Some(path) => path,
        None => env::current_dir().map_err(|error| error.to_string())?,
    };
    let workspace = Workspace::discover(&from, cli.data_dir.as_deref())?;
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    match cli.action {
        Action::Run {
            goal,
            constraint,
            verify,
            allow_command,
            model,
            budget,
        } => {
            if goal.trim().is_empty() {
                return Err("Provide a coding task goal.".into());
            }
            let _lock = acquire(&workspace)?;
            let task = Task {
                id: new_id(),
                revision: 1,
                goal,
                constraints: constraint,
                acceptance_criteria: verify
                    .into_iter()
                    .enumerate()
                    .map(|(index, CommandArgs(argv))| AcceptanceCriterion {
                        id: format!("check-{}", index + 1),
                        requirement: format!("Successful exit for {argv:?}"),
                        argv,
                    })
                    .collect(),
                allowed_commands: allow_command.into_iter().map(|args| args.0).collect(),
            };
            let model = model.binding(None)?;
            let mut ledger = Ledger::create(&mut store, task)?;
            let run = NewRun {
                model,
                budget: budget.apply(Budget::default()),
                user_input: String::new(),
                grants: Vec::new(),
                acknowledge_uncertain: false,
            };
            execute(&workspace, &mut store, &mut ledger, run, None)
                .await
                .map(Some)
        }
        Action::Resume {
            task,
            input,
            allow_command,
            acknowledge_uncertain,
            model,
            budget,
        } => {
            let _lock = acquire(&workspace)?;
            let id = task_id(&store, task)?;
            let mut ledger = Ledger::replay(store.read(&id, 0)?)?;
            if ledger.outcome(false) == Some(RunOutcome::Completed)
                && completion::missing(&ledger.task, &ledger.history, &workspace.snapshot()?)
                    .is_empty()
            {
                return Err(
                    "This task already has passing checks on the current workspace.".into(),
                );
            }
            let previous = ledger.run.as_ref();
            let model = model.binding(previous.map(|run| &run.model))?;
            let budget = budget.apply(previous.map(|run| run.budget.clone()).unwrap_or_default());
            let mut user_input = previous
                .map(|run| run.user_input.clone())
                .unwrap_or_default();
            if let Some(input) = input {
                if !user_input.is_empty() {
                    user_input.push('\n');
                }
                user_input.push_str(&input);
            }
            let run = NewRun {
                model,
                budget,
                user_input,
                acknowledge_uncertain,
                grants: allow_command.into_iter().map(|args| args.0).collect(),
            };
            execute(&workspace, &mut store, &mut ledger, run, None)
                .await
                .map(Some)
        }
        Action::Status {
            task,
            events,
            after,
            json,
        } => {
            let id = task_id(&store, task)?;
            if events {
                for event in store.read(&id, after)? {
                    println!(
                        "{}",
                        serde_json::to_string(&event).map_err(|error| error.to_string())?
                    );
                }
                return Ok(None);
            }
            let probe = workspace.lock()?;
            let active = probe.is_none();
            let ledger = Ledger::replay(store.read(&id, 0)?)?;
            let (missing, snapshot_error) = match workspace.snapshot() {
                Ok(_) if ledger.pending.is_some() => (
                    Some(
                        ledger
                            .task
                            .acceptance_criteria
                            .iter()
                            .map(|criterion| criterion.id.clone())
                            .collect(),
                    ),
                    None,
                ),
                Ok(snapshot) => (
                    Some(completion::missing(
                        &ledger.task,
                        &ledger.history,
                        &snapshot,
                    )),
                    None,
                ),
                Err(error) => (None, Some(error)),
            };
            render::status(
                &ledger,
                &workspace,
                active,
                missing.as_deref(),
                snapshot_error.as_deref(),
                json,
            )?;
            Ok(None)
        }
        Action::Demo { .. } => unreachable!(),
    }
}

impl ModelOptions {
    fn binding(self, previous: Option<&ModelBinding>) -> Result<ModelBinding, String> {
        if let Some(script) = self.fake_script {
            let script = script
                .canonicalize()
                .map_err(|error| format!("Fake script: {error}"))?;
            let script = script
                .into_os_string()
                .into_string()
                .map_err(|_| "Fake script path must be UTF-8.")?;
            Ok(ModelBinding::Fake { script })
        } else if let Some(model) = self.model {
            let endpoint = self.endpoint.unwrap_or_else(|| OPENAI_ENDPOINT.into());
            let api_key_env = self
                .api_key_env
                .or_else(|| (endpoint == OPENAI_ENDPOINT).then(|| "OPENAI_API_KEY".into()));
            Ok(ModelBinding::Responses {
                model,
                endpoint,
                api_key_env,
            })
        } else {
            previous.cloned().ok_or_else(|| {
                "Select a model with --model or a local script with --fake-script.".into()
            })
        }
    }
}

impl BudgetOptions {
    fn apply(self, mut budget: Budget) -> Budget {
        budget.steps = self.max_steps.unwrap_or(budget.steps);
        budget.tools = self.max_tools.unwrap_or(budget.tools);
        budget.tokens = self.max_tokens.unwrap_or(budget.tokens);
        budget.seconds = self.timeout.unwrap_or(budget.seconds);
        budget.request_seconds = self.request_timeout.unwrap_or(budget.request_seconds);
        budget.input_bytes = self
            .max_input_bytes
            .map(|bytes| bytes as usize)
            .unwrap_or(budget.input_bytes);
        budget.output_tokens = self.max_output_tokens.unwrap_or(budget.output_tokens);
        budget
    }
}

struct NewRun {
    model: ModelBinding,
    budget: Budget,
    user_input: String,
    grants: Vec<Vec<String>>,
    acknowledge_uncertain: bool,
}

async fn execute(
    workspace: &Workspace,
    store: &mut SqliteStore,
    ledger: &mut Ledger,
    options: NewRun,
    demo_model: Option<ScriptedModel>,
) -> Result<RunOutcome, String> {
    let artifacts = ArtifactStore::open(workspace.state.join(&ledger.task.id).join("artifacts"))?;
    eprintln!("Task: {}", ledger.task.id);
    let task = ledger.task.clone();
    let mut tools = WorkspaceTools {
        workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &options.grants,
    };
    let reconciles_pending = ledger.pending.is_some();
    let baseline = if reconciles_pending {
        ledger
            .run
            .as_ref()
            .ok_or("A pending operation has no owning run.")?
            .baseline
            .clone()
    } else {
        workspace.snapshot()?
    };
    let baseline_diff = if reconciles_pending {
        None
    } else {
        tools.changes()?
    };
    let run = Run {
        id: new_id(),
        resumed_from: ledger.run.as_ref().map(|run| run.id.clone()),
        task_revision: task.revision,
        baseline,
        baseline_diff,
        model: options.model,
        budget: options.budget,
        user_input: options.user_input,
        granted_commands: options.grants.clone(),
        acknowledge_uncertain: options.acknowledge_uncertain,
    };
    let report = match &run.model {
        ModelBinding::Fake { script } => {
            let mut adapter = match demo_model {
                Some(model) => model,
                None => ScriptedModel::load(Path::new(script))?,
            };
            drive(ledger, store, run, &mut adapter, &mut tools).await?
        }
        ModelBinding::Responses {
            model,
            endpoint,
            api_key_env,
        } => {
            let key = api_key_env
                .as_ref()
                .map(|name| {
                    env::var(name)
                        .ok()
                        .filter(|key| !key.trim().is_empty())
                        .ok_or_else(|| format!("Set {name} to use this Responses endpoint."))
                })
                .transpose()?;
            let mut adapter = Responses::new(endpoint, model, key)?;
            drive(ledger, store, run, &mut adapter, &mut tools).await?
        }
    };
    render::report(&report, &artifacts);
    Ok(report.outcome)
}

async fn drive(
    ledger: &mut Ledger,
    store: &mut SqliteStore,
    run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut WorkspaceTools<'_>,
) -> Result<RunReport, String> {
    let cancel = CancellationToken::new();
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|error| format!("Install interrupt handler: {error}"))?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|error| format!("Install termination handler: {error}"))?;
    let listener = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            cancel.cancel();
        }
    });
    let interactive = io::stderr().is_terminal();
    let result = run_task(
        ledger,
        store,
        run,
        model,
        tools,
        RunControl {
            cancel: &cancel,
            on_event: render::event,
            on_text: |fragment: &str| {
                if interactive {
                    eprint!("{}", render::safe(fragment));
                }
            },
        },
    )
    .await;
    listener.abort();
    if interactive {
        eprintln!();
    }
    result
}

fn acquire(workspace: &Workspace) -> Result<File, String> {
    workspace
        .lock()?
        .ok_or_else(|| "Another Jiguang run holds this Git workspace.".into())
}

fn task_id(store: &SqliteStore, id: Option<String>) -> Result<String, String> {
    id.map(Ok).unwrap_or_else(|| store.latest_task())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn demo(early_stop: bool) -> Result<RunOutcome, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = dir.path().join("fixture");
    std::fs::create_dir(&root).map_err(|error| error.to_string())?;
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .map_err(|error| format!("Create demo Git workspace: {error}"))?;
    if !init.success() {
        return Err("Could not initialize demo Git workspace.".into());
    }

    const FILE: &str = "src/lib.rs";
    const BEFORE: &str = "pub fn is_adult(age: u8) -> bool { age > 18 }\n";
    const AFTER: &str = "pub fn is_adult(age: u8) -> bool { age >= 18 }\n";
    const CHECK: &str = "verify-boundary";
    std::fs::create_dir(root.join("src")).map_err(|error| error.to_string())?;
    std::fs::write(root.join(FILE), BEFORE).map_err(|error| error.to_string())?;
    let expected = dir.path().join("expected");
    std::fs::write(&expected, AFTER).map_err(|error| error.to_string())?;

    let workspace = Workspace::discover(&root, Some(&dir.path().join("data")))?;
    let _lock = acquire(&workspace)?;
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    let mut ledger = Ledger::create(
        &mut store,
        Task {
            id: new_id(),
            revision: 1,
            goal: "Fix the age boundary so 18 counts as an adult.".into(),
            constraints: vec![format!("Only edit {FILE}.")],
            acceptance_criteria: vec![AcceptanceCriterion {
                id: CHECK.into(),
                requirement: "Fixture contents match the expected change.".into(),
                argv: vec![
                    "cmp".into(),
                    FILE.into(),
                    expected.to_string_lossy().into_owned(),
                ],
            }],
            allowed_commands: Vec::new(),
        },
    )?;
    let mut script = vec![
        ModelTurn::Tool {
            call: ToolCall::ReadFile {
                path: FILE.into(),
                start_line: None,
                end_line: None,
            },
        },
        ModelTurn::Tool {
            call: ToolCall::WriteFile {
                path: FILE.into(),
                contents: AFTER.into(),
                expected_sha256: Some(sha256(BEFORE.as_bytes())),
            },
        },
    ];
    if !early_stop {
        script.push(ModelTurn::Tool {
            call: ToolCall::Verify {
                criterion_id: CHECK.into(),
            },
        });
    }
    script.extend((0..3).map(|_| ModelTurn::Finish {
        message: "The boundary fix is complete.".into(),
    }));
    let run = NewRun {
        model: ModelBinding::Fake {
            script: "demo".into(),
        },
        budget: Budget::default(),
        user_input: String::new(),
        grants: Vec::new(),
        acknowledge_uncertain: false,
    };
    let outcome = execute(
        &workspace,
        &mut store,
        &mut ledger,
        run,
        Some(ScriptedModel::new(script)),
    )
    .await?;
    if outcome == RunOutcome::Completed {
        println!("Fixture contents match the expected change.");
    }
    Ok(outcome)
}
