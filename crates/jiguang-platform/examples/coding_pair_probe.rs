//! Runs either frozen agent loop through the same externally budgeted transport.
use std::{collections::BTreeSet, fs, path::PathBuf};

use jiguang_core::{
    event::{Envelope, Event, EventStore, Ledger},
    memory::{DocumentInput, DocumentReference},
    model::{MessagesThinking, MessagesVendor, ModelAdapter, ModelBinding},
    model_policy::{BIGMODEL_MESSAGES_ENDPOINT, DEEPSEEK_MESSAGES_ENDPOINT, OPENAI_ENDPOINT},
    ports::{Effect, Snapshot, ToolExecutor, ToolStatus, WorkControl},
    profile::ProfileId,
    run::{Budget, Run, RunControl, RunLoop, TaskTokenLimits, run_task_with_loop},
    task::Task,
};
use jiguang_platform::{
    providers::{messages::Messages, responses::Responses},
    storage::{artifacts::ArtifactStore, replay::PrivateReplayStore, sqlite::SqliteStore},
    tools::{WorkspaceTools, register_documents},
    workspace::Workspace,
};
use serde::Deserialize;
use serde_json::json;

#[path = "support/approved_transport.rs"]
mod approved_transport;
#[path = "support/approved_verification.rs"]
mod approved_verification;
use approved_transport::{Bridge, emit};
use approved_verification::CheckTools;

#[derive(Clone, Copy)]
enum StartMode {
    Fresh,
    ScopedPair,
    ScopedResume,
    ResumeSettled,
    InterruptBeforeWriteReceipt,
    RecoverInterrupted,
    VerifyOnly,
}

impl StartMode {
    fn resumes(self) -> bool {
        matches!(
            self,
            Self::ResumeSettled | Self::ScopedResume | Self::RecoverInterrupted
        )
    }

    fn requires_write_scope(self) -> bool {
        matches!(self, Self::ScopedPair | Self::ScopedResume)
    }
}

struct ProbeStore {
    inner: SqliteStore,
    interrupt_before_receipt: bool,
    pending_write: Option<String>,
    write_paths: Option<BTreeSet<String>>,
}

fn check_write_scope(paths: Option<&BTreeSet<String>>, event: &Event) -> Result<(), String> {
    if let (Some(paths), Event::ToolStarted { intent }) = (paths, event)
        && let Effect::Files(changes) = &intent.effect
        && let Some(change) = changes.iter().find(|change| !paths.contains(&change.path))
    {
        return Err(format!(
            "Evaluation write scope denied resolved path {:?}.",
            change.path
        ));
    }
    Ok(())
}

impl EventStore for ProbeStore {
    fn append(
        &mut self,
        task_id: &str,
        version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        // Core has bound versioned edits and prepared the exact file effects.
        // Reject before appending an intent that could be executed or recovered.
        check_write_scope(self.write_paths.as_ref(), event)?;
        if self.interrupt_before_receipt {
            match event {
                Event::ToolStarted { intent } if matches!(&intent.effect, Effect::Files(paths) if !paths.is_empty()) =>
                {
                    self.pending_write = Some(intent.execution_id.clone());
                }
                Event::ToolFinished {
                    execution_id,
                    result,
                    ..
                } if result.status == ToolStatus::Ok
                    && self.pending_write.as_ref() == Some(execution_id) =>
                {
                    // The real workspace executor returned after writing. Leave
                    // the committed intent in SQLite without a result receipt.
                    std::process::exit(86);
                }
                _ => {}
            }
        }
        self.inner.append(task_id, version, run_id, event)
    }

    fn append_batch(
        &mut self,
        task: &str,
        version: u64,
        run: Option<&str>,
        events: &[Event],
    ) -> Result<Vec<Envelope>, String> {
        self.inner.append_batch(task, version, run, events)
    }

    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String> {
        self.inner.read(task_id, after)
    }
}

