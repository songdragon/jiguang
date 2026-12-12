//! Route registered checks through the trusted evaluation parent on macOS.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use jiguang_core::ports::{
    Artifact, Effect, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult, ToolStatus,
    WorkControl,
};
use jiguang_platform::tools::{IsolatedReadScope, WorkspaceTools};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::approved_transport::emit;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VerifyRequest {
    execution_id: String,
    criterion_id: String,
    snapshot: Snapshot,
    timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyJob {
    check: VerifyRequest,
    private_roots: Vec<PathBuf>,
    readable_roots: Vec<PathBuf>,
}

fn read_line<T: serde::de::DeserializeOwned>() -> Result<T, String> {
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(&line).map_err(|error| error.to_string())
}

pub(super) async fn run_job(tools: &WorkspaceTools<'_>) -> Result<(), String> {
    let job: VerifyJob = read_line()?;
    let duration = Duration::from_millis(job.check.timeout_ms);
    let deadline = tokio::time::Instant::now() + duration;
    let work = WorkControl {
        deadline: Some(deadline),
        ..WorkControl::default()
    };
    let cancel = work.cancel.clone();
    let timer = tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        cancel.cancel();
    });
    let read_scope = IsolatedReadScope {
        private_roots: &job.private_roots,
        readable_roots: &job.readable_roots,
    };
    let result = tools
        .verify_isolated(
            &job.check.criterion_id,
            &job.check.snapshot,
            &read_scope,
            &work,
        )
        .await;
    timer.abort();
    emit(&json!({"execution_id":job.check.execution_id,"result":result}))
        .map_err(|error| error.to_string())
}

pub(super) struct CheckTools<'a> {
    pub(super) workspace: WorkspaceTools<'a>,
    pub(super) brokered: bool,
}

impl CheckTools<'_> {
    async fn verify(
        &mut self,
        intent: &ToolIntent,
        id: &str,
        work: &WorkControl,
    ) -> Result<ToolResult, String> {
        work.check()?;
        let timeout_ms = work.deadline.map_or(240_000, |deadline| {
            deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_millis()
                .min(240_000) as u64
        });
        let request = VerifyRequest {
            execution_id: intent.execution_id.clone(),
            criterion_id: id.into(),
            snapshot: self.workspace.snapshot(work).await?,
            timeout_ms,
        };
        emit(&json!({"verify":request})).map_err(|error| error.to_string())?;
        let reply: VerifyReply = read_line()?;
        if reply.execution_id != request.execution_id {
            return Err("The verification broker replied to a different execution.".into());
        }
        validate_evidence(&reply.result, &request, &self.workspace)?;
        Ok(reply.result)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyReply {
    execution_id: String,
    result: ToolResult,
}

fn validate_evidence(
    result: &ToolResult,
    request: &VerifyRequest,
    tools: &WorkspaceTools<'_>,
) -> Result<(), String> {
    let check = tools
        .task
        .criterion(&request.criterion_id)
        .ok_or("The verification request refers to an unknown criterion.")?;
    match result.verification_evidence.as_deref() {
        Some(proof)
            if proof.task_revision == tools.task.revision
                && proof.criterion_id == check.id
                && proof.argv == check.argv
                && !proof.legacy
                && proof.before == request.snapshot
                && proof.isolated_input.as_ref() == Some(&request.snapshot) =>
        {
            Ok(())
        }
        None if result.status != ToolStatus::Ok => Ok(()),
        _ => {
            Err("The verification reply did not match the requested snapshot or criterion.".into())
        }
    }
}

impl ToolExecutor for CheckTools<'_> {
    fn load_task_document(
        &self,
        reference: &jiguang_core::memory::DocumentReference,
        work: &WorkControl,
    ) -> Result<String, String> {
        self.workspace.load_task_document(reference, work)
    }

    fn publish_task_memory(
        &self,
        view: &jiguang_core::memory::TaskMemory<'_>,
    ) -> Result<(), String> {
        self.workspace.publish_task_memory(view)
    }

    fn project_instructions(&self, work: &WorkControl) -> Result<Option<String>, String> {
        self.workspace.project_instructions(work)
    }

    fn file_is_missing(&self, path: &Path, work: &WorkControl) -> bool {
        self.workspace.file_is_missing(path, work)
    }

    fn source_matches(&self, path: &Path, sha: &str, work: &WorkControl) -> Result<bool, String> {
        self.workspace.source_matches(path, sha, work)
    }

    async fn changes(&mut self, work: &WorkControl) -> Result<Option<Artifact>, String> {
        self.workspace.changes(work).await
    }

    async fn review_changes(&mut self, work: &WorkControl) -> Result<String, String> {
        self.workspace.review_changes(work).await
    }

    async fn snapshot(&mut self, work: &WorkControl) -> Result<Snapshot, String> {
        self.workspace.snapshot(work).await
    }

    fn prepare(&mut self, call: &ToolCall, work: &WorkControl) -> Result<Effect, ToolResult> {
        self.workspace.prepare(call, work)
    }

    async fn execute(&mut self, intent: &ToolIntent, work: &WorkControl) -> ToolResult {
        if self.brokered
            && let ToolCall::Verify { criterion_id } = &intent.call
        {
            return self
                .verify(intent, criterion_id, work)
                .await
                .unwrap_or_else(|error| ToolResult::new(ToolStatus::Error, error));
        }
        self.workspace.execute(intent, work).await
    }

    fn reconcile(&mut self, intent: &ToolIntent) -> ToolResult {
        self.workspace.reconcile(intent)
    }
}
