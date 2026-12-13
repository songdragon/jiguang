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
    /// Rank related tests and inspect coverage gaps. Does not run any check.
    Discover(Discover),
    /// Print a reviewable catalog draft for indexed Cargo tests. No grants.
    Suggest { query: Option<String> },
    /// Emit a redacted snapshot gate for CI. Non-zero unless mapped and verified.
    Gate {
        #[arg(long, value_name = "COMMIT")]
        base: Option<String>,
    },
    /// Rebuild a review packet from the current worktree, without model or test calls.
    Review {
        #[arg(long, value_name = "COMMIT")]
        base: Option<String>,
    },
    /// Register reviewed behaviors and current bounded contract interpretations.
    /// Runs no checks. Only an explicit strengthen --apply can publish a test.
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
    Impact {
        paths: Vec<String>,
        #[arg(long, conflicts_with = "paths", value_name = "COMMIT")]
        base: Option<String>,
    },
    /// Trace a file back to requirements, decisions and downstream checks.
    Why {
        path: String,
        #[arg(long)]
        recommendations: bool,
    },
    /// Show the exact current project brief for an agent (ID, changed, all).
    Brief {
        #[arg(default_value = "all")]
        selector: String,
    },
    /// Run registered checks without a model, in an isolated candidate copy.
    Verify {
        #[arg(long, value_name = "COMMIT")]
        base: Option<String>,
        /// Reuse passes for the identical snapshot and catalog revision.
        #[arg(long)]
        pending: bool,
        #[arg(default_value = "all")]
        selector: String,
        #[arg(long)]
        json: bool,
    },
    #[command(flatten)]
    Evidence(Evidence),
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

/// These commands can only produce advisory observations, never formal receipts.
#[derive(Subcommand)]
pub(crate) enum Evidence {
    /// Instrument one registered exact Cargo test for recommendations only.
    Coverage {
        id: String,
        /// Only read the latest local observation, without executing the check.
        #[arg(long)]
        show: bool,
    },
    /// Preview measured Rust predicate mutations. Only --run executes a site.
    Mutate {
        id: String,
        /// Match a qualified Rust function or method from project coverage.
        #[arg(long)]
        symbol: Option<String>,
        /// Run a baseline, this mutation, and an unmodified control in fresh sandboxes.
        #[arg(long, value_name = "SITE_ID")]
        run: Option<String>,
    },
    /// Inspect local contract evidence for a survivor. No model or test runs.
    Contracts {
        id: String,
        site: String,
        /// Confirm one exact, current interpretation for this worktree.
        #[arg(long, conflicts_with_all=["revoke","check"])]
        confirm: Option<String>,
        /// Revoke a confirmed rule or premise, or suspend a clause by interpretation ID.
        #[arg(long, conflicts_with = "check")]
        revoke: Option<String>,
        /// Classify a JSON proposal without compiling or publishing it.
        #[arg(long, value_name = "CASE_JSON")]
        check: Option<String>,
    },
    /// Ask the enabled engine for a test case and replay a surviving mutation.
    Strengthen {
        id: String,
        site: String,
        /// Maximum proposals, including invalid replies. Paid engines consume budget.
        #[arg(long,default_value_t=2,value_parser=clap::value_parser!(u8).range(1..=3))]
        attempts: u8,
        /// Publish only contract-backed assertions with an attributable kill and both controls passing.
        #[arg(long)]
        apply: bool,
    },
}