#[derive(Deserialize)]
struct Case {
    task: Task,
    #[serde(default)]
    documents: Vec<DocumentInput>,
    grants: Vec<Vec<String>>,
    #[serde(default)]
    write_paths: Option<BTreeSet<String>>,
    #[serde(default)]
    brokered_verification: bool,
    minimal: bool,
    #[serde(default)]
    completion_gate: bool,
    #[serde(default)]
    profile: ProfileId,
    #[serde(default)]
    model: ProbeModel,
    #[serde(default)]
    coding_requests: bool,
    #[serde(default)]
    context_window_tokens: Option<u64>,
    #[serde(default)]
    input_bytes: Option<usize>,
    steps: u64,
    tools: u64,
    seconds: u64,
    tokens: u64,
    #[serde(default)]
    task_token_limits: Option<TaskTokenLimits>,
    output_tokens: u64,
}

#[derive(Clone, Copy, Default, Deserialize)]
enum ProbeModel {
    #[serde(rename = "gpt-6.2-sol")]
    Sol,
    #[serde(rename = "deepseek-flash")]
    Flash,
    #[default]
    #[serde(rename = "glm-5.4")]
    Glm,
}

impl ProbeModel {
    fn binding(self, coding_requests: bool) -> ModelBinding {
        let (vendor, model, endpoint, thinking) = match self {
            Self::Sol => {
                return ModelBinding::Responses {
                    model: "gpt-6.2-sol".into(),
                    endpoint: OPENAI_ENDPOINT.into(),
                    api_key_env: None,
                };
            }
            Self::Flash => (
                MessagesVendor::DeepSeek,
                "deepseek-flash",
                DEEPSEEK_MESSAGES_ENDPOINT,
                MessagesThinking::Enabled,
            ),
            Self::Glm => (
                MessagesVendor::Anthropic,
                "glm-5.4",
                BIGMODEL_MESSAGES_ENDPOINT,
                if coding_requests {
                    MessagesThinking::Enabled
                } else {
                    MessagesThinking::Disabled
                },
            ),
        };
        ModelBinding::Messages {
            vendor,
            model: model.into(),
            endpoint: endpoint.into(),
            api_key_env: None,
            thinking,
        }
    }
}

impl Case {
    fn budget(&self, binding: &ModelBinding, prior: Option<&Run>) -> Budget {
        let mut defaults = Budget::for_model(binding);
        if self.coding_requests {
            defaults = defaults.with_coding_requests(binding);
        }
        if let Some(tokens) = self.context_window_tokens {
            defaults.model_policy = defaults
                .model_policy
                .map(|policy| policy.with_configured_window(tokens));
        }
        if let Some(prior) = prior {
            return if prior.model == *binding {
                prior.budget.clone()
            } else {
                Budget {
                    model_policy: defaults.model_policy,
                    ..prior.budget.clone()
                }
            };
        }
        Budget {
            steps: self.steps,
            tools: self.tools,
            seconds: self.seconds,
            request_seconds: 240,
            task_tokens: Some(self.tokens),
            task_token_limits: self.task_token_limits,
            input_bytes: self.input_bytes.unwrap_or(defaults.input_bytes),
            output_tokens: self.output_tokens,
            ..defaults
        }
    }
}

