use std::{
    env,
    io::{self, IsTerminal},
    path::Path,
    process::{Command, ExitCode},
    time::Duration,
};

use jiguang_core::{
    completion,
    event::{Event, EventStore, Ledger},
    model::{MessagesThinking, MessagesVendor, ModelAdapter, ModelBinding, ModelTurn},
    model_policy::{BIGMODEL_MESSAGES_ENDPOINT, RequestPolicy, is_flash_model},
    ports::{Effect, ToolCall, ToolExchange, ToolExecutor, ToolStatus, WorkControl, WorkStop},
    profile::ProfileId,
    run::{
        Budget, Run, RunControl, RunLoop, RunOutcome, RunReport, RunSettings,
        requires_solution_workflow, run_local_resume, run_task_with_loop,
    },
    task::{AcceptanceCriterion, Task},
};
use jiguang_platform::{
    providers::{
        fake::ScriptedModel,
        messages::{ANTHROPIC_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, Messages},
        responses::{DEEPSEEK_ENDPOINT, OPENAI_ENDPOINT, Responses},
    },
    storage::{
        artifacts::{ArtifactStore, sha256},
        replay::PrivateReplayStore,
        sqlite::SqliteStore,
    },
    tools::WorkspaceTools,
    workspace::{Workspace, WorktreeGuard},
};
use tokio::time::Instant;

#[cfg(all(test, target_os = "macos"))]
#[path = "workbench_tests.rs"]
mod workbench_tests;

use crate::{
    Action, BudgetOptions, Cli, CommandArgs, ModelOptions, ProfileChoice, ProtocolChoice, Provider,
    ThinkingChoice, inspection, render, task_file::TaskContract,
};

pub(crate) async fn dispatch(cli: Cli) -> Result<ExitCode, String> {
    // Give the TUI its native terminal/signal lifecycle, independent of model execution.
    match cli.action {
        Action::Workbench(command) => return native(command, cli.workspace, cli.data_dir).await,
        Action::Daemon => {
            return native(baize_cli::Cli::daemon(), cli.workspace, cli.data_dir).await;
        }
        _ => {}
    }
    let work = WorkControl::default();
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|error| format!("Install interrupt handler: {error}"))?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|error| format!("Install termination handler: {error}"))?;
    let listener = tokio::spawn({
        let cancel = work.cancel.clone();
        async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            cancel.cancel();
        }
    });
    let result = dispatch_with_control(cli, &work).await;
    listener.abort();
    match result {
        Err(_) if work.cancel.is_cancelled() => Ok(ExitCode::from(130)),
        Ok(None | Some(RunOutcome::Completed)) => Ok(ExitCode::SUCCESS),
        Ok(Some(RunOutcome::Cancelled)) => Ok(ExitCode::from(130)),
        Ok(Some(_)) => Ok(ExitCode::FAILURE),
        Err(error) => Err(error),
    }
}

async fn native(
    command: baize_cli::Cli,
    workspace: Option<std::path::PathBuf>,
    data: Option<std::path::PathBuf>,
) -> Result<ExitCode, String> {
    if workspace.is_some() || data.is_some() {
        return Err("Start the workbench from your repository. Use its --path option where available and JIGUANG_DATA_DIR for project and session data.".into());
    }
    baize_cli::dispatch_with_engine(command, Some(workbench_run))
        .await
        .map_err(|e| format!("{e:#}"))
}

