//! Exercise the SQLite interruption boundary with actual writes and Messages SSE.
use std::{env, fs, path::Path, process::Command};

use jiguang_core::{
    context::ModelRequest,
    event::{Envelope, Event, EventStore, Ledger},
    model::{MessagesThinking, MessagesVendor, ModelAdapter, ModelBinding, ModelError, ModelReply},
    profile::ProfileId,
    run::{Budget, Run, RunControl, RunOutcome, RunReport, run_task},
    task::AcceptanceKind,
};
use serde_json::{Value, json};

use super::*;
use crate::{providers::messages::Messages, storage::sqlite::SqliteStore};

const TASK: &str = "structured-write-recovery";
const PATHS: [&str; 2] = ["app.py", "helper.py"];
const INITIAL: &str = "boundary = 19\n";
const TARGET: &str = "boundary = 18\n";
const CRASH: i32 = 86;
const ROOT_ENV: &str = "JIGUANG_STRUCTURED_RECOVERY_ROOT";
const MODE_ENV: &str = "JIGUANG_STRUCTURED_RECOVERY_MODE";

#[tokio::test]
async fn confirmed_write_continues_the_same_step_after_restart() {
    let clean = fixture();
    let baseline = drive(clean.path(), false, None).await;
    let interrupted = fixture();
    let pending = crash(interrupted.path(), "single");
    let resumed = drive(interrupted.path(), true, None).await;
    assert_complete(&resumed, interrupted.path(), Some(&pending));
    assert_complete(&baseline, clean.path(), None);
    assert_eq!(baseline.workspace_snapshot, resumed.workspace_snapshot);
    assert_eq!(
        baseline.verified_checks[0].evidence,
        resumed.verified_checks[0].evidence
    );
}

#[tokio::test]
async fn partially_applied_tool_continues_the_step_without_rewriting_the_confirmed_file() {
    let root = fixture();
    let pending = crash(root.path(), "multi");
    assert_eq!(pending.effect, Effect::Files(expected_changes(&PATHS)));
    let resumed = drive(root.path(), true, None).await;
    assert_complete(&resumed, root.path(), Some(&pending));
}

#[tokio::test]
async fn external_file_change_stops_before_the_next_request() {
    let root = fixture();
    let pending = crash(root.path(), "multi");
    let app = root.path().join("repo/app.py");
    fs::write(&app, "external change\n").unwrap();
    let resumed = drive(root.path(), true, None).await;
    assert_eq!(resumed.outcome, RunOutcome::Blocked);
    assert_eq!(resumed.steps, 0);
    assert_eq!(fs::read_to_string(&app).unwrap(), "external change\n");
    let events = events(root.path());
    assert!(events.iter().any(|row| matches!(&row.event,
        Event::RecoveryBlocked { execution_id, result }
            if execution_id == &pending.execution_id && result.status == ToolStatus::Uncertain
                && result.recovered_file_edits.is_none()
    )));
    assert_eq!(Ledger::replay(events).unwrap().pending, Some(pending));
}

#[tokio::test]
#[ignore = "launched by the interruption tests"]
async fn exit_after_first_file_publish() {
    let root = env::var_os(ROOT_ENV).unwrap();
    let mode = env::var(MODE_ENV).unwrap();
    let result = drive(Path::new(&root), false, Some(&mode)).await;
    panic!("did not reach the intended write boundary: {result:?}");
}

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q", "--template="])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    for path in PATHS {
        fs::write(repo.join(path), INITIAL).unwrap();
    }
    root
}

fn crash(root: &Path, mode: &str) -> ToolIntent {
    let child = Command::new(env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tools::structured_recovery_tests::exit_after_first_file_publish",
        ])
        .env(ROOT_ENV, root)
        .env(MODE_ENV, mode)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(CRASH), "{child:?}");
    let repo = root.join("repo");
    assert_eq!(fs::read_to_string(repo.join(PATHS[0])).unwrap(), TARGET);
    assert_eq!(fs::read_to_string(repo.join(PATHS[1])).unwrap(), INITIAL);
    let events = events(root);
    assert!(matches!(
        events.last().unwrap().event,
        Event::ToolStarted { .. }
    ));
    assert!(!events.iter().any(|row| matches!(&row.event,
        Event::ToolStarted { intent } if matches!(intent.call, ToolCall::Verify { .. })
    )));
    let ledger = Ledger::replay(events).unwrap();
    assert!(ledger.current_report().is_none());
    ledger.pending.unwrap()
}

fn database(root: &Path) -> SqliteStore {
    SqliteStore::open(&root.join("state/tasks.sqlite3")).unwrap()
}

fn events(root: &Path) -> Vec<Envelope> {
    database(root).read(TASK, 0).unwrap()
}

fn expected_changes(paths: &[&str]) -> Vec<FileChange> {
    paths
        .iter()
        .map(|path| file_change(path, Some(sha256(INITIAL.as_bytes())), TARGET.as_bytes()))
        .collect()
}

