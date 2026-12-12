//! Same daemon, conversation, worktree, real CLI runner and isolated verification.
//! Only provider replies are scripted. No sockets or provider accounts.
use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use baize_adapters::{AgentPromptRequest, AgentRunResult};
use baize_daemon::{AppState, router};
use jiguang_project::Project;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;

#[derive(Default)]
struct Native(Mutex<Vec<AgentPromptRequest>>);
impl baize_daemon::AgentExecutor for Native {
    fn run_prompt(
        &self,
        request: AgentPromptRequest,
        _: Option<&mut baize_adapters::AgentEventSink<'_>>,
    ) -> anyhow::Result<AgentRunResult> {
        assert_eq!(request.provider_id.0, "codex");
        let provider_id = request.provider_id.clone();
        self.0.lock().unwrap().push(request);
        Ok(AgentRunResult {
            provider_id,
            success: true,
            exit_code: Some(0),
            native_session_id: Some("codex-1".into()),
            events: vec![],
            stderr: String::new(),
            error: None,
        })
    }
}

async fn post(app: &Router, url: &str, body: Value) -> Value {
    let req = Request::post(url)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn native_to_engine_to_native_uses_one_conversation_and_one_verification() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("app");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q", "--template="])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    fs::write(repo.join("cli"), "wired\n").unwrap();
    let script = dir.path().join("turns.json");
    fs::write(&script,r#"[{"action":"tool","call":{"tool":"verify","criterion_id":"entry"}},{"action":"finish","message":"Verified CLI."},{"action":"finish","message":"Verified CLI."}]"#).unwrap();
    let spec = dir.path().join("rules");
    fs::write(&spec,json!({"version":1,"objective":"Test engineering continuity","behaviors":[{"id":"entry","paths":["cli"],"requirement":"connected","decision":"keep CLI wired","argv":["/usr/bin/grep","-qx","wired","cli"]}]}).to_string()).unwrap();
    let ws = Workspace::discover(&repo, Some(dir.path()), &WorkControl::default()).unwrap();
    jiguang_project::register(&ws, &spec, true).unwrap();
    let project = Project::open(&ws).unwrap();
    let native = Arc::new(Native::default());
    let state = AppState::with_executor(
        baize_config::BaizeConfig::default(),
        baize_storage::EventStore::open(dir.path().join("test.db")).unwrap(),
        native.clone(),
    )
    .with_project_engine(workbench_run, Some(dir.path().into()));
    let app = router(state.clone());
    let wid = post(&app, "/workspaces", json!({"path":repo})).await["workspace"]["id"].clone();
    let session = post(
        &app,
        "/sessions",
        json!({"workspace_id":wid,"objective":"Keep the real entry","provider_id":"codex"}),
    )
    .await;
    let sid = session["session"]["id"].as_str().unwrap();
    let url = format!("/sessions/{sid}/prompt");
    let command = json!({"provider_id":"jiguang","prompt":"/work entry verify wiring"});
    assert_eq!(
        post(&app, &url, command.clone()).await["not_submitted"],
        true
    );
    let model = ModelBinding::Fake {
        script: script.to_str().unwrap().into(),
    };
    let settings = RunSettings {
        profile: ProfileId::Adaptive,
        budget: Budget::for_model(&model),
        model,
    };
    project
        .set_engine(Some(&jiguang_project::EngineProfile {
            settings,
            pricing: None,
        }))
        .unwrap();
    let mut denied = state.clone();
    denied.config.workspace.command_policy = "deny".into();
    assert_eq!(
        post(&router(denied), &url, command.clone()).await["not_submitted"],
        true
    );
    assert_eq!(
        post(
            &app,
            &url,
            json!({"provider_id":"jiguang","prompt":"no selector"})
        )
        .await["not_submitted"],
        true
    );
    let first = post(
        &app,
        &url,
        json!({"provider_id":"codex","prompt":"retain the public interface"}),
    )
    .await;
    assert_eq!(first["turn_status"], "completed", "{first}");
    let preview = post(
        &app,
        &format!("/sessions/{sid}/context-preview"),
        command.clone(),
    )
    .await;
    assert_eq!(preview["preview_only"], true, "{preview}");
    assert!(project.history(None, 10).unwrap().is_empty());
    let response = post(&app, &url, command).await;
    assert_eq!(response["turn_status"], "completed", "{response}");
    assert_eq!(
        response["project_checks"]["checks"][0]["state"], "passed",
        "{response}"
    );
    assert!(response["native_session_id"].is_null());
    let history = project.history(None, 10).unwrap();
    assert_eq!(
        history.len(),
        1,
        "engine should not trigger native auto-verification again"
    );
    let store = SqliteStore::open(&ws.state.join("tasks.sqlite3")).unwrap();
    let ledger = Ledger::replay(store.read(&history[0].source, 0).unwrap()).unwrap();
    assert!(
        ledger.task.goal.contains("retain the public interface"),
        "{}",
        ledger.task.goal
    );
    assert!(ledger.task.goal.contains("verify wiring"));
    assert!(ledger.task.allowed_commands.is_empty());
    assert_eq!(
        ledger.run.as_ref().unwrap().budget.seconds,
        Budget::default().seconds
    );
    let back = post(
        &app,
        &url,
        json!({"provider_id":"codex","prompt":"continue review"}),
    )
    .await;
    assert_eq!(back["turn_status"], "completed", "{back}");
    {
        let requests = native.0.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].session_id.as_deref(), Some("codex-1"));
        assert!(
            requests[1].prompt.contains("Verified CLI."),
            "{}",
            requests[1].prompt
        );
    }
    drop(app);
    drop(state);
    let restarted = router(
        AppState::with_executor(
            baize_config::BaizeConfig::default(),
            baize_storage::EventStore::open(dir.path().join("test.db")).unwrap(),
            native.clone(),
        )
        .with_project_engine(workbench_run, Some(dir.path().into())),
    );
    let restored = post(&restarted, &url, json!({"prompt":"/project"})).await;
    assert_eq!(
        restored["review"]["status"], "ready_for_review",
        "{restored}"
    );
    assert_eq!(project.history(None, 10).unwrap().len(), 1);
    // Replace the model while the daemon is alive. Only the CLI file needs repair.
    fs::remove_file(repo.join("cli")).unwrap();
    let second = dir.path().join("replacement.json");
    fs::write(&second,json!([
        {"action":"tool","call":{"tool":"write_file","path":"cli","contents":"wired\n","expected_sha256":null}},
        {"action":"finish","message":"Restored CLI."},
        {"action":"finish","message":"Restored CLI."}
    ]).to_string()).unwrap();
    let mut config = project.engine().unwrap().unwrap();
    config.settings.model = ModelBinding::Fake {
        script: second.to_str().unwrap().into(),
    };
    project.set_engine(Some(&config)).unwrap();
    assert!(
        project
            .authorize_run(&ledger.task, &mut ledger.resume_settings().unwrap(), None)
            .is_err()
    );
    let repair = post(
        &restarted,
        &url,
        json!({"provider_id":"jiguang","prompt":"/work entry restore cli","timeout_seconds":45}),
    )
    .await;
    assert_eq!(repair["turn_status"], "completed", "{repair}");
    assert_eq!(fs::read_to_string(repo.join("cli")).unwrap(), "wired\n");
    let attempts = project.history(None, 10).unwrap();
    assert_eq!(attempts.len(), 2, "one verification per turn");
    let next = Ledger::replay(store.read(&attempts[0].source, 0).unwrap()).unwrap();
    assert!(next.task.goal.contains("continue review"));
    assert_eq!(next.run.as_ref().unwrap().budget.seconds, 45);
    assert_eq!(
        next.history
            .iter()
            .filter(|x| matches!(x.intent.call, ToolCall::Verify { .. }))
            .count(),
        1
    );
    assert_ne!(attempts[0].source, history[0].source);
    assert!(next.task.allowed_commands.is_empty());
    assert!(
        project
            .authorize_run(&next.task, &mut config.settings.clone(), None)
            .unwrap()
            .is_none()
    );
    assert!(
        project.billing().unwrap()["currencies"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let previous = next.resume_settings().unwrap();
    let mut requested = previous.clone();
    requested.budget.seconds = 3600;
    requested.budget.steps = 100;
    config.settings.budget.steps = 1;
    project.set_engine(Some(&config)).unwrap();
    project
        .authorize_run(&next.task, &mut requested, Some(&previous))
        .unwrap();
    assert_eq!(requested.budget.steps, 1);
    assert_eq!(requested.budget.seconds, 45);
    let foreign = Request::post(&url)
        .header("origin", "https://example.org")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(restarted.oneshot(foreign).await.unwrap().status(), 403);
    project.set_engine(None).unwrap();
    assert!(project.engine().unwrap().is_none());
}
