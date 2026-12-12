use crate::{render::safe, task_file::TaskContract};
use clap::Subcommand;
use jiguang_core::{ports::WorkControl, run::RunOutcome};
use jiguang_platform::workspace::Workspace;
use jiguang_project::{Knowledge, Project, State};
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Configure the built-in workbench provider for this worktree and catalog only.
    #[command(subcommand)]
    Engine(EngineCommand),
    /// Refresh the local code and documentation index. Does not run Cargo or a model.
    Index,
    /// Trace file, name or file#qualified::name to callers, tests, docs and commits.
    Trace { query: String },
    /// Print a reviewable catalog draft for indexed Rust library tests. No grants.
    Suggest { query: Option<String> },
    /// Emit a redacted snapshot gate for CI. Non-zero unless mapped and verified.
    Gate,
    /// Rebuild a review packet from the current worktree, without model or test calls.
    Review,
    /// Pin reviewed behavior definitions in private storage. No commands run.
    Register {
        file: PathBuf,
        /// Authorize isolated checks on successful native /work turns for this catalog.
        #[arg(long)]
        verify_after_work: bool,
    },
    /// Inspect the last attempt for every behavior on the current Git snapshot.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Explain changed paths, or simulate a list of repository-relative paths.
    Impact { paths: Vec<String> },
    /// Trace a file back to requirements, decisions and downstream checks.
    Why { path: String },
    /// Show the exact current project brief for an agent (ID, changed, all).
    Brief {
        #[arg(default_value = "all")]
        selector: String,
    },
    /// Run registered checks without a model, in an isolated candidate copy.
    Verify {
        /// Reuse passes for the identical snapshot and catalog revision.
        #[arg(long)]
        pending: bool,
        #[arg(default_value = "all")]
        selector: String,
        #[arg(long)]
        json: bool,
    },
    /// Read a previously registered definition (default: current).
    Show { revision: Option<u64> },
    /// List verification attempts, newest first.
    History {
        id: Option<String>,
        #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=500))]
        limit: u32,
    },
    /// Release an orphaned project turn after confirming termination and inspecting the workspace.
    Reconcile {
        turn: String,
        #[arg(long, required = true)]
        confirmed_stopped: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum EngineCommand {
    /// Permit explicit Jiguang /work turns to edit this workspace and run registered checks.
    Enable {
        #[command(flatten)]
        model: Box<crate::ModelOptions>,
        #[command(flatten)]
        budget: crate::BudgetOptions,
        /// Reviewed per-token rates and cumulative worktree limit. Required for paid models.
        #[arg(long)]
        pricing: Option<PathBuf>,
    },
    /// Revoke the built-in provider for this project.
    Disable,
    Show,
    /// Summarize settled amounts and outstanding reservations per currency.
    Billing,
    /// Resolve a missing receipt from a confirmed provider statement (billionths).
    Settle {
        task: String,
        seq: u64,
        #[arg(long)]
        actual_nanos: u64,
    },
}

fn configure(project: &Project, command: EngineCommand) -> Result<(), String> {
    use jiguang_core::run::{Budget, RunSettings};
    match command {
        EngineCommand::Enable {
            model,
            budget,
            pricing,
        } => {
            let choice = model.profile;
            let binding = model.binding(None)?;
            let profile = crate::commands::resolve_profile(choice, &binding, None)?;
            let budget = budget.apply(
                Budget::for_model(&binding).with_coding_requests(&binding),
                &binding,
            );
            let pricing = pricing
                .map(|path| {
                    std::fs::read(path)
                        .map_err(|e| e.to_string())
                        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
                })
                .transpose()?;
            project.set_engine(Some(&jiguang_project::EngineProfile {
                pricing,
                settings: RunSettings {
                    model: binding,
                    profile,
                    budget,
                },
            }))?;
        }
        EngineCommand::Disable => project.set_engine(None)?,
        EngineCommand::Show => {}
        EngineCommand::Billing => return print_json(&project.billing()?),
        EngineCommand::Settle {
            task,
            seq,
            actual_nanos,
        } => {
            project.settle(&task, seq, actual_nanos)?;
            return print_json(&project.billing()?);
        }
    }
    print_json(&project.engine()?)
}

fn print_json(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    );
    Ok(())
}