fn assert_complete(report: &RunReport, root: &Path, pending: Option<&ToolIntent>) {
    assert_eq!(report.outcome, RunOutcome::Completed, "{report:?}");
    assert_eq!(report.verified_checks.len(), 1);
    let events = events(root);
    let mut writes = Vec::new();
    let mut checks = Vec::new();
    let mut recovered = None;
    for row in &events {
        match &row.event {
            Event::ToolStarted { intent } => match &intent.call {
                ToolCall::ApplyPatch { edits } => {
                    writes.extend(edits.iter().map(|edit| edit.path.as_str()));
                }
                ToolCall::Verify { .. } => checks.push((row.seq, writes.len())),
                _ => {}
            },
            Event::ToolFinished {
                execution_id,
                result,
                reconciled: true,
                ..
            } => {
                assert!(recovered.replace((row.seq, execution_id, result)).is_none());
            }
            _ => {}
        }
    }
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].1, writes.len(), "check ran before the last edit");
    assert_eq!(writes.iter().filter(|&&path| path == PATHS[0]).count(), 1);
    assert_eq!(writes.last().copied(), Some(PATHS[1]));
    for path in PATHS {
        assert_eq!(
            fs::read_to_string(root.join("repo").join(path)).unwrap(),
            TARGET
        );
    }
    if let Some(pending) = pending {
        let (seq, execution_id, result) = recovered.unwrap();
        assert_eq!(execution_id, &pending.execution_id);
        assert!(seq < checks[0].0);
        assert!(
            result
                .output
                .contains(&format!("app.py sha256={}", sha256(TARGET.as_bytes())))
        );
        let Effect::Files(planned) = &pending.effect else {
            panic!("expected a file intent");
        };
        if planned.len() == 1 {
            assert_eq!(result.status, ToolStatus::Ok);
            assert!(result.recovered_file_edits.is_none());
        } else {
            assert_eq!(result.status, ToolStatus::Error);
            assert_eq!(result.recovered_file_edits(), Some(&planned[..1]));
        }
    } else {
        assert!(recovered.is_none());
    }
}

struct FixtureStore<'a> {
    inner: SqliteStore,
    workspace: &'a Workspace,
    fault: Option<&'a str>,
}

impl EventStore for FixtureStore<'_> {
    fn append(
        &mut self,
        task: &str,
        version: u64,
        run: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        let envelope = self.inner.append(task, version, run, event)?;
        if let Some(fault) = self.fault
            && let Event::ToolStarted { intent } = event
            && let Effect::Files(changes) = &intent.effect
        {
            assert_eq!(changes.len(), if fault == "multi" { 2 } else { 1 });
            assert_eq!(changes[0].path, PATHS[0]);
            files::write(
                &self.workspace.root,
                &self.workspace.recovery_dir(),
                &changes[0],
                TARGET.as_bytes(),
                &intent.execution_id,
            )
            .unwrap();
            std::process::exit(CRASH);
        }
        Ok(envelope)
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

    fn read(&self, task: &str, after: u64) -> Result<Vec<Envelope>, String> {
        self.inner.read(task, after)
    }
}

async fn drive(root: &Path, resume: bool, fault: Option<&str>) -> RunReport {
    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work).unwrap();
    let _lock = workspace.lock().unwrap().unwrap();
    let task = Task {
        id: TASK.into(),
        revision: 1,
        goal: "Use boundary 18 in both source files".into(),
        constraints: vec![],
        allowed_commands: vec![],
        acceptance_criteria: vec![AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "Both files use boundary 18".into(),
            kind: Some(AcceptanceKind::Behavior),
            after_write: Some("app.py".into()),
            argv: [
                "/bin/sh",
                "-c",
                "test \"$(cat app.py)\" = 'boundary = 18' && cmp app.py helper.py",
            ]
            .map(str::to_owned)
            .into(),
        }],
    };
    let artifacts = ArtifactStore::open(workspace.state.join(TASK).join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    let mut store = FixtureStore {
        workspace: &workspace,
        fault,
        inner: database(root),
    };
    let mut ledger = if resume {
        Ledger::replay(store.read(TASK, 0).unwrap()).unwrap()
    } else {
        Ledger::create(&mut store, task.clone(), None).unwrap()
    };
    let binding = ModelBinding::Messages {
        vendor: MessagesVendor::Anthropic,
        endpoint: jiguang_core::model_policy::BIGMODEL_MESSAGES_ENDPOINT.into(),
        model: "glm-5.4".into(),
        api_key_env: None,
        thinking: MessagesThinking::Disabled,
    };
    let (baseline, resumed_from) = if let Some(previous) = &ledger.run {
        (previous.baseline.clone(), Some(previous.id.clone()))
    } else {
        (tools.snapshot(&work).await.unwrap(), None)
    };
    let run = Run {
        id: if resume { "resumed" } else { "initial" }.into(),
        resumed_from,
        baseline,
        task_revision: task.revision,
        baseline_diff: None,
        model: binding.clone(),
        profile: ProfileId::BaselineV4,
        client: None,
        budget: Budget {
            steps: 8,
            ..Budget::for_model(&binding)
        },
        user_input: String::new(),
        granted_commands: vec![],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let mut model = WireFixture {
        adapter: Messages::new(
            MessagesVendor::Anthropic,
            jiguang_core::model_policy::BIGMODEL_MESSAGES_ENDPOINT,
            "glm-5.4",
            None,
            MessagesThinking::Disabled,
            None,
        )
        .unwrap(),
        root,
        turn: usize::from(resume) * 3,
        multi: fault == Some("multi"),
    };
    run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        RunControl {
            work: &work,
            on_event: |_: &Envelope| {},
            on_text: |_: &str| {},
        },
    )
    .await
    .unwrap()
}

