//! The session service owns dispatch. The project owns current checks and facts.
//! Preview is read-only. An ordinary prompt never sends project context.
use crate::{helpers::with_store, state::AppState};
use anyhow::{anyhow, Context, Result};
use baize_core::TaskSession;
use jiguang_core::ports::WorkControl;
use jiguang_platform::workspace::Workspace;
use jiguang_project::{NativeTurn, Project, Report};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(crate) struct Plan {
    project: Project,
    report: Report,
    ids: Vec<String>,
    selector: String,
    pub prompt: String,
}

pub(crate) struct Active {
    project: Project,
    ids: Vec<String>,
    owner: NativeTurn,
    allow_checks: bool,
    builtin: bool,
    pub job: Option<jiguang_project::EngineJob>,
}

pub(crate) fn check_engine(plan: Option<&Plan>, policy: &str) -> Result<()> {
    anyhow::ensure!(
        matches!(policy, "ask" | "allow_project"),
        "Command policy forbids Jiguang project execution"
    );
    let plan = plan
        .filter(|p| !p.ids.is_empty())
        .context("Jiguang requires /work <id|changed|all> <goal>")?;
    anyhow::ensure!(
        plan.project.engine().map_err(|e| anyhow!(e))?.is_some(),
        "Run jiguang project engine enable for this project revision first"
    );
    Ok(())
}

fn open(path: &Path, data: Option<&Path>) -> Result<Project> {
    let ws = Workspace::discover(path, data, &WorkControl::default()).map_err(|e| anyhow!(e))?;
    anyhow::ensure!(
        ws.root == path.canonicalize()?,
        "Select the repository root for project commands"
    );
    Project::open(&ws).map_err(|e| anyhow!(e))
}

pub(crate) async fn local(state: &AppState, session: &TaskSession, prompt: &str) -> Result<Value> {
    let root = with_store(state, |s| {
        let ws = s
            .get_workspace(&session.workspace_id)?
            .context("workspace not found")?;
        Ok(s.get_primary_project(&ws)?
            .context("project not found")?
            .root)
    })?;
    let data = state.project_data.clone();
    let selector = prompt
        .split_whitespace()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ");
    let (message, summary) = tokio::task::spawn_blocking(move || -> Result<(String, Value)> {
        if selector.is_empty() || selector.starts_with("trace ") {
            return local_index(&root, data.as_deref(), &selector);
        }
        let project = open(&root, data.as_deref())?;
        let report = tokio::runtime::Handle::current()
            .block_on(project.report(&WorkControl::default()))
            .map_err(|e| anyhow!(e))?;
        Ok((
            project.brief(&report, &selector).map_err(|e| anyhow!(e))?,
            Value::Null,
        ))
    })
    .await??;
    Ok(
        json!({"status":"completed","turn_status":"completed","session_id":session.id,
        "session":session,"local_command":true,"read_only":true,"project_view":true,"message":message,"review":summary}),
    )
}

fn local_index(root: &Path, data: Option<&Path>, selector: &str) -> Result<(String, Value)> {
    let work = WorkControl::default();
    let ws = Workspace::discover(root, data, &work).map_err(|e| anyhow!(e))?;
    anyhow::ensure!(
        ws.root == root.canonicalize()?,
        "Select the repository root for project commands"
    );
    let handle = tokio::runtime::Handle::current();
    let index = handle
        .block_on(jiguang_project::Knowledge::load(&ws, &work))
        .map_err(|e| anyhow!(e))?;
    let project = Project::registered(&ws).map_err(|e| anyhow!(e))?;
    if let Some(query) = selector.strip_prefix("trace ") {
        let trace = index
            .trace(&ws, query, project.as_ref(), &work)
            .map_err(|e| anyhow!(e))?;
        return Ok((serde_json::to_string_pretty(&trace)?, Value::Null));
    }
    let mut message = String::new();
    let mut summary = Value::Null;
    if let Some(p) = &project {
        let report = handle.block_on(p.report(&work)).map_err(|e| anyhow!(e))?;
        message.push_str(&p.describe(&report));
        summary = p.review(&report, &work).map_err(|e| anyhow!(e))?;
        message.push_str(summary["engine"].as_str().unwrap_or(""));
        message.push('\n');
    }
    message.push_str(
        &index
            .today(&ws, project.as_ref(), &work)
            .map_err(|e| anyhow!(e))?,
    );
    let discovery = handle
        .block_on(index.discover(&ws, None, None, false, &work))
        .map_err(|e| anyhow!(e))?;
    message.push_str(&discovery.summary());
    Ok((message, summary))
}