#[derive(clap::Args)]
pub(crate) struct Discover {
    #[arg(long, value_name = "COMMIT")]
    base: Option<String>,
    /// Limit to one path. With a clean path, inspect all its symbols.
    #[arg(long)]
    path: Option<String>,
    /// Hide the fact that tests were edited in the current change.
    #[arg(long)]
    production_only: bool,
    /// Show the first three distinct checks instead of the full JSON report.
    #[arg(long, conflicts_with = "select")]
    summary: bool,
    /// Store a preference, without registering commands.
    #[arg(long,value_parser=["saved","dismissed","deferred","reset"],requires="select",conflicts_with="confirm")]
    decision: Option<String>,
    /// Preview merging one or more suggestion IDs.
    #[arg(long, value_delimiter = ',')]
    select: Vec<String>,
    /// Confirm a displayed preview digest. Does not execute the checks.
    #[arg(long, requires = "select")]
    confirm: Option<String>,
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
        eprintln!(
            "Contract policy {}. UTF-8 limits, conditions and signed adjustments are shadow only. Reviewed premises may support individual calls. Publishing requires strengthen --apply and independent controls.",
            jiguang_project::LANGUAGE_POLICY
        );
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
    if let Command::Discover(options) = command {
        return discover(options, workspace, work).await.map(|()| None);
    }
    if let Command::Why {
        path,
        recommendations: true,
    } = command
    {
        return explain(workspace, &path, work).await.map(|()| None);
    }
    registered(command, workspace, work).await
}

async fn discover(
    options: Discover,
    workspace: &Workspace,
    work: &WorkControl,
) -> Result<(), String> {
    let index = Knowledge::load(workspace, work).await?;
    let result = index
        .discover(
            workspace,
            options.base.as_deref(),
            options.path.as_deref(),
            options.production_only,
            work,
        )
        .await?;
    if options.summary {
        print!("{}", safe(&result.summary()));
    } else if let Some(decision) = options.decision {
        print_json(
            &result
                .decide(workspace, &decision, &options.select, work)
                .await?,
        )?;
    } else if !options.select.is_empty() {
        print_json(
            &result
                .propose(workspace, &options.select, options.confirm.as_deref(), work)
                .await?,
        )?;
    } else {
        print_json(&result)?;
    }
    Ok(())
}
async fn explain(workspace: &Workspace, path: &str, work: &WorkControl) -> Result<(), String> {
    let index = Knowledge::load(workspace, work).await?;
    let suggestions = index
        .discover(workspace, None, Some(path), false, work)
        .await?;
    let registered = Project::registered(workspace)?;
    let known = registered
        .as_ref()
        .and_then(|p| p.why(path).ok())
        .unwrap_or_default();
    print_json(&serde_json::json!({"registered":known,"recommendations":suggestions}))?;
    Ok(())
}

async fn registered(
    command: Command,
    workspace: &Workspace,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    let project = Project::open(workspace)?;
    match command {
        Command::Engine(command) => configure(&project, command)?,
        Command::Gate { base } => return gate(&project, base.as_deref(), work).await,
        Command::Review { base } => review(&project, workspace, base.as_deref(), work).await?,
        Command::Status { json } => display(&project, &project.report(work).await?, json)?,
        Command::Evidence(command) => return evidence(command, &project, workspace, work).await,
        Command::Show { revision } => {
            print_json(&project.definition(revision.unwrap_or(project.revision()))?)?
        }
        Command::History { id, limit } => print_json(&project.history(id.as_deref(), limit)?)?,
        Command::Why { path, .. } => print_json(&project.why(&path)?)?,
        Command::Brief { selector } => println!(
            "{}",
            safe(&project.brief(&project.report(work).await?, &selector)?)
        ),
        Command::Verify {
            selector,
            json,
            pending,
            base,
        } => {
            return verify(&project, &selector, base.as_deref(), pending, json, work).await;
        }
        Command::Reconcile {
            turn,
            confirmed_stopped: true,
        } => project.reconcile(&turn)?,
        Command::Reconcile { .. } => {
            return Err("Confirm the native process has stopped first.".into());
        }
        Command::Discover(_)
        | Command::Register { .. }
        | Command::Index
        | Command::Suggest { .. }
        | Command::Trace { .. }
        | Command::Impact { .. } => unreachable!(),
    }
    Ok(None)
}