struct WireFixture<'a> {
    adapter: Messages,
    root: &'a Path,
    turn: usize,
    multi: bool,
}

impl ModelAdapter for WireFixture<'_> {
    fn client_id(&self) -> &'static str {
        self.adapter.client_id()
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        self.adapter.prepare(request)
    }

    async fn next_turn(
        &mut self,
        body: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        let payload = std::str::from_utf8(&body).unwrap();
        let reads = events(self.root);
        let calls = match self.turn {
            0 => PATHS
                .iter()
                .map(|path| {
                    (
                        "read_file",
                        json!({"path":path,"start_line":1,"end_line":1}),
                    )
                })
                .collect(),
            1 => vec![("submit_solution", proposal(&reads, payload))],
            2 => vec![(
                "apply_patch",
                patch(if self.multi { &PATHS } else { &PATHS[..1] }, payload),
            )],
            3 => {
                let expected = format!("app.py sha256={}", sha256(TARGET.as_bytes()));
                assert!(
                    payload.contains(&expected),
                    "confirmed SHA missing from the actual model request"
                );
                assert!(
                    payload.contains(r#"Complete the required edits in [\"helper.py\"]"#),
                    "resume request did not limit remaining work to helper.py: {payload}"
                );
                vec![("apply_patch", patch(&PATHS[1..], payload))]
            }
            4 => {
                let passed = reads.iter().any(|row| matches!(&row.event, Event::ToolFinished { result, .. }
                    if result.verification_evidence.as_ref().is_some_and(|proof| proof.exit_code == Some(0))));
                assert!(
                    passed,
                    "model was asked to finish before a real current check passed"
                );
                vec![]
            }
            _ => panic!("unexpected extra model round after completion"),
        };
        self.turn += 1;
        self.adapter.decode_stateless_sse(&sse(self.turn, calls))
    }
}

fn proposal(events: &[Envelope], payload: &str) -> Value {
    let evidence: Vec<_> = PATHS.iter().enumerate().map(|(index, path)| {
        let id = events.iter().find_map(|row| match &row.event {
            Event::ToolStarted { intent } if matches!(&intent.call, ToolCall::ReadFile { path: actual, .. } if actual == path) => Some(&intent.execution_id),
            _ => None,
        }).unwrap();
        assert!(payload.contains(id));
        json!({"id":format!("source-{index}"),"read_execution_id":id,"symbol":"boundary = 19","finding":"The existing file defines the boundary."})
    }).collect();
    json!({"solution":{
        "problem":{"current":"Two boundaries are 19.","expected":[{"id":"boundary","observation":"Both boundaries become 18."}],"constraints":[]},
        "evidence":evidence,
        "approach":{"flow":"Update the shared behavior in both files.","invariants":["Both boundaries agree."],"failure_handling":"The check reports a mismatch."},
        "steps":[{"id":"boundary","covers":["boundary"],"behavior":"Use 18 in both declarations.","entrypoint":"app.py","paths":PATHS,"required_edits":PATHS,"evidence_ids":["source-0","source-1"],"criterion_id":"behavior"}]
    }})
}

fn patch(paths: &[&str], payload: &str) -> Value {
    let expected = sha256(INITIAL.as_bytes());
    assert!(
        payload.contains(&expected),
        "the model request lacks the source version"
    );
    let edits: Vec<_> = paths
        .iter()
        .map(|path| json!({"path":path,"old":INITIAL,"new":TARGET,"expected_sha256":expected}))
        .collect();
    json!({"edits":edits})
}

fn sse(turn: usize, calls: Vec<(&str, Value)>) -> Vec<u8> {
    use std::io::Write as _;
    let stop = if calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    };
    let mut frames = vec![
        json!({"type":"message_start","message":{"role":"assistant","content":[],"usage":{"input_tokens":3000}}}),
    ];
    let mut blocks: Vec<_> = calls.into_iter().enumerate().map(|(index, (name, input))|
        json!({"type":"tool_use","name":name,"id":format!("model-{turn}-{index}"),"input":input})
    ).collect();
    if blocks.is_empty() {
        blocks.push(json!({"type":"text","text":"Both files use boundary 18. The registered check passed."}));
    }
    for (index, block) in blocks.into_iter().enumerate() {
        frames.push(json!({"type":"content_block_start","index":index,"content_block":block}));
        frames.push(json!({"type":"content_block_stop","index":index}));
    }
    frames.push(
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":500}}),
    );
    frames.push(json!({"type":"message_stop"}));
    let mut response = Vec::new();
    for frame in frames {
        write!(response, "data: {frame}\n\n").unwrap();
    }
    response
}