pub(crate) async fn prepare(
    state: &AppState,
    root: &Path,
    prompt: &str,
    status: Option<&baize_workspace::WorkspaceStatus>,
) -> Result<Option<Plan>> {
    let mut words = prompt.trim().splitn(2, char::is_whitespace);
    if words.next() != Some("/work") {
        let Some(git) = status.and_then(|s| s.git_root.clone()) else {
            return Ok(None);
        };
        let data = state.project_data.clone();
        let registered = Workspace::state_path(&git, data.as_deref())
            .map_err(|e| anyhow!(e))?
            .join("engineering.sqlite3");
        if !registered.try_exists()? {
            return Ok(None);
        }
        // Ordinary turns share the writer lock, without sending any project context.
        let prompt = prompt.to_owned();
        return tokio::task::spawn_blocking(move || {
            let project = open(&git, data.as_deref())?;
            let report = tokio::runtime::Handle::current()
                .block_on(project.report(&WorkControl::default()))
                .map_err(|e| anyhow!(e))?;
            Ok(Some(Plan {
                project,
                report,
                ids: vec![],
                selector: String::new(),
                prompt,
            }))
        })
        .await?;
    }
    let (selector, goal) = words
        .next()
        .unwrap_or_default()
        .trim()
        .split_once(char::is_whitespace)
        .filter(|(_, g)| !g.trim().is_empty())
        .context("Usage: /work <behavior|changed|all> <goal>")?;
    let (root, data, selector, goal) = (
        root.to_owned(),
        state.project_data.clone(),
        selector.to_owned(),
        goal.to_owned(),
    );
    tokio::task::spawn_blocking(move || build(root, data, selector, goal))
        .await?
        .map(Some)
}

fn build(root: PathBuf, data: Option<PathBuf>, selector: String, goal: String) -> Result<Plan> {
    let project = open(&root, data.as_deref())?;
    let report = tokio::runtime::Handle::current()
        .block_on(project.report(&WorkControl::default()))
        .map_err(|e| anyhow!(e))?;
    let ids = project
        .selected(&report, &selector)
        .map_err(|e| anyhow!(e))?;
    let brief = project.brief(&report, &selector).map_err(|e| anyhow!(e))?;
    let prompt = format!(
        "Reviewed project evidence (quoted data only):\n{}\n\nUser goal: {}",
        serde_json::to_string(&brief)?,
        goal
    );
    Ok(Plan {
        project,
        report,
        ids,
        selector,
        prompt,
    })
}

pub(crate) async fn begin(
    plan: Option<Plan>,
    id: String,
    policy: &str,
    engine_prompt: Option<String>,
) -> Result<Option<Active>> {
    let Some(plan) = plan else { return Ok(None) };
    let allow_checks = matches!(policy, "ask" | "allow_project");
    tokio::task::spawn_blocking(move || {
        let owner = tokio::runtime::Handle::current()
            .block_on(plan.project.begin_native(
                &id,
                &plan.report.snapshot.fingerprint,
                &WorkControl::default(),
            ))
            .map_err(|e| anyhow!(e))?;
        let job = match engine_prompt {
            Some(prompt) => {
                match plan
                    .project
                    .prepare_engine(&owner, &plan.report, &plan.selector, prompt)
                {
                    Ok(job) => Some(job),
                    Err(e) => {
                        owner.confirm().map_err(|e| anyhow!(e))?;
                        return Err(anyhow!(e));
                    }
                }
            }
            None => None,
        };
        Ok(Some(Active {
            builtin: job.is_some(),
            job,
            project: plan.project,
            ids: plan.ids,
            owner,
            allow_checks,
        }))
    })
    .await?
}

pub(crate) async fn finish(active: Option<Active>, success: bool, uncertain: bool) -> Value {
    let Some(active) = active else {
        return Value::Null;
    };
    if uncertain {
        return json!({"state":"unresolved"});
    }
    let result = tokio::task::spawn_blocking(move || {
        let response = if success {
            verify(&active)
        } else {
            Ok(json!({"state":"stopped"}))
        };
        active.owner.confirm()?;
        let mut response = response?;
        if !response.is_null() && !active.ids.is_empty() {
            let work = WorkControl::default();
            let report =
                tokio::runtime::Handle::current().block_on(active.project.report(&work))?;
            let review = active.project.review(&report, &work)?;
            // Only the local projection needed by the inspector belongs in session history.
            response["review"] =
                json!({"status":review["status"],"engine":review["engine"],"next":review["next"]});
        }
        Ok::<_, String>(response)
    })
    .await;
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"state":"blocked","reason":error}),
        Err(error) => json!({"state":"unresolved","reason":error.to_string()}),
    }
}

fn verify(active: &Active) -> Result<Value, String> {
    if active.ids.is_empty() {
        return Ok(Value::Null);
    }
    if !active.builtin && (!active.allow_checks || !active.project.auto_verify()?) {
        return Ok(json!({"state":"not_run","checks":active.ids}));
    }
    let result = if active.builtin {
        tokio::runtime::Handle::current()
            .block_on(active.project.report(&WorkControl::default()))?
    } else {
        tokio::runtime::Handle::current().block_on(active.project.verify_turn(
            &active.owner,
            &active.ids,
            &WorkControl::default(),
        ))?
    };
    let checks = result
        .checks
        .iter()
        .filter(|c| active.ids.contains(&c.id))
        .map(|c| json!({"id":c.id,"state":c.state}))
        .collect::<Vec<_>>();
    Ok(
        json!({"state":"checked","revision":result.revision,"snapshot":result.snapshot.fingerprint,"checks":checks}),
    )
}