pub(crate) async fn dispatch(
    command: Command,
    workspace: &Workspace,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    if let Command::Register {
        file,
        verify_after_work,
    } = command
    {
        let rev = jiguang_project::register(workspace, &file, verify_after_work)?;
        println!("Registered project revision {rev}. Inspect with jiguang project status.");
        return Ok(None);
    }
    if matches!(
        command,
        Command::Index | Command::Suggest { .. } | Command::Trace { .. } | Command::Impact { .. }
    ) {
        inspect(command, workspace, work).await?;
        return Ok(None);
    }
    let project = Project::open(workspace)?;
    match command {
        Command::Engine(command) => configure(&project, command)?,
        Command::Gate => return gate(&project, work).await,
        Command::Review => print_json(&project.review(&project.gate_report(work).await?, work)?)?,
        Command::Status { json } => display(&project, &project.report(work).await?, json)?,
        Command::Show { revision } => {
            print_json(&project.definition(revision.unwrap_or(project.revision()))?)?
        }
        Command::History { id, limit } => print_json(&project.history(id.as_deref(), limit)?)?,
        Command::Why { path } => print_json(&project.why(&path)?)?,
        Command::Brief { selector } => println!(
            "{}",
            safe(&project.brief(&project.report(work).await?, &selector)?)
        ),
        Command::Verify {
            selector,
            json,
            pending,
        } => {
            let before = project.report(work).await?;
            let ids = project.selected(&before, &selector)?;
            let after = if pending {
                project
                    .verify_pending(&selector, &before.snapshot, work)
                    .await?
            } else {
                project.verify(&selector, &before.snapshot, work).await?
            };
            display(&project, &after, json)?;
            if after
                .checks
                .iter()
                .any(|check| ids.contains(&check.id) && check.state != State::Passed)
            {
                return Ok(Some(RunOutcome::Blocked));
            }
        }
        Command::Reconcile {
            turn,
            confirmed_stopped: true,
        } => project.reconcile(&turn)?,
        Command::Reconcile { .. } => {
            return Err("Confirm the native process has stopped first.".into());
        }
        Command::Register { .. }
        | Command::Index
        | Command::Suggest { .. }
        | Command::Trace { .. }
        | Command::Impact { .. } => unreachable!(),
    }
    Ok(None)
}

async fn inspect(command: Command, ws: &Workspace, work: &WorkControl) -> Result<(), String> {
    let index = Knowledge::load(ws, work).await?;
    let project = Project::registered(ws)?;
    match command {
        Command::Index => print_json(&index.summary()),
        Command::Trace { query } => print_json(&index.trace(ws, &query, project.as_ref(), work)?),
        Command::Suggest { query } => print_json(&index.suggest(query.as_deref())?),
        Command::Impact { paths } => {
            let paths = if paths.is_empty() {
                ws.changed_paths(work)?
            } else {
                paths
            };
            let mut result = match project.as_ref() {
                Some(p) => serde_json::to_value(p.impact(&paths)?).map_err(|e| e.to_string())?,
                None => serde_json::json!({"direct":{},"downstream":{},"unmapped":paths}),
            };
            result["advisory"] = index.inferred(&paths, project.as_ref());
            print_json(&result)
        }
        _ => unreachable!(),
    }
}

pub(crate) async fn today(
    ws: &Workspace,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    let index = Knowledge::load(ws, work).await?;
    let project = Project::registered(ws)?;
    if let Some(p) = &project {
        display(p, &p.report(work).await?, false)?;
        println!("Workbench: {}", safe(&p.engine_status()?));
    }
    print!("{}", safe(&index.today(ws, project.as_ref(), work)?));
    Ok(None)
}

async fn gate(project: &Project, work: &WorkControl) -> Result<Option<RunOutcome>, String> {
    let report = project.gate_report(work).await?;
    let checks=report.checks.iter().map(|c|serde_json::json!({"id":c.id,"state":c.state,"attempt":c.last.as_ref().map(|a|a.sequence)})).collect::<Vec<_>>();
    let rules =
        serde_json::to_vec(&project.definition(report.revision)?).map_err(|e| e.to_string())?;
    let passed = report.all_registered_passed && report.impact.unmapped.is_empty();
    print_json(
        &serde_json::json!({"passed":passed,"snapshot":report.snapshot,"revision":report.revision,
        "catalog_sha256":jiguang_platform::storage::artifacts::sha256(&rules),"checks":checks,
        "unmapped":report.impact.unmapped.len(),"unresolved":report.pending_turn.is_some()}),
    )?;
    Ok((!passed).then_some(RunOutcome::Blocked))
}

fn display(project: &Project, report: &jiguang_project::Report, json: bool) -> Result<(), String> {
    if json {
        return print_json(report);
    }
    print!("{}", safe(&project.describe(report)));
    Ok(())
}

pub(crate) async fn attach(
    workspace: &Workspace,
    selector: Option<String>,
    contract: &mut TaskContract,
    work: &WorkControl,
) -> Result<Option<Project>, String> {
    let Some(selector) = selector else {
        return Ok(None);
    };
    let project = Project::open(workspace)?;
    let report = project.report(work).await?;
    let task = project.task(&report, &selector, String::new(), contract.goal.clone())?;
    contract.constraints.extend(task.constraints);
    contract.acceptance_criteria = task.acceptance_criteria;
    Ok(Some(project))
}