async fn dispatch_with_control(cli: Cli, work: &WorkControl) -> Result<Option<RunOutcome>, String> {
    if let Action::Demo {
        early_stop,
        model,
        budget,
    } = cli.action
    {
        return demo(early_stop, model, budget, work).await.map(Some);
    }
    let from = match cli.workspace {
        Some(path) => path,
        None => env::current_dir().map_err(|error| error.to_string())?,
    };
    let data_dir = cli
        .data_dir
        .or_else(|| env::var_os("JIGUANG_DATA_DIR").map(Into::into));
    let workspace = Workspace::discover(&from, data_dir.as_deref(), work)?;
    match cli.action {
        Action::Project(command) => {
            return crate::project::dispatch(command, &workspace, work).await;
        }
        Action::Today => {
            return crate::project::today(&workspace, work).await;
        }
        _ => {}
    }
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    match cli.action {
        Action::Run {
            goal,
            project,
            task_file,
            constraint,
            verify,
            accept,
            allow_command,
            format_on_closeout,
            review_before_completion,
            minimal_loop,
            max_runs,
            model,
            budget,
        } => {
            let _lock = acquire(&workspace)?;
            let mut contract = match task_file {
                Some(path) => TaskContract::read(&path)?,
                None => TaskContract {
                    goal: goal.ok_or("Provide a coding task goal.")?,
                    documents: None,
                    constraints: constraint,
                    acceptance_criteria: checks(verify, accept),
                },
            };
            if contract.goal.trim().is_empty() {
                return Err("Provide a coding task goal.".into());
            }
            if minimal_loop && max_runs != 1 {
                return Err("--minimal-loop requires exactly one run.".into());
            }
            let bound = crate::project::attach(&workspace, project, &mut contract, work).await?;
            let task = Task {
                id: new_id(),
                revision: 1,
                goal: contract.goal,
                constraints: contract.constraints,
                acceptance_criteria: contract.acceptance_criteria,
                allowed_commands: allow_command.into_iter().map(|args| args.0).collect(),
            };
            let profile_choice = model.profile;
            let model = model.binding(None)?;
            let profile = resolve_profile(profile_choice, &model, None)?;
            let budget = budget.apply(
                Budget::for_model(&model).with_coding_requests(&model),
                &model,
            );
            let settings = RunSettings {
                model,
                profile,
                budget,
            };
            let documents = jiguang_platform::tools::register_documents(
                &workspace,
                &task.id,
                contract.documents.unwrap_or_default(),
                work,
            )?;
            let mut ledger =
                Ledger::create_with_documents(&mut store, task, Some(settings.clone()), documents)?;
            if let Some(project) = bound {
                project.bind_task(&ledger.task.id)?;
            }
            let run = NewRun {
                run_loop: if minimal_loop {
                    RunLoop::Minimal
                } else {
                    RunLoop::Jiguang
                },
                settings,
                user_input: String::new(),
                grants: Vec::new(),
                format_on_closeout,
                review_before_completion,
                repair_regression: None,
                acknowledge_uncertain: false,
            };
            execute_runs(&workspace, &mut store, &mut ledger, run, max_runs, work)
                .await
                .map(Some)
        }
        Action::Resume {
            task,
            input,
            clear_input,
            allow_command,
            format_on_closeout,
            review_before_completion,
            repair_regression,
            acknowledge_uncertain,
            max_runs,
            model,
            budget,
        } => {
            let _lock = acquire(&workspace)?;
            let id = task_id(&store, task)?;
            let mut ledger = Ledger::replay(store.read(&id, 0)?)?;
            let previous = ledger.resume_settings();
            let profile_choice = match model.profile {
                None | Some(ProfileChoice::Auto) if requires_solution_workflow(&ledger) => Some(
                    if previous
                        .as_ref()
                        .is_some_and(|run| run.profile == ProfileId::Adaptive)
                    {
                        ProfileChoice::Adaptive
                    } else {
                        ProfileChoice::BaselineV4
                    },
                ),
                explicit => explicit,
            };
            let explicitly_selected = model.model.is_some();
            let model = model.binding(previous.as_ref().map(|settings| &settings.model))?;
            let profile = resolve_profile(profile_choice, &model, previous.as_ref())?;
            let mut budget = budget.apply_to_resume(previous, &model);
            if explicitly_selected {
                budget = budget.with_coding_requests(&model);
            }
            let mut user_input = ledger
                .run
                .as_ref()
                .filter(|_| !clear_input)
                .map(|run| run.user_input.clone())
                .unwrap_or_default();
            let repair_regression = if let Some(criterion_id) = repair_regression {
                Some(jiguang_core::run::RequestedRegressionRepair {
                    criterion_id,
                    reason: input.ok_or("Provide the regression finding in --input.")?,
                })
            } else {
                if let Some(input) = input {
                    if !user_input.is_empty() {
                        user_input.push('\n');
                    }
                    user_input.push_str(&input);
                }
                None
            };
            let run = NewRun {
                run_loop: RunLoop::Jiguang,
                settings: RunSettings {
                    model,
                    profile,
                    budget,
                },
                user_input,
                acknowledge_uncertain,
                grants: allow_command.into_iter().map(|args| args.0).collect(),
                format_on_closeout,
                review_before_completion: review_before_completion
                    || repair_regression.is_some()
                    || ledger
                        .run
                        .as_ref()
                        .is_some_and(|run| run.review_before_completion),
                repair_regression,
            };
            execute_runs(&workspace, &mut store, &mut ledger, run, max_runs, work)
                .await
                .map(Some)
        }
        Action::Revise {
            task,
            task_file,
            goal,
            constraint,
            clear_constraints,
            verify,
            accept,
        } => {
            let _lock = acquire(&workspace)?;
            let id = task_id(&store, task)?;
            let mut ledger = Ledger::replay(store.read(&id, 0)?)?;
            let mut updated = ledger.task.clone();
            let mut documents = None;
            if let Some(path) = task_file {
                let mut contract = TaskContract::read(&path)?;
                if let Some(input) = contract.documents.take() {
                    documents = Some(jiguang_platform::tools::register_documents(
                        &workspace, &id, input, work,
                    )?);
                }
                contract.replace(&mut updated);
            } else {
                if let Some(goal) = goal {
                    updated.goal = goal;
                }
                if clear_constraints || !constraint.is_empty() {
                    updated.constraints = constraint;
                }
                if !verify.is_empty() || !accept.is_empty() {
                    updated.acceptance_criteria = checks(verify, accept);
                }
            }
            if updated == ledger.task
                && documents
                    .as_deref()
                    .is_none_or(|items| items == ledger.documents())
            {
                return Err("No task changes specified.".into());
            }
            updated.revision = updated
                .revision
                .checked_add(1)
                .ok_or("Task revision exhausted.")?;
            ledger.record(
                &mut store,
                Event::TaskRevised {
                    task: updated,
                    documents,
                },
                &mut |_| {},
            )?;
            println!(
                "Revised task {} to revision {}.",
                render::safe(&ledger.task.id),
                ledger.task.revision
            );
            Ok(None)
        }
        Action::Status {
            task,
            events,
            after,
            json,
        } => {
            let id = task_id(&store, task)?;
            inspection::status(&store, &workspace, id, events, after, json, work).await?;
            Ok(None)
        }
        Action::Tasks { limit, json, query } => {
            inspection::tasks(&store, limit, json, query.as_deref())?;
            Ok(None)
        }
        Action::Today
        | Action::Demo { .. }
        | Action::Project(_)
        | Action::Workbench(_)
        | Action::Daemon => {
            unreachable!()
        }
    }
}

fn checks(verify: Vec<CommandArgs>, accept: Vec<AcceptanceCriterion>) -> Vec<AcceptanceCriterion> {
    verify
        .into_iter()
        .enumerate()
        .map(|(index, CommandArgs(argv))| AcceptanceCriterion {
            id: format!("check-{}", index + 1),
            requirement: format!("Successful exit for {argv:?}"),
            argv,
            kind: None,
            after_write: None,
        })
        .chain(accept)
        .collect()
}