fn start_ledger(
    store: &mut impl EventStore,
    fixture: &Case,
    mode: StartMode,
    current: Snapshot,
    documents: Vec<DocumentReference>,
) -> Result<(Ledger, Snapshot), String> {
    if !mode.resumes() {
        return Ok((
            Ledger::create_with_documents(store, fixture.task.clone(), None, documents)?,
            current,
        ));
    }
    let ledger = Ledger::replay(store.read(&fixture.task.id, 0)?)?;
    let Some(parent) = ledger.run.as_ref() else {
        return Err("The replay task has no parent run.".into());
    };
    if fixture.minimal
        || ledger.task != fixture.task
        || parent.granted_commands != fixture.grants
        || parent.profile != fixture.profile
    {
        return Err("The replay task, permissions and profile must match the parent run.".into());
    }
    let baseline = match mode {
        StartMode::ResumeSettled | StartMode::ScopedResume
            if ledger
                .current_report()
                .and_then(|report| report.workspace_snapshot.as_ref())
                == Some(&current) =>
        {
            current
        }
        StartMode::ScopedResume if ledger.has_interrupted_verified_snapshot(&current) => current,
        StartMode::RecoverInterrupted
            if ledger.current_report().is_none()
                && current.head == parent.baseline.head
                && ledger.pending.as_ref().is_some_and(
                    |intent| matches!(&intent.effect, Effect::Files(files) if !files.is_empty()),
                ) =>
        {
            // Match the CLI's baseline when a pending file effect needs reconciliation.
            parent.baseline.clone()
        }
        _ => return Err("The workspace does not match the requested replay boundary.".into()),
    };
    Ok((ledger, baseline))
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let mut arguments = std::env::args_os().skip(1);
    let root = arguments
        .next()
        .map(PathBuf::from)
        .ok_or("Provide a private arm directory.")?;
    let mode = match arguments.next().as_deref() {
        None => StartMode::Fresh,
        Some(mode) if mode == "--scoped-pair" => StartMode::ScopedPair,
        Some(mode) if mode == "--scoped-resume" => StartMode::ScopedResume,
        Some(mode) if mode == "--resume-ledger" => StartMode::ResumeSettled,
        Some(mode) if mode == "--interrupt-before-write-receipt" => {
            StartMode::InterruptBeforeWriteReceipt
        }
        Some(mode) if mode == "--recover-interrupted" => StartMode::RecoverInterrupted,
        Some(mode) if mode == "--verify-only" => StartMode::VerifyOnly,
        _ => return Err("Unsupported paired evaluation mode.".into()),
    };
    let fixture: Case =
        serde_json::from_slice(&fs::read(root.join("case.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if mode.requires_write_scope() && fixture.write_paths.is_none() {
        return Err("Scoped paired evaluation requires an explicit write scope.".into());
    }
    if fixture.completion_gate && !fixture.minimal {
        return Err("The completion-gate comparison requires the minimal loop.".into());
    }
    if fixture.minimal && (mode.resumes() || matches!(mode, StartMode::InterruptBeforeWriteReceipt))
    {
        return Err("The interruption fixture requires the Jiguang loop.".into());
    }
    if (fixture.write_paths.is_some() || fixture.brokered_verification)
        && (!fixture.grants.is_empty() || !fixture.task.allowed_commands.is_empty())
    {
        return Err("Scoped paired evaluation requires the registered verification tools.".into());
    }
    if fixture.brokered_verification
        && fixture
            .task
            .acceptance_criteria
            .iter()
            .any(|check| !check.requires_isolation())
    {
        return Err("Brokered verification requires isolated acceptance criteria.".into());
    }
    let work = WorkControl::default();
    let workspace = Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work)?;
    let artifacts = ArtifactStore::open(workspace.state.join("pair-artifacts"))?;
    let mut tools = CheckTools {
        workspace: WorkspaceTools {
            workspace: &workspace,
            artifacts: &artifacts,
            task: &fixture.task,
            grants: &fixture.grants,
        },
        brokered: fixture.brokered_verification,
    };
    if matches!(mode, StartMode::VerifyOnly) {
        if !fixture.brokered_verification {
            return Err("The evaluation case does not register a verification broker.".into());
        }
        return approved_verification::run_job(&tools.workspace).await;
    }
    let _lock = workspace
        .lock()?
        .ok_or("The arm already has an active run.")?;
    let mut store = ProbeStore {
        inner: SqliteStore::open(&workspace.state.join("tasks.sqlite3"))?,
        interrupt_before_receipt: matches!(mode, StartMode::InterruptBeforeWriteReceipt),
        pending_write: None,
        write_paths: fixture.write_paths.clone(),
    };
    let current = tools.snapshot(&work).await?;
    let documents = if mode.resumes() {
        vec![]
    } else {
        register_documents(
            &workspace,
            &fixture.task.id,
            fixture.documents.clone(),
            &work,
        )?
    };
    let (mut ledger, baseline) = start_ledger(&mut store, &fixture, mode, current, documents)?;
    let binding = fixture.model.binding(fixture.coding_requests);
    let budget = fixture.budget(&binding, ledger.run.as_ref());
    let run = Run {
        id: if mode.resumes() {
            "coding-pair-offline-resume"
        } else {
            "coding-pair"
        }
        .into(),
        resumed_from: ledger.run.as_ref().map(|prior| prior.id.clone()),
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
    let run_loop = match (fixture.minimal, fixture.completion_gate) {
        (true, true) => RunLoop::MinimalWithCompletionGate,
        (true, false) => RunLoop::Minimal,
        (false, _) => RunLoop::Jiguang,
    };
    let replay = workspace.state.join("model-replay");
    match &run.model {
        ModelBinding::Responses {
            model, endpoint, ..
        } => {
            let adapter = Responses::new(endpoint, model, None)?
                .with_replay(PrivateReplayStore::open(replay.clone())?)
                .with_request_policy(run.budget.request_policy())?;
            let bridge = Bridge::new(adapter, &replay, Some(Responses::decode_recorded_sse));
            execute(
                &mut ledger,
                &mut store,
                run,
                bridge,
                &mut tools,
                &work,
                run_loop,
            )
            .await
        }
        ModelBinding::Messages {
            vendor,
            model,
            endpoint,
            thinking,
            ..
        } => {
            let store_path = (!thinking.is_disabled())
                .then(|| PrivateReplayStore::open(replay.clone()))
                .transpose()?;
            let adapter = Messages::new(*vendor, endpoint, model, None, *thinking, store_path)?
                .with_request_policy(run.budget.request_policy())?;
            let bridge = Bridge::new(adapter, &replay, Some(Messages::decode_recorded_sse));
            execute(
                &mut ledger,
                &mut store,
                run,
                bridge,
                &mut tools,
                &work,
                run_loop,
            )
            .await
        }
        _ => Err("Model is outside the paired evaluation manifest.".into()),
    }
}

async fn execute(
    ledger: &mut Ledger,
    store: &mut impl EventStore,
    run: Run,
    mut bridge: impl ModelAdapter,
    tools: &mut impl ToolExecutor,
    work: &WorkControl,
    run_loop: RunLoop,
) -> Result<(), String> {
    let report = run_task_with_loop(
        ledger,
        store,
        run,
        &mut bridge,
        tools,
        RunControl {
            work,
            on_event: |event: &Envelope| {
                if let Err(error) = emit(&json!({"event":event})) {
                    eprintln!("Cannot record agent event: {error}");
                    std::process::exit(74);
                }
            },
            on_text: |_: &str| {},
        },
        run_loop,
    )
    .await?;
    emit(&json!({"report":report})).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiguang_core::ports::{FileChange, ToolCall, ToolIntent};

    fn pending_write(targets: &[&str]) -> Event {
        Event::ToolStarted {
            intent: ToolIntent {
                execution_id: "write-1".into(),
                batch_id: Some("batch-1".into()),
                call: ToolCall::EditFile {
                    path: "src/allowed.rs".into(),
                    version_id: 1,
                    edits: vec![],
                },
                effect: Effect::Files(
                    targets
                        .iter()
                        .map(|path| FileChange {
                            path: (*path).into(),
                            before: Some("before".into()),
                            after: "after".into(),
                            preserve_displaced: false,
                        })
                        .collect(),
                ),
                replay: None,
            },
        }
    }

    #[test]
    fn scoped_evaluation_checks_every_resolved_file_before_recording_intent() {
        let paths = BTreeSet::from(["src/allowed.rs".into()]);
        let allowed = pending_write(&["src/allowed.rs"]);
        assert!(check_write_scope(Some(&paths), &allowed).is_ok());
        assert!(check_write_scope(Some(&paths), &pending_write(&[])).is_ok());
        let mixed = pending_write(&["src/allowed.rs", "src/other.rs"]);
        assert!(
            check_write_scope(Some(&paths), &mixed)
                .unwrap_err()
                .contains("src/other.rs")
        );
        assert!(check_write_scope(Some(&BTreeSet::new()), &allowed).is_err());
        assert!(check_write_scope(None, &mixed).is_ok());
    }
}
