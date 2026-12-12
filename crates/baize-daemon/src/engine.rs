//! Only the combined binary supplies a runner. The daemon never takes provider
//! credentials, commands, endpoints or model settings from a session request.
use anyhow::{anyhow, Context, Result};
use baize_adapters::{
    AgentControl, AgentErrorDetail, AgentErrorKind, AgentErrorSource, AgentEventSink,
    AgentExecutionEvent, AgentExecutionEventKind, AgentPromptRequest, AgentRunResult,
};
use jiguang_core::{ports::WorkControl, run::RunOutcome};
use jiguang_project::{Engine, EngineJob, Project, State};
use serde_json::json;

pub(super) fn run(
    runner: Option<Engine>,
    job: Option<EngineJob>,
    request: &AgentPromptRequest,
    sink: &mut AgentEventSink<'_>,
    control: &AgentControl,
) -> Result<AgentRunResult> {
    let runner = runner.context("Jiguang runtime missing")?;
    let mut job = job.context("Missing project task")?;
    let id = job.task.id.clone();
    let ws = job.workspace.clone();
    let checks = job
        .task
        .acceptance_criteria
        .iter()
        .map(|c| c.id.clone())
        .collect::<Vec<_>>();
    if let Some(limit) = request.timeout_seconds {
        job.settings.budget.seconds = job.settings.budget.seconds.min(limit);
    }
    let work = WorkControl::default();
    let _watch = watch_cancel(control.clone(), &work);
    sink(AgentExecutionEvent {
        kind: AgentExecutionEventKind::Diagnostic,
        text: Some(format!("Jiguang task {id} · {} checks", checks.len())),
        raw: None,
        stream: None,
    });
    let (outcome, report) = runner(job, work).map_err(|e| anyhow!(e))?;
    let mut success = outcome == RunOutcome::Completed && !checks.is_empty();
    if success {
        let p = Project::open(&ws).map_err(|e| anyhow!(e))?;
        let current = tokio::runtime::Handle::current()
            .block_on(p.report(&WorkControl::default()))
            .map_err(|e| anyhow!(e))?;
        success = checks.iter().all(|target| {
            current.checks.iter().any(|c| {
                c.id == *target
                    && c.state == State::Passed
                    && c.last.as_ref().is_some_and(|attempt| attempt.source == id)
            })
        });
    }
    let message = if outcome == RunOutcome::Completed && !success {
        "No current passing evidence from this task. Inspect /project.".to_owned()
    } else {
        report
            .as_ref()
            .map(|r| r.message.clone())
            .unwrap_or_else(|| format!("{outcome:?}"))
    };
    let payload = json!({"task":id,"outcome":outcome,"steps":report.as_ref().map(|r|r.steps),
        "tools":report.as_ref().map(|r|r.tools),"known_tokens":report.as_ref().map(|r|r.known_tokens),
        "unmeasured_requests":report.as_ref().map(|r|r.unmeasured_requests)});
    let event = AgentExecutionEvent {
        kind: AgentExecutionEventKind::Output,
        text: Some(format!("Jiguang {id} · {outcome:?}\n{message}")),
        raw: Some(payload),
        stream: None,
    };
    sink(event.clone());
    let error = (!success).then(|| AgentErrorDetail {
        kind: match outcome {
            RunOutcome::Cancelled => AgentErrorKind::Canceled,
            RunOutcome::Interrupted => AgentErrorKind::ExecutionUnconfirmed,
            _ => AgentErrorKind::ProcessFailure,
        },
        message: message.clone(),
        source: AgentErrorSource::Runtime,
    });
    Ok(AgentRunResult {
        provider_id: request.provider_id.clone(),
        success,
        exit_code: Some(i32::from(!success)),
        native_session_id: None,
        events: vec![event],
        stderr: if success { String::new() } else { message },
        error,
    })
}

struct Watch(tokio::task::JoinHandle<()>);
impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn watch_cancel(control: AgentControl, work: &WorkControl) -> Watch {
    let cancel = work.cancel.clone();
    if control.is_canceled() {
        cancel.cancel();
    }
    Watch(tokio::spawn(async move {
        while !control.is_canceled() {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        cancel.cancel();
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_reaches_only_the_current_engine_task() {
        let control = AgentControl::default();
        let work = WorkControl::default();
        let _watch = watch_cancel(control.clone(), &work);
        assert!(!work.cancel.is_cancelled());
        control.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(1), work.cancel.cancelled())
            .await
            .unwrap();
        let next = WorkControl::default();
        let _other = watch_cancel(AgentControl::default(), &next);
        assert!(!next.cancel.is_cancelled());
    }
}