impl ModelOptions {
    pub(crate) fn binding(self, previous: Option<&ModelBinding>) -> Result<ModelBinding, String> {
        if let Some(script) = self.fake_script {
            if self
                .provider
                .is_some_and(|provider| provider != Provider::Fake)
            {
                return Err("--fake-script requires the Fake provider.".into());
            }
            let script = script
                .canonicalize()
                .map_err(|error| format!("Fake script: {error}"))?;
            let script = script
                .into_os_string()
                .into_string()
                .map_err(|_| "Fake script path must be UTF-8.")?;
            return Ok(ModelBinding::Fake { script });
        }
        if self.provider == Some(Provider::Fake) {
            return Err("Select a Fake script with --fake-script.".into());
        }
        let Some(model) = self.model else {
            if self.provider.is_some() {
                return Err("Select a model ID with --model.".into());
            }
            return previous.cloned().ok_or_else(|| {
                "Select a model with --model or a local script with --fake-script.".into()
            });
        };

        let provider = self.provider.unwrap_or(Provider::OpenAi);
        let (default_endpoint, default_key, messages_vendor) = match (provider, self.protocol) {
            (Provider::OpenAi, None | Some(ProtocolChoice::Responses)) => {
                (OPENAI_ENDPOINT, "OPENAI_API_KEY", None)
            }
            (Provider::DeepSeek, None | Some(ProtocolChoice::Responses)) => {
                (DEEPSEEK_ENDPOINT, "DEEPSEEK_API_KEY", None)
            }
            (Provider::DeepSeek, Some(ProtocolChoice::Messages)) => (
                DEEPSEEK_MESSAGES_ENDPOINT,
                "DEEPSEEK_API_KEY",
                Some(MessagesVendor::DeepSeek),
            ),
            (Provider::BigModel, None | Some(ProtocolChoice::Messages)) => (
                BIGMODEL_MESSAGES_ENDPOINT,
                "GLM_API_KEY",
                Some(MessagesVendor::Anthropic),
            ),
            (Provider::Anthropic, None | Some(ProtocolChoice::Messages)) => (
                ANTHROPIC_ENDPOINT,
                "ANTHROPIC_API_KEY",
                Some(MessagesVendor::Anthropic),
            ),
            _ => return Err("The selected provider does not support this protocol.".into()),
        };
        let endpoint = self.endpoint.unwrap_or_else(|| default_endpoint.into());
        // A custom endpoint receives only credentials explicitly selected by the caller.
        let api_key_env = self
            .api_key_env
            .or_else(|| (endpoint == default_endpoint).then(|| default_key.into()));
        if let Some(vendor) = messages_vendor {
            let prefix_bound = Messages::requires_prefix_replay(vendor, &model);
            let registered_coding = RequestPolicy::supports_messages(vendor, &model, &endpoint);
            if provider == Provider::BigModel
                && registered_coding
                && self.thinking == Some(ThinkingChoice::Disabled)
            {
                return Err("Official GLM-5.4 requires thinking to be enabled.".into());
            }
            let thinking = match self.thinking {
                None if registered_coding => MessagesThinking::Enabled,
                Some(ThinkingChoice::Enabled)
                    if registered_coding
                        || (vendor == MessagesVendor::DeepSeek
                            && (is_flash_model(&model) || model == "deepseek-v4-pro")) =>
                {
                    MessagesThinking::Enabled
                }
                Some(ThinkingChoice::Enabled) => {
                    return Err(
                        "Enabled thinking requires an official GLM-5.4 route or DeepSeek Flash/V4 Pro on Messages.".into(),
                    );
                }
                Some(ThinkingChoice::Adaptive)
                    if prefix_bound
                        || (vendor == MessagesVendor::Anthropic && model == "claude-sonnet-5") =>
                {
                    MessagesThinking::Adaptive
                }
                Some(ThinkingChoice::Adaptive) => {
                    return Err(
                        "Adaptive thinking requires Claude Sonnet 5 or Sonnet 5.5 on Anthropic Messages.".into(),
                    );
                }
                None if prefix_bound => MessagesThinking::Adaptive,
                Some(ThinkingChoice::Disabled) if prefix_bound => {
                    return Err(
                        "Claude Sonnet 5.5 requires adaptive thinking on Anthropic Messages."
                            .into(),
                    );
                }
                None | Some(ThinkingChoice::Disabled) => MessagesThinking::Disabled,
            };
            Ok(ModelBinding::Messages {
                vendor,
                model,
                endpoint,
                api_key_env,
                thinking,
            })
        } else if self.thinking.is_some() {
            Err("Select Messages to customize thinking mode.".into())
        } else if provider == Provider::DeepSeek {
            Ok(ModelBinding::DeepSeek {
                model,
                endpoint,
                api_key_env,
            })
        } else {
            Ok(ModelBinding::Responses {
                model,
                endpoint,
                api_key_env,
            })
        }
    }
}

impl BudgetOptions {
    fn apply_to_resume(self, previous: Option<RunSettings>, binding: &ModelBinding) -> Budget {
        let base = previous.map_or_else(
            || Budget::for_model(binding),
            |settings| {
                let explicit_run_cap = !settings.budget.uses_task_token_budget()
                    && self.max_tokens.is_some()
                    && self.context_window_tokens.is_none();
                let mut budget = settings.budget.rebind_model(&settings.model, binding);
                if explicit_run_cap && budget.model_policy.is_some() {
                    budget.per_run_token_limit = true;
                }
                budget
            },
        );
        self.apply(base, binding)
    }