async fn evidence(
    command: Evidence,
    project: &Project,
    workspace: &Workspace,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    let blocked = match command {
        Evidence::Coverage { id, show } => {
            let observation = project.coverage(&id, show, work).await?;
            print_json(&observation)?;
            !show && !observation.passed()
        }
        Evidence::Mutate { id, symbol, run } => {
            let report = project
                .mutate(&id, symbol.as_deref(), run.as_deref(), work)
                .await?;
            print_json(&report)?;
            report.needs_review()
        }
        Evidence::Contracts {
            id,
            site,
            confirm,
            revoke,
            check,
        } => {
            let change = confirm
                .as_deref()
                .map(|v| (v, true))
                .or_else(|| revoke.as_deref().map(|v| (v, false)));
            let view = project
                .contracts(&id, &site, change, check.as_deref(), work)
                .await?;
            print_json(&view)?;
            false
        }
        Evidence::Strengthen {
            id,
            site,
            attempts,
            apply,
        } => {
            let request = jiguang_project::Strengthen {
                behavior: &id,
                site: &site,
                attempts,
                apply,
            };
            let report = crate::commands::strengthen(project, workspace, request, work).await?;
            print_json(&report)?;
            !report.verified() || (apply && !report.applied())
        }
    };
    Ok(blocked.then_some(RunOutcome::Blocked))
}

async fn review(
    project: &Project,
    workspace: &Workspace,
    base: Option<&str>,
    work: &WorkControl,
) -> Result<(), String> {
    let report = project.gate_since(base, work).await?;
    let mut view = project.review(&report, work)?;
    let index = Knowledge::load(workspace, work).await?;
    let suggestions = index
        .discover(workspace, report.base.as_deref(), None, false, work)
        .await?;
    if !suggestions.matches_report(&report) {
        return Err("Refresh this review after workspace changes.".into());
    }
    view["recommendations"] = serde_json::to_value(suggestions).map_err(|e| e.to_string())?;
    print_json(&view)
}

async fn verify(
    project: &Project,
    selector: &str,
    base: Option<&str>,
    pending: bool,
    json: bool,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    let before = project.report_since(base, work).await?;
    let ids = project.selected(&before, selector)?;
    let after = project
        .verify_since(
            selector,
            &before.snapshot,
            before.base.as_deref(),
            pending,
            work,
        )
        .await?;
    display(project, &after, json)?;
    if after
        .checks
        .iter()
        .any(|check| ids.contains(&check.id) && check.state != State::Passed)
    {
        return Ok(Some(RunOutcome::Blocked));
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
        Command::Impact { paths, base } => {
            let (base, paths) = if paths.is_empty() {
                ws.changes_since(base.as_deref(), work)?
            } else {
                (None, paths)
            };
            let mut result = match project.as_ref() {
                Some(p) => serde_json::to_value(p.impact(&paths)?).map_err(|e| e.to_string())?,
                None => serde_json::json!({"direct":{},"downstream":{},"unmapped":paths}),
            };
            result["base"] = serde_json::json!(base);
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
    print!(
        "{}",
        safe(&index.discover(ws, None, None, false, work).await?.summary())
    );
    Ok(None)
}

async fn gate(
    project: &Project,
    base: Option<&str>,
    work: &WorkControl,
) -> Result<Option<RunOutcome>, String> {
    let report = project.gate_since(base, work).await?;
    let checks=report.checks.iter().map(|c|serde_json::json!({"id":c.id,"state":c.state,"attempt":c.last.as_ref().map(|a|a.sequence)})).collect::<Vec<_>>();
    let rules =
        serde_json::to_vec(&project.definition(report.revision)?).map_err(|e| e.to_string())?;
    let passed = report.ready_for_review();
    print_json(
        &serde_json::json!({"passed":passed,"base":report.base,"snapshot":report.snapshot,"revision":report.revision,
        "catalog_sha256":jiguang_platform::storage::artifacts::sha256(&rules),"checks":checks,
        "unmapped":report.impact.unmapped.len(),"unresolved":report.pending_turn.is_some() || !report.unresolved_edits.is_empty(),"unresolved_edits":report.unresolved_edits.len()}),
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
