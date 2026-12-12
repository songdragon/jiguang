#![cfg(target_os = "macos")]

use std::{env, fs, path::Path, process::Command};

use jiguang_core::{
    event::{Envelope, Event, EventStore, Ledger},
    model::{ModelBinding, ModelTurn},
    ports::{ToolCall, ToolExecutor, WorkControl},
    run::{Budget, Run, RunControl, run_task},
    task::{AcceptanceCriterion, AcceptanceKind, Task},
};
use jiguang_platform::{
    providers::fake::ScriptedModel,
    storage::{artifacts::ArtifactStore, sqlite::SqliteStore},
    tools::WorkspaceTools,
    workspace::Workspace,
};
use serde_json::Value;

const TASK: &str = "isolated-recovery";
const CRASH: i32 = 86;
const ROOT_ENV: &str = "JIGUANG_VERIFICATION_RECOVERY_FIXTURE";
const FAULT_ENV: &str = "JIGUANG_VERIFICATION_RECOVERY_BOUNDARY";

#[test]
fn completed_isolated_verification_is_reconciled_with_the_original_result() {
    exercise("finished", false, "completed");
}

#[test]
fn recovered_isolated_verification_does_not_pass_a_changed_workspace() {
    exercise("finished", true, "blocked");
}

#[test]
fn missing_durable_isolated_observation_blocks_before_the_next_model_request() {
    exercise("observed", false, "blocked");
}

fn exercise(boundary: &str, changed: bool, outcome: &str) {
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
    fs::write(repo.join("app.py"), "ready\n").unwrap();
    let script = root.path().join("fake.json");
    fs::write(&script, r#"[{"action":"finish","message":"The implementation is ready."},{"action":"finish","message":"The implementation is ready."},{"action":"finish","message":"The implementation is ready."}]"#).unwrap();

    let child = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "run_until_crash"])
        .env(ROOT_ENV, root.path())
        .env(FAULT_ENV, boundary)
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(CRASH),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );

    let workspace = Workspace::discover(
        &repo,
        Some(&root.path().join("state")),
        &WorkControl::default(),
    )
    .unwrap();
    let store = SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap();
    let before = store.read(TASK, 0).unwrap();
    let observed = before.iter().find_map(|row| match &row.event {
        Event::IsolatedVerificationObserved {
            execution_id,
            result,
        } => Some((execution_id, result)),
        _ => None,
    });
    assert_eq!(observed.is_some(), boundary == "finished");
    let interrupted = Ledger::replay(before.clone()).unwrap();
    let pending = interrupted.pending.as_ref().unwrap();
    assert!(
        matches!(&pending.call, ToolCall::Verify { criterion_id } if criterion_id == "behavior")
    );
    assert!(interrupted.current_report().is_none());
    if let Some((id, result)) = &observed {
        assert_eq!(*id, &pending.execution_id);
        assert!(result.output.contains("isolation check completed"));
        let proof = result.verification_evidence.as_ref().unwrap();
        assert_eq!(proof.isolated_input.as_ref(), Some(&proof.before));
    }

    if changed {
        fs::write(repo.join("app.py"), "external change\n").unwrap();
    }
    let resumed = Command::new(env!("CARGO_BIN_EXE_jiguang"))
        .arg("--workspace")
        .arg(&repo)
        .arg("--data-dir")
        .arg(root.path().join("state"))
        .args(["resume", TASK, "--fake-script"])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(
        resumed.status.code(),
        Some(i32::from(outcome != "completed")),
        "{}\n{}",
        String::from_utf8_lossy(&resumed.stdout),
        String::from_utf8_lossy(&resumed.stderr)
    );
    let events = store.read(TASK, 0).unwrap();
    let after = &events[before.len()..];
    let recovered = after.iter().find_map(|row| match &row.event {
        Event::ToolFinished {
            execution_id,
            result,
            reconciled: true,
            ..
        } => Some((execution_id, result)),
        _ => None,
    });
    assert_eq!(recovered, observed);
    assert!(
        !after
            .iter()
            .any(|row| matches!(row.event, Event::ToolStarted { .. }))
    );
    let restarted = Ledger::replay(events).unwrap();
    let report = serde_json::to_value(restarted.current_report().unwrap()).unwrap();
    assert_eq!(report["outcome"], outcome);
    assert_eq!(
        report["verified_checks"].as_array().unwrap().len(),
        usize::from(outcome == "completed")
    );
    if changed {
        assert_eq!(report["missing_checks"][0]["reason"], "workspace_changed");
        assert_eq!(
            fs::read_to_string(repo.join("app.py")).unwrap(),
            "external change\n"
        );
    }
    if observed.is_none() {
        assert!(
            report["message"]
                .as_str()
                .unwrap()
                .contains("may have side effects")
        );
        assert_eq!(report["steps"], Value::from(0));
        assert_eq!(restarted.pending.as_ref(), Some(pending));
    }
}