    pub(crate) fn apply(self, mut budget: Budget, binding: &ModelBinding) -> Budget {
        if let Some(tokens) = self.context_window_tokens {
            let policy = budget.model_policy.take().unwrap_or_else(|| {
                jiguang_core::model_policy::ModelContextPolicy::resolve(binding)
            });
            budget.model_policy = Some(policy.with_configured_window(tokens));
        }
        let task_scoped = budget.uses_task_token_budget();
        if let Some(limits) = &mut budget.configured_model_limits {
            limits.input_bytes |= self.max_input_bytes.is_some();
            limits.output_tokens |= self.max_output_tokens.is_some();
            limits.run_tokens |= self.max_tokens.is_some() && !task_scoped;
        }
        if let Some(tokens) = self.max_tokens {
            if task_scoped {
                budget.task_tokens = Some(tokens);
            } else {
                budget.tokens = tokens;
            }
        }
        budget.steps = self.max_steps.unwrap_or(budget.steps);
        budget.tools = self.max_tools.unwrap_or(budget.tools);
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

pub(crate) fn resolve_profile(
    choice: Option<ProfileChoice>,
    binding: &ModelBinding,
    previous: Option<&RunSettings>,
) -> Result<ProfileId, String> {
    let profile = match choice {
        Some(ProfileChoice::Auto | ProfileChoice::Adaptive) => ProfileId::Adaptive,
        Some(ProfileChoice::Baseline) => ProfileId::BaselineV1,
        Some(ProfileChoice::BaselineV2) => ProfileId::BaselineV2,
        Some(ProfileChoice::BaselineV3) => ProfileId::BaselineV3,
        Some(ProfileChoice::BaselineV4) => ProfileId::BaselineV4,
        Some(ProfileChoice::OpenAiResponsesV1) => ProfileId::OpenAiResponsesV1,
        Some(ProfileChoice::OpenAiResponsesV2) => ProfileId::OpenAiResponsesV2,
        Some(ProfileChoice::OpenAiResponsesV3) => ProfileId::OpenAiResponsesV3,
        Some(ProfileChoice::OpenAiResponsesV4) => ProfileId::OpenAiResponsesV4,
        Some(ProfileChoice::OpenAiResponsesV5) => ProfileId::OpenAiResponsesV5,
        Some(ProfileChoice::OpenAiResponsesV6) => ProfileId::OpenAiResponsesV6,
        Some(ProfileChoice::OpenAiResponsesV7) => ProfileId::OpenAiResponsesV7,
        Some(ProfileChoice::OpenAiResponsesV8) => ProfileId::OpenAiResponsesV8,
        Some(ProfileChoice::OpenAiResponsesV9) => ProfileId::OpenAiResponsesV9,
        Some(ProfileChoice::DeepSeekV4Pro) => ProfileId::DeepSeekV4ProV1,
        Some(ProfileChoice::DeepSeekV4ProV2) => ProfileId::DeepSeekV4ProV2,
        Some(ProfileChoice::DeepSeekFlashMessages) => ProfileId::DeepSeekFlashMessagesV1,
        Some(ProfileChoice::DeepSeekFlashMessagesV2) => ProfileId::DeepSeekFlashMessagesV2,
        Some(ProfileChoice::DeepSeekFlashMessagesV3) => ProfileId::DeepSeekFlashMessagesV3,
        Some(ProfileChoice::DeepSeekFlashMessagesV4) => ProfileId::DeepSeekFlashMessagesV4,
        Some(ProfileChoice::DeepSeekFlashMessagesV5) => ProfileId::DeepSeekFlashMessagesV5,
        Some(ProfileChoice::DeepSeekFlashMessagesV7) => ProfileId::DeepSeekFlashMessagesV7,
        Some(ProfileChoice::DeepSeekFlashMessagesV8) => ProfileId::DeepSeekFlashMessagesV8,
        Some(ProfileChoice::DeepSeekFlashMessagesV9) => ProfileId::DeepSeekFlashMessagesV9,
        Some(ProfileChoice::DeepSeekFlashMessagesV10) => ProfileId::DeepSeekFlashMessagesV10,
        Some(ProfileChoice::DeepSeekFlashMessagesV11) => ProfileId::DeepSeekFlashMessagesV11,
        Some(ProfileChoice::DeepSeekFlashMessagesV12) => ProfileId::DeepSeekFlashMessagesV12,
        Some(ProfileChoice::DeepSeekFlashMessagesV13) => ProfileId::DeepSeekFlashMessagesV13,
        Some(ProfileChoice::DeepSeekFlashMessagesV14) => ProfileId::DeepSeekFlashMessagesV14,
        Some(ProfileChoice::DeepSeekFlashMessagesV15) => ProfileId::DeepSeekFlashMessagesV15,
        Some(ProfileChoice::DeepSeekFlashMessagesV16) => ProfileId::DeepSeekFlashMessagesV16,
        Some(ProfileChoice::DeepSeekFlashMessagesV17) => ProfileId::DeepSeekFlashMessagesV17,
        Some(ProfileChoice::DeepSeekFlashMessagesV18) => ProfileId::DeepSeekFlashMessagesV18,
        Some(ProfileChoice::DeepSeekFlashMessagesV19) => ProfileId::DeepSeekFlashMessagesV19,
        // A structured solution belongs to the task. Its provider-specific
        // request history is still checked against the new model binding.
        None => previous
            .filter(|run| run.model == *binding || run.profile.uses_solution())
            .map_or(ProfileId::Adaptive, |run| run.profile),
    };
    if !profile.supports(binding) {
        return Err(format!(
            "Model binding does not support profile {}.",
            profile.label()
        ));
    }
    Ok(profile)
}

fn model_key(binding: &ModelBinding) -> Result<Option<String>, String> {
    let env_name = match binding {
        ModelBinding::Responses { api_key_env, .. }
        | ModelBinding::DeepSeek { api_key_env, .. }
        | ModelBinding::Messages { api_key_env, .. } => api_key_env.as_deref(),
        ModelBinding::Fake { .. } => None,
    };
    env_name
        .map(|name| {
            env::var(name)
                .ok()
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| format!("Set {name} to use this model endpoint."))
        })
        .transpose()
}

// Called on the daemon's blocking worker with the original dispatch lock held.
// Reuse the exact same ledger, request policy, tools and checks as 'run --project'.
fn workbench_run(
    job: jiguang_project::EngineJob,
    work: WorkControl,
) -> Result<(RunOutcome, Option<RunReport>), String> {
    let jiguang_project::EngineJob {
        workspace,
        settings,
        task,
    } = job;
    let mut store = SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?;
    let mut ledger =
        Ledger::create_with_documents(&mut store, task, Some(settings.clone()), vec![])?;
    let run = NewRun {
        run_loop: RunLoop::Jiguang,
        settings,
        user_input: String::new(),
        grants: vec![],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let outcome = tokio::runtime::Handle::current().block_on(execute_runs(
        &workspace,
        &mut store,
        &mut ledger,
        run,
        1,
        &work,
    ))?;
    Ok((outcome, ledger.current_report().cloned()))
}

struct NewRun {
    run_loop: RunLoop,
    settings: RunSettings,
    user_input: String,
    grants: Vec<Vec<String>>,
    format_on_closeout: Option<String>,
    review_before_completion: bool,
    repair_regression: Option<jiguang_core::run::RequestedRegressionRepair>,
    acknowledge_uncertain: bool,
}

async fn execute_runs(
    workspace: &Workspace,
    store: &mut SqliteStore,
    ledger: &mut Ledger,
    mut options: NewRun,
    max_runs: u8,
    work: &WorkControl,
) -> Result<RunOutcome, String> {
    // Daemon turns use their prefixed event ID as task ID, including CLI resumes.
    if ledger.task.id.starts_with("evt_") {
        let project = jiguang_project::Project::open(workspace)?;
        if max_runs != 1 {
            return Err(
                "Workbench authorization covers one run per invocation. Use --max-runs 1.".into(),
            );
        }
        let previous = ledger.resume_settings();
        store.set_pricing(project.authorize_run(
            &ledger.task,
            &mut options.settings,
            previous.as_ref(),
        )?)?;
    }
    let start = ledger.history.len();
    let result = drive_runs(workspace, store, ledger, options, max_runs, work).await;
    jiguang_project::Project::capture_run(workspace, ledger, start, work).await?;
    result
}

async fn drive_runs(
    workspace: &Workspace,
    store: &mut SqliteStore,
    ledger: &mut Ledger,
    mut options: NewRun,
    max_runs: u8,
    work: &WorkControl,
) -> Result<RunOutcome, String> {
    let chain_start = ledger.history.len();
    for remaining in (1..max_runs).rev() {
        let history_start = ledger.history.len();
        let next = NewRun {
            run_loop: options.run_loop,
            settings: options.settings.clone(),
            user_input: options.user_input.clone(),
            grants: std::mem::take(&mut options.grants),
            format_on_closeout: options.format_on_closeout.take(),
            review_before_completion: options.review_before_completion,
            repair_regression: options.repair_regression.take(),
            acknowledge_uncertain: std::mem::take(&mut options.acknowledge_uncertain),
        };
        let outcome = execute(workspace, store, ledger, next, None, work).await?;
        if outcome != RunOutcome::BudgetExhausted {
            return Ok(outcome);
        }
        if let Some(reason) =
            continuation_stop_reason(&options.settings.budget, ledger, chain_start, history_start)
        {
            eprintln!("Stopping automatic continuation: {reason}.");
            return Ok(outcome);
        }
        if work.cancel.is_cancelled() {
            return Ok(early_stop(WorkStop::Cancelled));
        }
        eprintln!("Continuing after budget exhaustion ({remaining} additional runs left).");
    }
    execute(workspace, store, ledger, options, None, work).await
}

fn continuation_stop_reason(
    budget: &Budget,
    ledger: &Ledger,
    chain_start: usize,
    history_start: usize,
) -> Option<&'static str> {
    if budget.task_token_budget_exhausted(ledger) {
        return Some("the task token budget cannot fund another model request");
    }
    let current = &ledger.history[history_start..];
    if ledger.pending.is_some()
        || ledger.pending_batch.is_some()
        || current.iter().any(|exchange| {
            matches!(
                exchange.result.status,
                ToolStatus::NeedsApproval | ToolStatus::Conflict | ToolStatus::Uncertain
            )
        })
    {
        return Some("a tool requires intervention");
    }
    let earlier = &ledger.history[chain_start..history_start];
    (!current
        .iter()
        .any(|exchange| adds_progress(exchange, earlier)))
    .then_some("no new progress")
}

fn adds_progress(exchange: &ToolExchange, earlier: &[ToolExchange]) -> bool {
    let result = &exchange.result;
    if matches!(exchange.intent.call, ToolCall::Verify { .. }) {
        return result.verification_evidence.as_ref().is_some_and(|check| {
            check.exit_code.is_some()
                && check.after.as_ref() == Some(&check.before)
                && !earlier
                    .iter()
                    .any(|previous| previous.result.verification_evidence.as_ref() == Some(check))
        });
    }
    if result.status != ToolStatus::Ok {
        return false;
    }
    match &exchange.intent.effect {
        Effect::ReadOnly => !earlier.iter().any(|previous| {
            previous.intent.call == exchange.intent.call && previous.result == *result
        }),
        Effect::Files(changes) => changes
            .iter()
            .any(|change| change.before.as_ref() != Some(&change.after)),
        Effect::Command => true,
    }
}

async fn execute(
    workspace: &Workspace,
    store: &mut SqliteStore,
    ledger: &mut Ledger,
    options: NewRun,
    demo_model: Option<ScriptedModel>,
    invocation: &WorkControl,
) -> Result<RunOutcome, String> {
    let RunSettings {
        model,
        profile,
        budget,
    } = options.settings;
    let work = WorkControl {
        cancel: invocation.cancel.clone(),
        deadline: Some(Instant::now() + Duration::from_secs(budget.seconds)),
    };
    let task_state = workspace.state.join(&ledger.task.id);
    let artifacts = ArtifactStore::open(task_state.join("artifacts"))?;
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
        let snapshot = tools.snapshot(&work).await;
        if let Some(stop) = work.stopped() {
            return Ok(early_stop(stop));
        }
        snapshot?
    };
    if options.repair_regression.is_none()
        && ledger.outcome(false) == Some(RunOutcome::Completed)
        && completion::missing(&ledger.task, &ledger.history, &baseline).is_empty()
        && (!options.review_before_completion
            || ledger
                .run
                .as_ref()
                .is_some_and(|run| run.review_before_completion))
    {
        return Err("This task already has passing checks on the current workspace.".into());
    }
    let baseline_diff = if reconciles_pending {
        None
    } else {
        let diff = tools.changes(&work).await;
        if let Some(stop) = work.stopped() {
            return Ok(early_stop(stop));
        }
        diff?
    };
    if let Some(stop) = work.stopped() {
        return Ok(early_stop(stop));
    }
    let run = Run {
        id: new_id(),
        resumed_from: ledger.run.as_ref().map(|run| run.id.clone()),
        task_revision: task.revision,
        baseline,
        baseline_diff,
        model,
        profile,
        client: None,
        budget,
        user_input: options.user_input,
        granted_commands: options.grants.clone(),
        format_on_closeout: options.format_on_closeout,
        review_before_completion: options.review_before_completion,
        repair_regression: options.repair_regression,
        acknowledge_uncertain: options.acknowledge_uncertain,
    };
    let key = match model_key(&run.model) {
        Ok(key) => key,
        Err(error) => {
            let Some(report) = run_local_resume(
                ledger,
                store,
                run,
                &mut tools,
                RunControl {
                    work: &work,
                    on_event: render::event,
                    on_text: |_: &str| {},
                },
                &error,
            )
            .await?
            else {
                return Err(error);
            };
            render::report(&report, &artifacts);
            return Ok(report.outcome);
        }
    };
    let report = match &run.model {
        ModelBinding::Fake { script } => {
            let mut adapter = match demo_model {
                Some(model) => model,
                None => ScriptedModel::load(Path::new(script))?,
            };
            drive(
                ledger,
                store,
                run,
                &mut adapter,
                &mut tools,
                &work,
                options.run_loop,
            )
            .await?
        }
        ModelBinding::Responses {
            model, endpoint, ..
        }
        | ModelBinding::DeepSeek {
            model, endpoint, ..
        } => {
            let mut adapter = responses_adapter(&run, model, endpoint, key, &task_state)?;
            drive(
                ledger,
                store,
                run,
                &mut adapter,
                &mut tools,
                &work,
                options.run_loop,
            )
            .await?
        }
        ModelBinding::Messages { .. } => {
            let mut adapter = messages_adapter(&run, key, &task_state)?;
            drive(
                ledger,
                store,
                run,
                &mut adapter,
                &mut tools,
                &work,
                options.run_loop,
            )
            .await?
        }
    };
    render::report(&report, &artifacts);
    Ok(report.outcome)
}