struct CrashStore {
    database: SqliteStore,
    boundary: String,
}

impl EventStore for CrashStore {
    fn append(
        &mut self,
        task: &str,
        version: u64,
        run: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String> {
        if matches!(
            (self.boundary.as_str(), event),
            ("observed", Event::IsolatedVerificationObserved { .. })
                | ("finished", Event::ToolFinished { .. })
        ) {
            std::process::exit(CRASH);
        }
        self.database.append(task, version, run, event)
    }

    fn append_batch(
        &mut self,
        task: &str,
        version: u64,
        run: Option<&str>,
        events: &[Event],
    ) -> Result<Vec<Envelope>, String> {
        self.database.append_batch(task, version, run, events)
    }

    fn read(&self, task: &str, after: u64) -> Result<Vec<Envelope>, String> {
        self.database.read(task, after)
    }
}

#[tokio::test]
#[ignore = "runs inside the subprocess with an injected crash boundary"]
async fn run_until_crash() {
    let root = env::var_os(ROOT_ENV).unwrap();
    let root = Path::new(&root);
    let work = WorkControl::default();
    let workspace =
        Workspace::discover(&root.join("repo"), Some(&root.join("state")), &work).unwrap();
    let _lock = workspace.lock().unwrap().unwrap();
    let task = Task {
        id: TASK.into(),
        revision: 1,
        goal: "Check the fixture".into(),
        constraints: vec![],
        acceptance_criteria: vec![AcceptanceCriterion {
            id: "behavior".into(),
            requirement: "The fixture contains ready".into(),
            argv: [
                "/bin/sh",
                "-c",
                "test \"$(cat app.py)\" = ready && printf 'isolation check completed\\n'",
            ]
            .map(str::to_owned)
            .into(),
            kind: Some(AcceptanceKind::IsolatedBehavior),
            after_write: None,
        }],
        allowed_commands: vec![],
    };
    let artifacts = ArtifactStore::open(workspace.state.join(TASK).join("artifacts")).unwrap();
    let mut tools = WorkspaceTools {
        workspace: &workspace,
        artifacts: &artifacts,
        task: &task,
        grants: &[],
    };
    let mut store = CrashStore {
        database: SqliteStore::open(&workspace.state.join("tasks.sqlite3")).unwrap(),
        boundary: env::var(FAULT_ENV).unwrap(),
    };
    let mut ledger = Ledger::create(&mut store, task.clone(), None).unwrap();
    let run = Run {
        id: "before-interruption".into(),
        resumed_from: None,
        task_revision: task.revision,
        baseline: tools.snapshot(&work).await.unwrap(),
        baseline_diff: None,
        model: ModelBinding::Fake {
            script: root.join("fake.json").to_string_lossy().into_owned(),
        },
        profile: Default::default(),
        client: None,
        budget: Budget::default(),
        user_input: String::new(),
        granted_commands: vec![],
        format_on_closeout: None,
        review_before_completion: false,
        repair_regression: None,
        acknowledge_uncertain: false,
    };
    let mut model = ScriptedModel::new([ModelTurn::tool(ToolCall::Verify {
        criterion_id: "behavior".into(),
    })]);
    let control = RunControl {
        work: &work,
        on_event: |_: &Envelope| {},
        on_text: |_: &str| {},
    };
    let result = run_task(
        &mut ledger,
        &mut store,
        run,
        &mut model,
        &mut tools,
        control,
    )
    .await;
    panic!("fixture did not reach the selected crash boundary: {result:?}");
}