fn messages_adapter(run: &Run, key: Option<String>, task_state: &Path) -> Result<Messages, String> {
    let ModelBinding::Messages {
        vendor,
        model,
        endpoint,
        thinking,
        ..
    } = &run.model
    else {
        return Err("Expected a Messages model.".into());
    };
    let replay = if thinking.is_disabled() {
        None
    } else {
        Some(PrivateReplayStore::open(
            task_state.join("private-model-replay"),
        )?)
    };
    Messages::new(*vendor, endpoint, model, key, *thinking, replay)?
        .with_request_policy(run.budget.request_policy())
}

pub(crate) async fn strengthen(
    project: &jiguang_project::Project,
    ws: &Workspace,
    request: jiguang_project::Strengthen<'_>,
    work: &WorkControl,
) -> Result<jiguang_project::StrengthenReport, String> {
    let Some(engine) = project.engine()? else {
        // A local equivalence proof can finish before any provider is needed.
        return project
            .strengthen::<ScriptedModel>(request, work, |_| {
                Err("Engine changed. Review project engine show.".into())
            })
            .await;
    };
    let binding = engine.settings.model;
    let key_for = |run: &Run| {
        if run.model != binding {
            return Err("Engine changed. Review project engine show.".into());
        }
        model_key(&run.model)
    };
    // Drafts do not open the ordinary task artifact store. Keep the replay
    // parent alive for all proposals, then drop it even on an admission error.
    use std::os::unix::fs::PermissionsExt;
    let state = tempfile::Builder::new()
        .prefix("proposal-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(&ws.state)
        .map_err(|e| format!("Create private proposal directory: {e}"))?;
    match &binding {
        ModelBinding::Fake { script } => {
            project
                .strengthen(request, work, |run| {
                    key_for(run)?;
                    ScriptedModel::load(Path::new(script))
                })
                .await
        }
        ModelBinding::Messages { .. } => {
            project
                .strengthen(request, work, |run| {
                    messages_adapter(run, key_for(run)?, state.path())
                })
                .await
        }
        ModelBinding::Responses {
            model, endpoint, ..
        }
        | ModelBinding::DeepSeek {
            model, endpoint, ..
        } => {
            project
                .strengthen(request, work, |run| {
                    responses_adapter(run, model, endpoint, key_for(run)?, state.path())
                })
                .await
        }
    }
}

fn responses_adapter(
    run: &Run,
    model: &str,
    endpoint: &str,
    key: Option<String>,
    task_state: &Path,
) -> Result<Responses, String> {
    use jiguang_core::model_policy::{ContextStrategy, PolicyMatch};

    let adapter = if matches!(run.model, ModelBinding::DeepSeek { .. }) {
        Responses::for_deepseek(endpoint, model, key)?
    } else {
        Responses::new(endpoint, model, key)?
    };
    let policy = run.budget.request_policy();
    let legacy_sol_replay = run.budget.model_policy.as_ref().is_some_and(|context| {
        context.strategy == ContextStrategy::OpenAiSolV1 && context.selection == PolicyMatch::Exact
    });
    let adapter = if !policy.is_legacy() || legacy_sol_replay {
        adapter.with_replay(PrivateReplayStore::open(
            task_state.join("private-model-replay"),
        )?)
    } else {
        adapter
    };
    adapter.with_request_policy(policy)
}

fn early_stop(stop: WorkStop) -> RunOutcome {
    eprintln!("{}", stop.message());
    match stop {
        WorkStop::Cancelled => RunOutcome::Cancelled,
        WorkStop::Deadline => RunOutcome::BudgetExhausted,
    }
}

async fn drive(
    ledger: &mut Ledger,
    store: &mut SqliteStore,
    run: Run,
    model: &mut impl ModelAdapter,
    tools: &mut WorkspaceTools<'_>,
    work: &WorkControl,
    run_loop: RunLoop,
) -> Result<RunReport, String> {
    let interactive = io::stderr().is_terminal();
    let result = run_task_with_loop(
        ledger,
        store,
        run,
        model,
        tools,
        RunControl {
            work,
            on_event: render::event,
            on_text: |fragment: &str| {
                if interactive {
                    eprint!("{}", render::safe(fragment));
                }
            },
        },
        run_loop,
    )
    .await;
    if interactive {
        eprintln!();
    }
    result
}

fn acquire(workspace: &Workspace) -> Result<WorktreeGuard, String> {
    let guard = workspace
        .lock()?
        .ok_or("Another Jiguang run holds this Git workspace.")?;
    jiguang_project::check_pending(workspace)?;
    Ok(guard)
}

fn task_id(store: &SqliteStore, id: Option<String>) -> Result<String, String> {
    id.map(Ok).unwrap_or_else(|| store.latest_task())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn demo(
    early_stop: bool,
    model: ModelOptions,
    budget: BudgetOptions,
    work: &WorkControl,
) -> Result<RunOutcome, String> {
    let builtin = matches!(model.provider, None | Some(Provider::Fake))
        && model.model.is_none()
        && model.fake_script.is_none();
    if early_stop && !builtin {
        return Err("--early-stop is specific to the built-in Fake demo.".into());
    }
    // Keep the teaching/demo fixture's established wire transcript by default.
    let profile_choice = model.profile.or(Some(ProfileChoice::Baseline));
    let binding = if builtin {
        ModelBinding::Fake {
            script: "demo".into(),
        }
    } else {
        model.binding(None)?
    };
    let profile = resolve_profile(profile_choice, &binding, None)?;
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

    let workspace = Workspace::discover(&root, Some(&dir.path().join("data")), work)?;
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
                kind: None,
                after_write: None,
            }],
            allowed_commands: Vec::new(),
        },
        None,
    )?;
    let demo_model = builtin.then(|| {
        let mut script = vec![ModelTurn::tool(ToolCall::ReadFile {
            path: FILE.into(),
            start_line: None,
            end_line: None,
        })];
        if profile == ProfileId::Adaptive {
            if !early_stop {
                script.push(ModelTurn::tool(ToolCall::ApplyPatch {
                    edits: vec![jiguang_core::ports::FileEdit {
                        path: FILE.into(),
                        old: BEFORE.into(),
                        new: AFTER.into(),
                        expected_sha256: sha256(BEFORE.as_bytes()),
                    }],
                }));
            }
        } else {
            script.push(ModelTurn::tool(ToolCall::WriteFile {
                path: FILE.into(),
                contents: AFTER.into(),
                expected_sha256: Some(sha256(BEFORE.as_bytes())),
            }));
            if !early_stop {
                script.push(ModelTurn::tool(ToolCall::Verify {
                    criterion_id: CHECK.into(),
                }));
            }
        }
        script.extend((0..3).map(|_| ModelTurn::Finish {
            message: "The boundary fix is complete.".into(),
        }));
        ScriptedModel::new(script)
    });
    let budget = budget.apply(
        Budget::for_model(&binding).with_coding_requests(&binding),
        &binding,
    );
    let run = NewRun {
        run_loop: RunLoop::Jiguang,
        settings: RunSettings {
            model: binding,
            profile,
            budget,
        },
        user_input: String::new(),
        grants: Vec::new(),
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let outcome = execute(&workspace, &mut store, &mut ledger, run, demo_model, work).await?;
    if outcome == RunOutcome::Completed {
        println!("Fixture contents match the expected change.");
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_is_default_and_explicit_profiles_keep_their_model_binding_checks() {
        let binding = ModelBinding::DeepSeek {
            model: "deepseek-v4-pro".into(),
            endpoint: DEEPSEEK_ENDPOINT.into(),
            api_key_env: None,
        };
        let gateway = ModelBinding::DeepSeek {
            model: "deepseek-v4-pro".into(),
            endpoint: "https://example.invalid/responses".into(),
            api_key_env: None,
        };
        let other = ModelBinding::Responses {
            model: "deepseek-v4-pro".into(),
            endpoint: OPENAI_ENDPOINT.into(),
            api_key_env: None,
        };
        assert_eq!(
            resolve_profile(None, &binding, None).unwrap(),
            ProfileId::Adaptive
        );
        assert_eq!(
            resolve_profile(Some(ProfileChoice::Baseline), &binding, None).unwrap(),
            ProfileId::BaselineV1
        );
        assert_eq!(
            resolve_profile(None, &gateway, None).unwrap(),
            ProfileId::Adaptive
        );
        assert!(resolve_profile(Some(ProfileChoice::DeepSeekV4Pro), &other, None).is_err());
        let flash = ModelBinding::Messages {
            vendor: MessagesVendor::DeepSeek,
            model: "deepseek-flash".into(),
            endpoint: DEEPSEEK_MESSAGES_ENDPOINT.into(),
            api_key_env: Some("DEEPSEEK_API_KEY".into()),
            thinking: MessagesThinking::Disabled,
        };
        assert_eq!(
            resolve_profile(None, &flash, None).unwrap(),
            ProfileId::Adaptive
        );
        assert_eq!(
            resolve_profile(Some(ProfileChoice::DeepSeekFlashMessagesV9), &flash, None).unwrap(),
            ProfileId::DeepSeekFlashMessagesV9
        );
        assert!(
            resolve_profile(Some(ProfileChoice::DeepSeekFlashMessagesV9), &binding, None).is_err()
        );
        assert!(
            resolve_profile(Some(ProfileChoice::DeepSeekFlashMessages), &binding, None).is_err()
        );
    }

    #[test]
    fn switching_models_keeps_the_solution_workflow_on_resume() {
        use jiguang_core::model_policy::BIGMODEL_MESSAGES_ENDPOINT;
        let openai = ModelBinding::Responses {
            model: "gpt-6.2-sol".into(),
            endpoint: OPENAI_ENDPOINT.into(),
            api_key_env: None,
        };
        let flash = ModelBinding::Messages {
            vendor: MessagesVendor::DeepSeek,
            model: "deepseek-flash".into(),
            endpoint: DEEPSEEK_MESSAGES_ENDPOINT.into(),
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        };
        let glm = ModelBinding::Messages {
            vendor: MessagesVendor::Anthropic,
            model: "glm-5.4".into(),
            endpoint: BIGMODEL_MESSAGES_ENDPOINT.into(),
            api_key_env: None,
            thinking: MessagesThinking::Disabled,
        };
        for (from, to) in [(&openai, &flash), (&flash, &glm), (&glm, &openai)] {
            let prior = RunSettings {
                model: from.clone(),
                profile: ProfileId::BaselineV4,
                budget: Budget::for_model(from),
            };
            assert_eq!(
                resolve_profile(None, to, Some(&prior)).unwrap(),
                ProfileId::BaselineV4
            );
            let automatic = resolve_profile(None, to, None).unwrap();
            assert_eq!(
                resolve_profile(Some(ProfileChoice::Auto), to, Some(&prior)).unwrap(),
                automatic
            );
            assert_eq!(
                resolve_profile(Some(ProfileChoice::Baseline), to, Some(&prior)).unwrap(),
                ProfileId::BaselineV1
            );
        }
        let old = RunSettings {
            model: flash.clone(),
            profile: ProfileId::DeepSeekFlashMessagesV19,
            budget: Budget::for_model(&flash),
        };
        assert_eq!(
            resolve_profile(None, &glm, Some(&old)).unwrap(),
            ProfileId::Adaptive
        );
    }

    #[test]
    fn normal_model_binding_selects_high_reasoning_only_on_registered_routes() {
        use clap::Parser;
        use jiguang_core::context::{ModelRequest, PromptItem};
        use serde_json::{Value, json};

        for (provider, model, endpoint, key, extra) in [
            (
                "bigmodel",
                "glm-5.4",
                BIGMODEL_MESSAGES_ENDPOINT,
                "GLM_API_KEY",
                vec![],
            ),
            (
                "deepseek",
                "deepseek-v4.1-flash-1017",
                DEEPSEEK_MESSAGES_ENDPOINT,
                "DEEPSEEK_API_KEY",
                vec!["--protocol", "messages"],
            ),
        ] {
            let args = [
                "jiguang",
                "run",
                "--provider",
                provider,
                "--model",
                model,
                "--verify",
                r#"["/bin/true"]"#,
                "Fix",
            ];
            let cli = Cli::try_parse_from(args.into_iter().chain(extra)).unwrap();
            let Action::Run { model: options, .. } = cli.action else {
                panic!("Expected run");
            };
            let binding = options.binding(None).unwrap();
            let budget = Budget::for_model(&binding).with_coding_requests(&binding);
            assert_eq!(budget.request_policy(), RequestPolicy::HighReasoningV1);
            let restored: Budget =
                serde_json::from_value(serde_json::to_value(&budget).unwrap()).unwrap();
            assert_eq!(restored.request_policy(), budget.request_policy());
            let ModelBinding::Messages {
                vendor,
                thinking,
                api_key_env,
                endpoint: actual,
                ..
            } = binding
            else {
                panic!("Expected Messages");
            };
            assert_eq!(actual, endpoint);
            assert_eq!(api_key_env.as_deref(), Some(key));
            let replay = tempfile::tempdir().unwrap();
            let adapter = Messages::new(
                vendor,
                endpoint,
                model,
                None,
                thinking,
                Some(PrivateReplayStore::open(replay.path().join("state")).unwrap()),
            )
            .unwrap()
            .with_request_policy(restored.request_policy())
            .unwrap();
            let encoded = adapter
                .prepare(&ModelRequest {
                    items: vec![PromptItem::VerifiedCloseout(
                        "Keep planning if needed".into(),
                    )],
                    tools: &[],
                    max_output_tokens: RequestPolicy::HIGH_OUTPUT,
                    allow_tools: false,
                })
                .unwrap();
            let body: Value = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(body["thinking"], json!({"type": "enabled"}));
            assert_eq!(body["output_config"], json!({"effort": "high"}));
            assert_eq!(body["max_tokens"], RequestPolicy::HIGH_OUTPUT);
        }
    }

    #[test]
    fn explicit_glm_disable_and_custom_endpoint_do_not_inherit_official_behavior() {
        use clap::Parser;

        let binding_args = [
            "jiguang",
            "run",
            "--provider",
            "bigmodel",
            "--model",
            "glm-5.4",
            "--verify",
            r#"["/bin/true"]"#,
            "Fix",
        ];
        let disabled =
            Cli::try_parse_from(binding_args.into_iter().chain(["--thinking", "disabled"]))
                .unwrap();
        let Action::Run { model, .. } = disabled.action else {
            panic!("Expected run");
        };
        assert!(
            model
                .binding(None)
                .unwrap_err()
                .contains("requires thinking")
        );
        let custom = Cli::try_parse_from(
            binding_args
                .into_iter()
                .chain(["--endpoint", "https://example.invalid/v1/messages"]),
        )
        .unwrap();
        let Action::Run { model, .. } = custom.action else {
            panic!("Expected run");
        };
        let binding = model.binding(None).unwrap();
        assert!(matches!(
            binding,
            ModelBinding::Messages {
                api_key_env: None,
                ..
            }
        ));
        assert!(
            Budget::for_model(&binding)
                .with_coding_requests(&binding)
                .request_policy()
                .is_legacy()
        );
    }

    #[test]
    fn provider_binding_uses_the_matching_endpoint_and_key() {
        for (provider, tag, endpoint, key) in [
            (None, "responses", OPENAI_ENDPOINT, "OPENAI_API_KEY"),
            (
                Some(Provider::OpenAi),
                "responses",
                OPENAI_ENDPOINT,
                "OPENAI_API_KEY",
            ),
            (
                Some(Provider::DeepSeek),
                "deepseek",
                DEEPSEEK_ENDPOINT,
                "DEEPSEEK_API_KEY",
            ),
        ] {
            let options = ModelOptions {
                provider,
                protocol: None,
                thinking: None,
                model: Some("fixture".into()),
                profile: None,
                endpoint: None,
                api_key_env: None,
                fake_script: None,
            };
            let binding = options.binding(None).unwrap();
            assert_eq!(
                serde_json::to_value(&binding).unwrap(),
                serde_json::json!({"provider": tag, "model": "fixture", "endpoint": endpoint, "api_key_env": key})
            );
        }
    }

    #[test]
    fn deepseek_messages_thinking_accepts_flash_and_pro() {
        for (model, supported) in [
            ("deepseek-flash", true),
            ("deepseek-v4-pro", true),
            ("other", false),
        ] {
            let options = ModelOptions {
                provider: Some(Provider::DeepSeek),
                protocol: Some(ProtocolChoice::Messages),
                thinking: Some(ThinkingChoice::Enabled),
                model: Some(model.into()),
                profile: None,
                endpoint: None,
                api_key_env: None,
                fake_script: None,
            };
            let binding = options.binding(None);
            if supported {
                assert!(matches!(
                    binding.unwrap(),
                    ModelBinding::Messages {
                        vendor: MessagesVendor::DeepSeek,
                        thinking: MessagesThinking::Enabled,
                        ..
                    }
                ));
            } else {
                assert!(binding.unwrap_err().contains("Enabled thinking requires"));
            }
        }
    }

    #[test]
    fn custom_endpoint_requires_explicit_credential_selection() {
        let options = ModelOptions {
            provider: Some(Provider::DeepSeek),
            protocol: None,
            thinking: None,
            model: Some("fixture".into()),
            profile: None,
            endpoint: Some("https://example.invalid/responses".into()),
            api_key_env: None,
            fake_script: None,
        };
        let binding = options.binding(None).unwrap();
        assert!(matches!(
            binding,
            ModelBinding::DeepSeek {
                api_key_env: None,
                ..
            }
        ));
    }
}
